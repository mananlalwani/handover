package org.handover.android

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.ContactsContract
import android.util.Base64
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import org.handover.android.NativeTransport.Companion.CONTACTS_BUDGET_BYTES
import org.handover.android.NativeTransport.Companion.MAX_CONTACT_FIELD_CHARS
import org.handover.android.NativeTransport.Companion.MAX_CONTACT_VALUES
import org.handover.android.NativeTransport.Companion.MAX_CHUNKED_CONTACTS
import org.handover.android.NativeTransport.Companion.MAX_CHUNKED_CONTACT_BYTES
import org.handover.android.NativeTransport.Companion.MAX_CHUNKED_CONTACT_CHUNKS

internal class ContactRefresh(private val transport: NativeTransport) {
    private val worker = java.util.concurrent.ScheduledThreadPoolExecutor(1).apply { removeOnCancelPolicy = true }
    private var pending: java.util.concurrent.ScheduledFuture<*>? = null
    private var observer: android.database.ContentObserver? = null
    val syncLock = Any()

    @Synchronized fun watch(session: NativeTransport.OutputSession) {
        if (observer != null || worker.isShutdown || !transport.ownsOutput(session)) return
        val changes = object : android.database.ContentObserver(null) {
            override fun onChange(selfChange: Boolean) = schedule(session)
        }
        runCatching {
            transport.context.contentResolver.registerContentObserver(ContactsContract.AUTHORITY_URI, true, changes)
            observer = changes
        }
    }

    @Synchronized private fun schedule(session: NativeTransport.OutputSession) {
        if (observer == null || worker.isShutdown || !transport.ownsOutput(session)) return
        pending?.cancel(false)
        pending = worker.schedule({
            synchronized(syncLock) {
                if (transport.ownsOutput(session)) transport.syncSnapshot(true, session)
            }
        }, 1200, java.util.concurrent.TimeUnit.MILLISECONDS)
    }

    @Synchronized fun dispatchSync(chunked: Boolean) {
        if (worker.isShutdown) return
        val session = transport.pairedOutput() ?: return
        runCatching {
            worker.execute {
                synchronized(syncLock) {
                    if (transport.ownsOutput(session)) {
                        transport.extendConnectionWakeLock(30_000L)
                        transport.syncSnapshot(chunked, session)
                    }
                }
            }
        }
    }

    @Synchronized fun disconnect() {
        pending?.cancel(false)
        observer?.let { runCatching { transport.context.contentResolver.unregisterContentObserver(it) } }
        observer = null
    }

    @Synchronized fun close() {
        disconnect()
        worker.shutdownNow()
    }
}

fun NativeTransport.requestContactsSync(chunked: Boolean = contactsChunkedSupported): Boolean {
    val session = pairedOutput() ?: return false
    return synchronized(contactRefresh.syncLock) {
        ownsOutput(session) && syncSnapshot(chunked, session)
    }
}

private fun NativeTransport.syncSnapshot(chunked: Boolean, session: NativeTransport.OutputSession): Boolean {
    if (serverFingerprint == null) return false
    val generation = if (chunked) java.util.UUID.randomUUID().toString() else null
    val requestSocket = if (chunked) session.socket else null
    val requestOutput = if (chunked) session.stream else null
    if (chunked && (requestSocket == null || requestOutput == null)) return false
    fun fail(failure: String) {
        if (generation != null && requestSocket != null && requestOutput != null) {
            queueContactsError(contactErrorFrame(generation, failure), requestSocket, requestOutput)
        }
    }
    if (context.checkSelfPermission("android.permission.READ_CONTACTS") !=
        android.content.pm.PackageManager.PERMISSION_GRANTED
    ) {
        fail("permission_denied")
        return false
    }

    if (chunked) contactRefresh.watch(session)
    val snapshot = try {
        readContacts(chunked)
    } catch (_: ContactSnapshotTooLarge) {
        fail("too_large")
        return false
    } catch (_: SecurityException) {
        fail("permission_denied")
        return false
    } catch (_: Exception) {
        fail("rejected")
        return false
    } ?: run {
        fail("rejected")
        return false
    }

    if (!ownsOutput(session)) return false
    if (!chunked) {
        send(JSONObject().put("type", "contacts_sync").put("protocol", 1)
            .put("complete", !snapshot.truncated)
            .put("contacts", org.json.JSONArray().apply { snapshot.contacts.forEach(::put) }))
        return true
    }

    val frames = buildContactChunksWithSizes(generation!!, snapshot.contacts, snapshot.sizes)
        ?: run {
            fail("too_large")
            return false
        }
    if (!queueContactsBatch(frames, requestSocket!!, requestOutput!!)) {
        fail("rejected")
        return false
    }
    return true
}

private data class ContactSnapshot(
    val contacts: List<JSONObject>,
    val sizes: IntArray,
    val truncated: Boolean,
)

private const val CONTACT_BATCH = 256

private class ContactValues {
    val phones = org.json.JSONArray()
    val emails = org.json.JSONArray()
}

private fun NativeTransport.contactValues(ids: List<String>, chunked: Boolean): Map<String, ContactValues> {
    val values = mutableMapOf<String, ContactValues>()
    val phone = ContactsContract.CommonDataKinds.Phone.CONTENT_ITEM_TYPE
    val email = ContactsContract.CommonDataKinds.Email.CONTENT_ITEM_TYPE
    val placeholders = ids.joinToString(",") { "?" }
    val cursor = context.contentResolver.query(
        ContactsContract.Data.CONTENT_URI,
        arrayOf(ContactsContract.Data.CONTACT_ID, ContactsContract.Data.MIMETYPE, ContactsContract.Data.DATA1),
        "${ContactsContract.Data.CONTACT_ID} IN ($placeholders) AND ${ContactsContract.Data.MIMETYPE} IN (?,?)",
        (ids + phone + email).toTypedArray(), null,
    )
    if (chunked && cursor == null) throw IllegalStateException("contact details unavailable")
    cursor?.use {
        while (it.moveToNext()) {
            val value = it.getString(2) ?: continue
            val entry = values.getOrPut(it.getString(0)) { ContactValues() }
            val list = if (it.getString(1) == phone) entry.phones else entry.emails
            if (list.length() < MAX_CONTACT_VALUES) list.put(value.take(MAX_CONTACT_FIELD_CHARS))
        }
    }
    return values
}

private fun NativeTransport.readContacts(chunked: Boolean): ContactSnapshot? {
    val contacts = mutableListOf<JSONObject>()
    val sizes = ArrayList<Int>()
    var usedBytes = 0
    var truncated = false
    val projection = arrayOf(
        ContactsContract.Contacts._ID,
        ContactsContract.Contacts.DISPLAY_NAME,
        ContactsContract.Contacts.PHOTO_THUMBNAIL_URI,
        ContactsContract.Contacts.PHOTO_URI,
        ContactsContract.Contacts.PHOTO_FILE_ID,
        ContactsContract.Contacts.LOOKUP_KEY,
    )
    val cursor = context.contentResolver.query(
        ContactsContract.Contacts.CONTENT_URI, projection, null, null,
        ContactsContract.Contacts.DISPLAY_NAME + " COLLATE NOCASE ASC",
    ) ?: return if (chunked) null else ContactSnapshot(emptyList(), IntArray(0), true)
    cursor.use {
        val idIndex = it.getColumnIndexOrThrow(ContactsContract.Contacts._ID)
        val nameIndex = it.getColumnIndexOrThrow(ContactsContract.Contacts.DISPLAY_NAME)
        val photoIndex = it.getColumnIndexOrThrow(ContactsContract.Contacts.PHOTO_THUMBNAIL_URI)
        val fullPhotoIndex = it.getColumnIndexOrThrow(ContactsContract.Contacts.PHOTO_URI)
        val photoFileIndex = it.getColumnIndexOrThrow(ContactsContract.Contacts.PHOTO_FILE_ID)
        val lookupIndex = it.getColumnIndexOrThrow(ContactsContract.Contacts.LOOKUP_KEY)
        var batch = emptyMap<String, ContactValues>()
        while (it.moveToNext()) {
            if (chunked && contacts.size >= MAX_CHUNKED_CONTACTS) throw ContactSnapshotTooLarge()
            if (it.position % CONTACT_BATCH == 0) {
                val first = it.position
                val ids = ArrayList<String>(CONTACT_BATCH)
                do {
                    ids.add(it.getString(idIndex))
                } while (ids.size < CONTACT_BATCH && it.moveToNext())
                check(it.moveToPosition(first))
                batch = contactValues(ids, chunked)
            }
            val id = it.getString(idIndex)
            val item = JSONObject().put("local_id", id.take(MAX_CONTACT_FIELD_CHARS))
                .put("display_name", (it.getString(nameIndex) ?: "").take(MAX_CONTACT_FIELD_CHARS))
            val details = batch[id] ?: ContactValues()
            item.put("phones", details.phones).put("emails", details.emails)
            val thumbnailPhotoUri = it.getString(photoIndex)
            val fullPhotoUri = it.getString(fullPhotoIndex)
            val photoFileId = it.getLong(photoFileIndex).takeIf { value -> value > 0 }
            if (thumbnailPhotoUri != null || fullPhotoUri != null || photoFileId != null) {
                val lookupKey = it.getString(lookupIndex)
                val photo = encodeContactPhoto(
                    id,
                    thumbnailPhotoUri?.let(Uri::parse) ?: fullPhotoUri?.let(Uri::parse),
                    photoFileId,
                    lookupKey,
                )
                val encodedPhotoBytes = photo?.length ?: 0
                val withinPhotoLimit = if (chunked) {
                    encodedPhotoBytes <= 48 * 1024
                } else {
                    usedBytes + encodedPhotoBytes <= 48 * 1024
                }
                if (!photo.isNullOrEmpty() && withinPhotoLimit) {
                    item.put("photo", photo)
                }
            }
            val itemBytes = utf8ByteLength(item.toString())
            if (chunked) {
                // Match the receiver's conservative record accounting exactly.
                if (usedBytes + itemBytes + 1 > MAX_CHUNKED_CONTACT_BYTES) {
                    throw ContactSnapshotTooLarge()
                }
            } else if (usedBytes + itemBytes + 1 > CONTACTS_BUDGET_BYTES) {
                android.util.Log.i("Handover", "contacts snapshot truncated to frame budget")
                truncated = true
                break
            }
            contacts.add(item)
            sizes.add(itemBytes)
            usedBytes += itemBytes + 1
        }
    }
    return ContactSnapshot(contacts, sizes.toIntArray(), truncated)
}

private fun utf8ByteLength(value: String): Int {
    var bytes = 0
    var i = 0
    val len = value.length
    while (i < len) {
        val c = value[i].code
        when {
            c < 0x80 -> bytes += 1
            c < 0x800 -> bytes += 2
            c in 0xD800..0xDBFF && i + 1 < len && value[i + 1].code in 0xDC00..0xDFFF -> {
                bytes += 4
                i++
            }
            else -> bytes += 3
        }
        i++
    }
    return bytes
}

private class ContactSnapshotTooLarge : RuntimeException()

internal fun buildContactChunks(generation: String, contacts: List<JSONObject>): List<JSONObject>? {
    val sizes = IntArray(contacts.size) { utf8ByteLength(contacts[it].toString()) }
    return buildContactChunksWithSizes(generation, contacts, sizes)
}

private fun buildContactChunksWithSizes(
    generation: String,
    contacts: List<JSONObject>,
    sizes: IntArray,
): List<JSONObject>? {
    val chunks = mutableListOf<JSONObject>()
    val current = mutableListOf<JSONObject>()
    // Count each encoded object once. The empty array already includes both
    // brackets, and the final "true" is one byte shorter than "false".
    fun envelopeBytes() = utf8ByteLength(contactChunkFrame(generation, chunks.size, false, emptyList()).toString())
    var used = envelopeBytes()
    for (index in contacts.indices) {
        val contact = contacts[index]
        val bytes = sizes[index]
        val comma = if (current.isEmpty()) 0 else 1
        if (used + comma + bytes > CONTACTS_BUDGET_BYTES) {
            if (current.isEmpty() || chunks.size + 1 >= MAX_CHUNKED_CONTACT_CHUNKS) return null
            chunks.add(contactChunkFrame(generation, chunks.size, false, current))
            current.clear()
            used = envelopeBytes()
            if (used + bytes > CONTACTS_BUDGET_BYTES) return null
        }
        if (current.isNotEmpty()) used++
        used += bytes
        current.add(contact)
    }
    chunks.add(contactChunkFrame(generation, chunks.size, true, current))
    return chunks
}

private fun contactChunkFrame(
    generation: String,
    index: Int,
    done: Boolean,
    contacts: List<JSONObject>,
) = JSONObject().put("type", "contacts_chunk").put("protocol", 1)
    .put("generation", generation).put("index", index).put("done", done)
    .put("contacts", org.json.JSONArray().apply { contacts.forEach(::put) })

private fun contactErrorFrame(generation: String, failure: String) =
    JSONObject().put("type", "contacts_error").put("protocol", 1)
        .put("generation", generation).put("failure", failure)

private fun computeContactPhotoSampleSize(width: Int, height: Int, targetDim: Int = 96): Int {
    if (width <= 0 || height <= 0) return 1
    var sampleSize = 1
    val maxDim = maxOf(width, height)
    while (maxDim / (sampleSize * 2) >= targetDim) {
        sampleSize *= 2
    }
    return sampleSize
}

private fun decodeSampledContactPhoto(openStream: () -> java.io.InputStream?): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    openStream()?.use { BitmapFactory.decodeStream(it, null, bounds) } ?: return null
    val options = BitmapFactory.Options().apply {
        inSampleSize = computeContactPhotoSampleSize(bounds.outWidth, bounds.outHeight)
    }
    return openStream()?.use { BitmapFactory.decodeStream(it, null, options) }
}

private fun decodeSampledContactPhoto(blob: ByteArray): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(blob, 0, blob.size, bounds)
    val options = BitmapFactory.Options().apply {
        inSampleSize = computeContactPhotoSampleSize(bounds.outWidth, bounds.outHeight)
    }
    return BitmapFactory.decodeByteArray(blob, 0, blob.size, options)
}

internal fun NativeTransport.encodeContactPhoto(
    contactId: String,
    thumbnailUri: Uri?,
    photoFileId: Long?,
    lookupKey: String?,
): String? = runCatching {
    val contactUri = ContactsContract.Contacts.CONTENT_URI.buildUpon()
        .appendPath(contactId).build()
    val lookupUri = lookupKey?.let {
        ContactsContract.Contacts.getLookupUri(contactId.toLong(), it)
    }
    val fileUri = photoFileId?.let {
        ContactsContract.DisplayPhoto.CONTENT_URI.buildUpon().appendPath(it.toString()).build()
    }
    val bitmap = thumbnailUri?.let { uri -> decodeSampledContactPhoto { context.contentResolver.openInputStream(uri) } }
        ?: fileUri?.let { uri -> decodeSampledContactPhoto { context.contentResolver.openInputStream(uri) } }
        ?: lookupUri?.let { uri ->
            decodeSampledContactPhoto {
                ContactsContract.Contacts.openContactPhotoInputStream(context.contentResolver, uri, true)
            }
        }
        ?: decodeSampledContactPhoto {
            ContactsContract.Contacts.openContactPhotoInputStream(context.contentResolver, contactUri, true)
        }
        ?: context.contentResolver.query(
            ContactsContract.Data.CONTENT_URI,
            arrayOf(
                ContactsContract.Data.DATA15,
                ContactsContract.CommonDataKinds.Photo.PHOTO_FILE_ID,
            ),
            "${ContactsContract.Data.CONTACT_ID}=? AND ${ContactsContract.Data.MIMETYPE}=?",
            arrayOf(
                contactId,
                ContactsContract.CommonDataKinds.Photo.CONTENT_ITEM_TYPE,
            ),
            null,
        )?.use { cursor ->
            if (!cursor.moveToFirst()) return@use null
            if (!cursor.isNull(0)) {
                decodeSampledContactPhoto(cursor.getBlob(0))
            } else if (!cursor.isNull(1)) {
                val id = cursor.getLong(1)
                val uri = ContactsContract.DisplayPhoto.CONTENT_URI.buildUpon()
                    .appendPath(id.toString()).build()
                decodeSampledContactPhoto { context.contentResolver.openInputStream(uri) }
            } else null
        }
        ?: return@runCatching null
    val size = maxOf(bitmap.width, bitmap.height)
    val scaled = if (size > 96) {
        val scale = 96f / size
        Bitmap.createScaledBitmap(
            bitmap, (bitmap.width * scale).toInt().coerceAtLeast(1),
            (bitmap.height * scale).toInt().coerceAtLeast(1), true,
        )
    } else bitmap
    ByteArrayOutputStream().use { output ->
        if (!scaled.compress(Bitmap.CompressFormat.JPEG, 70, output)) return@runCatching null
        Base64.encodeToString(output.toByteArray(), Base64.NO_WRAP)
    }.also {
        if (scaled !== bitmap) scaled.recycle()
        bitmap.recycle()
    }
}.getOrNull()
