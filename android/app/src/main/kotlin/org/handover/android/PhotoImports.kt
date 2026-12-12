package org.handover.android

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.Intent
import android.database.ContentObserver
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.MediaStore
import android.widget.Toast
import java.util.UUID
import java.security.MessageDigest
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit
import org.json.JSONObject

private const val TREE = "photo_import_tree"
private const val PEER = "photo_import_peer"
internal const val PICK_PHOTOS_FOLDER = 49
private val photoTypes = setOf("image/jpeg", "image/png", "image/webp", "image/heic", "image/heif")

internal fun Context.releaseUnusedFolder(raw: String) {
    val prefs = getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
    if (raw == prefs.getString(TREE, null) || raw == prefs.getString("shared_folder_tree", null)) return
    runCatching { contentResolver.releasePersistableUriPermission(Uri.parse(raw), Intent.FLAG_GRANT_READ_URI_PERMISSION) }
}

internal fun Context.stopPhotoImport() {
    val prefs = getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
    val old = prefs.getString(TREE, null)
    prefs.edit().remove(TREE).remove(PEER).apply()
    old?.let(::releaseUnusedFolder)
}

internal fun MainActivity.photoImportDialog() {
    val prefs = getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
    val configured = prefs.contains(TREE)
    val status = if (configured) HandoverForegroundService.importStatus() else "Off"
    val dialog = AlertDialog.Builder(this).setTitle("Automatic photo import")
        .setMessage("$status\n\nCopy existing and new photos in one folder to Downloads/Handover/Photos on the paired computer. Only direct children up to 100 MiB are imported. No deletions are synced.")
        .setPositiveButton(if (configured) "Change folder" else "Choose folder") { _, _ ->
            if (NativeTransport.trustedPeerFingerprint(this) == null) {
                Toast.makeText(this, "Pair your computer first", Toast.LENGTH_SHORT).show()
            } else startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION), PICK_PHOTOS_FOLDER)
        }
    if (configured) dialog.setNegativeButton("Stop import") { _, _ ->
        stopPhotoImport()
        HandoverForegroundService.refreshPhotoImports()
    }.setNeutralButton("Check now") { _, _ -> HandoverForegroundService.refreshPhotoImports(verify = true) }
    dialog.show()
}

internal fun MainActivity.acceptPhotoFolder(result: Int, data: Intent?) {
    if (result != Activity.RESULT_OK) return
    val uri = data?.data ?: return
    val peer = NativeTransport.trustedPeerFingerprint(this) ?: return
    if (runCatching { contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }.isFailure) {
        Toast.makeText(this, "Folder access could not be retained", Toast.LENGTH_LONG).show()
        return
    }
    val prefs = getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
    val previous = prefs.getString(TREE, null)
    prefs.edit().putString(TREE, uri.toString()).putString(PEER, peer).apply()
    previous?.let(::releaseUnusedFolder)
    HandoverForegroundService.refreshPhotoImports()
    Toast.makeText(this, "Import enabled for this folder", Toast.LENGTH_SHORT).show()
}

/** One cursor, one outstanding file and one coalesced rescan per phone. */
internal class PhotoImports(private val transport: NativeTransport) {
    private val resolver = transport.context.contentResolver
    private val worker = ScheduledThreadPoolExecutor(1).apply { removeOnCancelPolicy = true }
    private val receipts = transport.context.getSharedPreferences("photo_import_receipts", Context.MODE_PRIVATE)
    private val observer = object : ContentObserver(null) {
        override fun onChange(selfChange: Boolean) = schedule(1500)
    }
    @Volatile var supported = false
    @Volatile var status = "Waiting for the desktop"
    @Volatile private var generation = 0L
    @Volatile private var waiting: Pair<String, CompletableFuture<Boolean>>? = null
    private var verifyNext = false
    private var scheduled: ScheduledFuture<*>? = null

    @Synchronized fun disconnect() {
        generation++
        verifyNext = false
        scheduled?.cancel(false)
        waiting?.second?.complete(false)
        runCatching { resolver.unregisterContentObserver(observer) }
        status = "Waiting for the desktop"
    }

    fun close() { disconnect(); worker.shutdownNow() }

    @Synchronized fun refresh(verify: Boolean = false) {
        disconnect()
        val tree = transport.preferences.getString(TREE, null)?.let(Uri::parse) ?: return
        val session = transport.pairedOutput() ?: return
        if (session.fingerprint != transport.preferences.getString(PEER, null)) return
        if (!supported) { status = "Desktop does not support photo import"; return }
        runCatching { resolver.registerContentObserver(tree, true, observer) }
        runCatching { resolver.registerContentObserver(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, observer) }
        verifyNext = verify
        schedule(0)
    }

    @Synchronized private fun schedule(delay: Long) {
        if (worker.isShutdown || !supported) return
        val session = transport.pairedOutput() ?: return
        val tree = transport.preferences.getString(TREE, null)?.let(Uri::parse) ?: return
        val token = generation
        scheduled?.cancel(false)
        scheduled = worker.schedule(work@{
            fun active() = token == generation && transport.ownsOutput(session) &&
                transport.preferences.getString(PEER, null) == session.fingerprint &&
                transport.preferences.getString(TREE, null) == tree.toString()
            if (!active()) return@work
            status = "Checking folder…"
            val result = try {
                val verify = synchronized(this) {
                    if (token != generation) return@work
                    verifyNext.also { verifyNext = false }
                }
                reconcile(tree, session, verify, ::active)
            } catch (_: SecurityException) {
                "Access lost. Choose the folder again."
            } catch (_: Exception) {
                "Import interrupted. Check the folder and connection."
            }
            if (active()) status = result
        }, delay, TimeUnit.MILLISECONDS)
    }

    private fun reconcile(tree: Uri, session: NativeTransport.OutputSession, verify: Boolean, active: () -> Boolean): String {
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
        val columns = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_MIME_TYPE, Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED)
        var imported = 0
        var skipped = 0
        val cursor = resolver.query(children, columns, null, null, null) ?: return "Folder unavailable"
        cursor.use {
            while (active() && it.moveToNext()) {
                val mime = it.getString(1)
                if (mime !in photoTypes) continue
                val size = it.getLong(2)
                if (size !in 1..NativeTransport.MAX_FILE_BYTES) { skipped++; continue }
                val uri = DocumentsContract.buildDocumentUriUsingTree(tree, it.getString(0))
                val key = receiptHash(session.fingerprint, uri.toString(), null)
                val modified = it.getLong(3)
                val version = "$size:$modified"
                val prior = receipts.getString(key, null)
                if (photoUnchanged(prior, version, verify || modified <= 0) {
                        resolver.openInputStream(uri)?.use { input ->
                            photoDigest(input, size, active)
                        }
                    }) continue
                status = "Importing photos · $imported saved this pass"
                val hash = send(session, uri, mime, size, active)
                    ?: return "Import paused. Check access, free space and connection."
                if (active()) receipts.edit().putString(key, "$version:$hash").apply()
                imported++
            }
        }
        return "Last check · $imported confirmed · $skipped skipped"
    }

    private fun send(session: NativeTransport.OutputSession, uri: Uri, mime: String, size: Long, active: () -> Boolean): String? {
        val id = UUID.randomUUID().toString().replace("-", "")
        val receipt = CompletableFuture<Boolean>()
        waiting = id to receipt
        try {
            if (!active()) return null
            val uploaded = CompletableFuture<String?>()
            val queued = transport.enqueue {
                var started = false
                try {
                    check(active() && !receipt.isDone)
                    val digest = MessageDigest.getInstance("SHA-256")
                    transport.streamOutboundFile(session, uri, size, JSONObject().put("type", "photo_import")
                        .put("protocol", 1).put("transfer_id", id).put("size", size).put("mime", mime), digest) {
                        check(active() && !receipt.isDone)
                        started = true
                    }
                    uploaded.complete(digest.photoHex())
                } catch (_: Exception) {
                    uploaded.complete(null)
                    receipt.complete(false)
                    if (started) runCatching(session.socket::close)
                }
            }
            if (!queued || !receipt.get(120, TimeUnit.SECONDS)) return null
            return uploaded.get(120, TimeUnit.SECONDS)
        } finally {
            receipt.complete(false)
            waiting = null
        }
    }

    fun acknowledge(id: String, success: Boolean): Boolean {
        val current = waiting?.takeIf { it.first == id } ?: return false
        current.second.complete(success)
        return true
    }
}
