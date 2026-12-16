package org.handover.android

import android.content.ContentResolver
import android.net.Uri
import android.os.CancellationSignal
import android.provider.DocumentsContract
import org.json.JSONArray
import org.json.JSONObject
import java.io.Closeable
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.SocketTimeoutException
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import org.handover.android.NativeTransport.Companion.MAX_FILE_BYTES
import org.handover.android.NativeTransport.Companion.STREAM_BUFFER_BYTES
import org.handover.android.NativeTransport.Companion.TRANSFER_INTERRUPTED
import org.handover.android.NativeTransport.Companion.isTransferId

internal fun NativeTransport.selectedShareTree(): Uri? =
    preferences.getString("shared_folder_tree", null)?.let(Uri::parse)

internal fun safeTreePathParts(path: String): List<String> {
    require(path.toByteArray(Charsets.UTF_8).size <= 512)
    require(!path.startsWith('/') && '\\' !in path && path.none(Char::isISOControl))
    if (path == ".") return emptyList()
    return path.split('/').also { parts ->
        require(parts.all { it.isNotEmpty() && it != "." && it != ".." && it.toByteArray(Charsets.UTF_8).size <= 255 })
    }
}

private data class PhoneFileScope(val allStorage: Boolean, val tree: Uri?, val epoch: Long)
private fun NativeTransport.phoneFileScope() = PhoneFileScope(
    preferences.getBoolean("shared_storage_all", false), selectedShareTree(), preferences.getLong("shared_folder_epoch", 0),
)
private fun NativeTransport.checkPhoneFileScope(scope: PhoneFileScope) {
    if (phoneFileScope() != scope) throw SecurityException("file sharing changed")
    if (scope.allStorage) {
        if (!hasAllPhoneFilesAccess()) throw SecurityException("all-files permission required")
    } else if (scope.tree == null) throw SecurityException("folder permission required")
}

/** Captures the sharing grant; later operations cannot silently switch roots or modes. */
internal class PhoneFilesAccess(private val transport: NativeTransport) {
    private val scope = transport.phoneFileScope()
    fun check() = transport.checkPhoneFileScope(scope)
    fun open(path: String, cancellation: CancellationSignal, active: () -> Unit): PhoneFileSource =
        transport.openSharedPhoneFile(scope, path, cancellation, active)
    fun list(path: String, cancellation: CancellationSignal, active: () -> Unit, limit: Int = 512): List<PhoneFileEntry> =
        transport.listSharedPhoneDirectory(scope, path, cancellation, active, limit)
}

private val documentColumns = arrayOf(
    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
    DocumentsContract.Document.COLUMN_DISPLAY_NAME,
    DocumentsContract.Document.COLUMN_MIME_TYPE,
    DocumentsContract.Document.COLUMN_SIZE,
    DocumentsContract.Document.COLUMN_FLAGS,
)
private data class PhoneDocument(val uri: Uri, val name: String, val directory: Boolean, val virtual: Boolean, val size: Long?)

private fun document(cursor: android.database.Cursor, root: Uri): PhoneDocument {
    fun index(name: String) = cursor.getColumnIndexOrThrow(name)
    val size = index(DocumentsContract.Document.COLUMN_SIZE)
    return PhoneDocument(
        DocumentsContract.buildDocumentUriUsingTree(root, cursor.getString(index(DocumentsContract.Document.COLUMN_DOCUMENT_ID))),
        cursor.getString(index(DocumentsContract.Document.COLUMN_DISPLAY_NAME)) ?: throw FileNotFoundException(),
        cursor.getString(index(DocumentsContract.Document.COLUMN_MIME_TYPE)) == DocumentsContract.Document.MIME_TYPE_DIR,
        cursor.getInt(index(DocumentsContract.Document.COLUMN_FLAGS)) and DocumentsContract.Document.FLAG_VIRTUAL_DOCUMENT != 0,
        if (cursor.isNull(size)) null else cursor.getLong(size).takeIf { it >= 0 },
    )
}

private fun resolveTreePath(resolver: ContentResolver, root: Uri, path: String, cancellation: CancellationSignal, active: () -> Unit): PhoneDocument {
    active()
    val rootUri = DocumentsContract.buildDocumentUriUsingTree(root, DocumentsContract.getTreeDocumentId(root))
    var current = resolver.query(rootUri, documentColumns, null, null, null, cancellation)?.use { cursor ->
        if (!cursor.moveToFirst()) throw FileNotFoundException()
        document(cursor, root)
    } ?: throw FileNotFoundException()
    for (part in safeTreePathParts(path)) {
        active()
        require(current.directory && !current.virtual)
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(root, DocumentsContract.getDocumentId(current.uri))
        var matched: PhoneDocument? = null
        resolver.query(children, documentColumns, null, null, null, cancellation)?.use { cursor ->
            var scanned = 0
            while (cursor.moveToNext()) {
                if ((scanned and 255) == 0) active()
                if (++scanned > 100_000) throw IOException("directory exceeds scan bound")
                if (cursor.getString(cursor.getColumnIndexOrThrow(DocumentsContract.Document.COLUMN_DISPLAY_NAME)) == part) {
                    require(matched == null)
                    matched = document(cursor, root)
                }
            }
        } ?: throw FileNotFoundException()
        current = matched ?: throw FileNotFoundException()
        require(!current.virtual)
    }
    return current
}

private fun NativeTransport.listSharedPhoneDirectory(scope: PhoneFileScope, path: String, cancellation: CancellationSignal, active: () -> Unit, limit: Int = 512): List<PhoneFileEntry> {
    checkPhoneFileScope(scope)
    if (scope.allStorage) return LocalPhoneStorage(phoneStorageRoots(context)).list(path, limit, active)
    val root = scope.tree ?: throw SecurityException()
    val target = resolveTreePath(context.contentResolver, root, path, cancellation, active)
    require(target.directory)
    val children = DocumentsContract.buildChildDocumentsUriUsingTree(root, DocumentsContract.getDocumentId(target.uri))
    val entries = mutableListOf<PhoneFileEntry>()
    context.contentResolver.query(children, documentColumns, null, null, null, cancellation)?.use { cursor ->
        var scanned = 0
        while (scanned < limit && cursor.moveToNext()) {
            if ((scanned and 255) == 0) active()
            scanned++
            val item = document(cursor, root)
            if (item.virtual || runCatching { safeTreePathParts(item.name).single() }.isFailure) continue
            entries += PhoneFileEntry(item.name, item.directory, item.size)
        }
    } ?: throw FileNotFoundException()
    return entries
}

private fun NativeTransport.openSharedPhoneFile(scope: PhoneFileScope, path: String, cancellation: CancellationSignal, active: () -> Unit): PhoneFileSource {
    active()
    checkPhoneFileScope(scope)
    if (scope.allStorage) return LocalPhoneStorage(phoneStorageRoots(context)).open(path)
    val root = scope.tree ?: throw SecurityException()
    val item = resolveTreePath(context.contentResolver, root, path, cancellation, active)
    require(!item.directory && !item.virtual && item.name == safeTreePathParts(path).last())
    val descriptor = context.contentResolver.openAssetFileDescriptor(item.uri, "r", cancellation) ?: throw FileNotFoundException()
    return try { PhoneFileSource(item.name, item.size, item.uri, descriptor.createInputStream()) }
    catch (error: Exception) { descriptor.close(); throw error }
}

internal fun copyBounded(input: InputStream, output: OutputStream, limit: Long, checkActive: () -> Unit = {}): Long {
    val buffer = ByteArray(STREAM_BUFFER_BYTES)
    var total = 0L
    while (true) {
        checkActive()
        val count = input.read(buffer)
        checkActive()
        if (count < 0) return total
        if (count == 0) continue
        if (count.toLong() > limit - total) throw FileTooLarge()
        output.write(buffer, 0, count)
        total += count
    }
}

private class FileTooLarge : IOException()
