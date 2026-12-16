package org.handover.android

import android.annotation.SuppressLint
import android.content.ContentValues
import android.content.Intent
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.EOFException
import java.io.File
import java.io.FileOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.SocketTimeoutException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.UUID
import java.util.concurrent.TimeUnit
import org.handover.android.NativeTransport.Companion.ACTION_SHARE_RECEIVED
import org.handover.android.NativeTransport.Companion.ACTION_TRANSFER_RESULT
import org.handover.android.NativeTransport.Companion.INBOUND_TRANSFER_TIMEOUT_MS
import org.handover.android.NativeTransport.Companion.MAX_PENDING_TRANSFERS
import org.handover.android.NativeTransport.Companion.SHARE_CHANNEL
import org.handover.android.NativeTransport.Companion.SOCKET_READ_TIMEOUT_MS
import org.handover.android.NativeTransport.Companion.STREAM_BUFFER_BYTES
import org.handover.android.NativeTransport.Companion.TAG
import org.handover.android.NativeTransport.Companion.TRANSFER_INTERRUPTED
import org.handover.android.NativeTransport.Companion.TRANSFER_STORAGE
import org.handover.android.NativeTransport.Companion.TRANSFER_TIMEOUT_MS
import org.handover.android.NativeTransport.Companion.TRANSFER_TIMED_OUT
import org.handover.android.NativeTransport.Companion.fileMetadata
import org.handover.android.NativeTransport.Companion.isSafeBrowsePath
import org.handover.android.NativeTransport.Companion.isSafeCommandName
import org.handover.android.NativeTransport.Companion.isTransferId
import org.handover.android.NativeTransport.Companion.isValidShareUrl
import org.handover.android.NativeTransport.Companion.remainingTransferTimeoutMillis
import org.handover.android.NativeTransport.Companion.transferDeadlineExpired
import org.handover.android.NativeTransport.Companion.uniqueDestination

/** Sends a URL to the one explicitly paired desktop. */
internal fun NativeTransport.shareUrl(url: String, expectedPeer: String, title: String? = null,
    requiredSession: NativeTransport.OutputSession? = null, allowed: () -> Boolean = { true }): Boolean {
    val session = pairedOutput()?.takeIf { it.fingerprint == expectedPeer && (requiredSession == null || it === requiredSession) } ?: return false
    if (!isValidShareUrl(url)) return false
    val pageTitle = title?.takeIf { pagesSupported && ContinuePage.isWebPage(url) }
    if (requiredSession != null && pageTitle == null) return false
    val transferId = if (pageTitle == null) {
        registerTransfer(session, "url", url, Uri.parse(url))
    } else {
        registerTransfer(session, "url", "Web page", null)
    } ?: return false
    return enqueue {
        try {
            val sent = withPairedOutput(session) { stream ->
                if (!allowed()) return@withPairedOutput false
                write(stream, JSONObject().put("type", "share_url").put("protocol", 1)
                    .put("transfer_id", transferId).put("url", url)
                    .apply { pageTitle?.let { put("page_title", it) } })
                true
            }
            if (sent) announceAccepted(transferId)
            else completeTransfer(transferId, "failed", TRANSFER_INTERRUPTED)
        } catch (_: Exception) {
            completeTransfer(transferId, "failed", TRANSFER_INTERRUPTED)
            runCatching(session.socket::close)
        }
    }.also { if (!it) completeTransfer(transferId, "failed", TRANSFER_INTERRUPTED) }
}

internal fun NativeTransport.shareFile(uri: Uri, expectedPeer: String, expectedName: String): Boolean {
    fun reject(reason: String): Boolean {
        publishTransferResult(JSONObject().put("transfer_id", UUID.randomUUID().toString().replace("-", ""))
            .put("status", "failed").put("kind", "file").put("uri", uri.toString())
            .put("name", NativeTransport.safeFileName(expectedName) ?: "Selected file").put("reason", reason))
        return false
    }
    val session = pairedOutput() ?: return reject("disconnected")
    if (session.fingerprint != expectedPeer) return reject("peer_changed")
    var invalidReason = "unreadable"
    val metadata = try {
        fileMetadata(context.contentResolver, uri, null) { invalidReason = it }
    } catch (_: SecurityException) {
        return reject("permission_required")
    } catch (_: Exception) {
        return reject("unreadable")
    } ?: return reject(invalidReason)
    if (metadata.first != expectedName) return reject("name_changed")
    val transferId = registerTransfer(session, "file", metadata.first, uri) ?: return reject("queue_full")
    return enqueue {
        var streamStarted = false
        try {
            if (!ownsOutput(session)) throw java.io.IOException("Connection changed")
            streamOutboundFile(session, uri, metadata.second, JSONObject().put("type", "share_file").put("protocol", 1)
                .put("transfer_id", transferId).put("name", metadata.first).put("size", metadata.second)) {
                announceAccepted(transferId)
                streamStarted = true
            }
        } catch (error: Exception) {
            Log.w(TAG, "native file share failed: ${error.javaClass.simpleName}")
            val reason = when (error) {
                is SecurityException -> "permission_required"
                is java.io.FileNotFoundException -> "unreadable"
                is EOFException -> "source_changed"
                is SocketTimeoutException -> TRANSFER_TIMED_OUT
                else -> if (!ownsOutput(session)) "disconnected" else if (streamStarted) TRANSFER_INTERRUPTED else "unreadable"
            }
            completeTransfer(transferId, "failed", reason)
            // Only a started frame/raw stream requires disconnecting. An
            // unreadable source must not prevent the other files from sending.
            if (streamStarted) runCatching(session.socket::close)
        }
    }.also { if (!it) completeTransfer(transferId, "failed", "queue_full") }
}

/** Serialize the frame and its bytes on the writer, never switching streams. */
internal fun NativeTransport.streamOutboundFile(
    session: NativeTransport.OutputSession, uri: Uri, size: Long, header: JSONObject,
    digest: java.security.MessageDigest? = null,
    beforeHeader: () -> Unit = {},
) {
    extendConnectionWakeLock(TRANSFER_TIMEOUT_MS)
    context.contentResolver.openInputStream(uri)?.use { input ->
        withPairedOutput(session) { beforeHeader(); write(it, header) }
        val buffer = ByteArray(STREAM_BUFFER_BYTES)
        var remaining = size
        while (remaining > 0) {
            if (!ownsOutput(session)) throw java.io.IOException("Connection changed")
            val count = input.read(buffer, 0, minOf(buffer.size.toLong(), remaining).toInt())
            if (count <= 0) throw EOFException("file changed while sharing")
            digest?.update(buffer, 0, count)
            withPairedOutput(session) { it.write(buffer, 0, count) }
            remaining -= count
        }
        withPairedOutput(session) { it.flush() }
    } ?: throw java.io.FileNotFoundException()
}

/** Request a directory listing from the paired Linux daemon. The daemon
 * must apply its own configured browse root before serving entries. */
fun NativeTransport.requestLinuxDirectory(path: String = "."): Boolean {
    if (serverFingerprint == null || !isSafeBrowsePath(path)) return false
    send(JSONObject().put("type", "filesystem_list").put("protocol", 1)
        .put("request_id", UUID.randomUUID().toString().replace("-", ""))
        .put("path", path))
    return true
}

/** Run a command from the Linux-side allowlist. The name is the only
 * command data accepted from the phone; argv never crosses this boundary. */
fun NativeTransport.runLinuxCommand(name: String): Boolean {
    if (serverFingerprint == null || !isSafeCommandName(name)) return false
    send(JSONObject().put("type", "custom_command_request").put("protocol", 1)
        .put("request_id", UUID.randomUUID().toString().replace("-", ""))
        .put("name", name))
    return true
}

fun NativeTransport.requestLinuxCommands(): Boolean {
    if (serverFingerprint == null) return false
    send(JSONObject().put("type", "custom_command_list_request").put("protocol", 1)
        .put("request_id", UUID.randomUUID().toString().replace("-", "")))
    return true
}
internal fun NativeTransport.receiveFile(input: BufferedInputStream, transferId: String, name: String, size: Long) {
    receiveWithinQuota(transferId, size, ReceivedDownloadQuota.Destination.DOWNLOADS) {
        receiveRegularFile(input, transferId, name, size)
    }
}

private inline fun NativeTransport.receiveWithinQuota(
    transferId: String, size: Long, destination: ReceivedDownloadQuota.Destination, receive: () -> Unit,
) {
    val reservation = runCatching { receivedDownloadQuota.reserve(size, destination) }.getOrNull()
    if (reservation == null) {
        // The announced raw bytes cannot be skipped as if they were frames.
        sendTransferFailureAndClose(transferId, TRANSFER_STORAGE)
        return
    }
    reservation.use { receive() }
}

private fun NativeTransport.receiveRegularFile(input: BufferedInputStream, transferId: String, name: String, size: Long) {
    if (Build.VERSION.SDK_INT >= 29) {
        receivePublicDownload(input, transferId, name, size)
        return
    }
    val root = File(context.getExternalFilesDir(android.os.Environment.DIRECTORY_DOWNLOADS), "Handover")
    if (!root.exists() && !root.mkdirs()) {
        sendTransferFailureAndClose(transferId, TRANSFER_STORAGE); return
    }
    val destination = uniqueDestination(root, name)
    val temporary = File(root, ".${name}.${java.util.UUID.randomUUID()}.part")
    val deadline = inboundTransferDeadline()
    val timeoutTracker = InboundTimeoutTracker(this, deadline)
    try {
        FileOutputStream(temporary).use { outputStream ->
            val buffered = BufferedOutputStream(outputStream, FILE_OUTPUT_BUFFER_BYTES)
            copyTransferBytes(input, buffered, size, "interrupted file transfer") {
                timeoutTracker.checkAndConfigure()
            }
            buffered.flush()
            outputStream.fd.sync()
        }
        try {
            Files.move(temporary.toPath(), destination.toPath(), StandardCopyOption.ATOMIC_MOVE)
        } catch (_: java.nio.file.AtomicMoveNotSupportedException) {
            Files.move(temporary.toPath(), destination.toPath())
        }
        runCatching { notifyReceived("file", name, null, null) }
        broadcast(ACTION_SHARE_RECEIVED, JSONObject().put("kind", "file").put("name", name)
            .put("path", destination.absolutePath).put("source", serverId ?: serverFingerprint))
        TransferHistory.add(context, "file", name, null)
        sendTransferResult(transferId, "completed", null)
    } catch (error: Exception) {
        temporary.delete()
        Log.w(TAG, "native file receive failed: ${error.javaClass.simpleName}")
        sendTransferFailureAndClose(transferId, inboundFailureReason(error, deadline))
    } finally {
        restoreInboundReadTimeout()
    }
}

internal fun copyTransferBytes(
    input: InputStream,
    output: OutputStream,
    size: Long,
    interruptedMessage: String,
    beforeRead: () -> Unit,
) {
    val buffer = ByteArray(STREAM_BUFFER_BYTES)
    var remaining = size
    while (remaining > 0) {
        beforeRead()
        val count = input.read(buffer, 0, minOf(buffer.size.toLong(), remaining).toInt())
        if (count < 0) throw EOFException(interruptedMessage)
        if (count == 0) continue
        output.write(buffer, 0, count)
        remaining -= count
    }
}

internal class InboundTransferTimeout : java.io.IOException("inbound transfer deadline exceeded")

internal const val FILE_OUTPUT_BUFFER_BYTES = 64 * 1024

internal class InboundTimeoutTracker(
    private val transport: NativeTransport,
    private val deadlineNanos: Long,
) {
    private var lastConfiguredMs = SOCKET_READ_TIMEOUT_MS.toInt()
    private var lastUpdateNanos = 0L

    fun checkAndConfigure() {
        val now = System.nanoTime()
        if (transferDeadlineExpired(deadlineNanos, now)) throw InboundTransferTimeout()
        val remainingMs = remainingTransferTimeoutMillis(deadlineNanos, now).toInt()
        if (remainingMs < SOCKET_READ_TIMEOUT_MS.toInt() && remainingMs < lastConfiguredMs) {
            if (lastUpdateNanos == 0L || now - lastUpdateNanos >= 1_000_000_000L || remainingMs <= 1_000) {
                transport.socket?.soTimeout = remainingMs
                lastConfiguredMs = remainingMs
                lastUpdateNanos = now
            }
        }
    }
}

internal fun NativeTransport.inboundTransferDeadline(): Long =
    System.nanoTime() + INBOUND_TRANSFER_TIMEOUT_MS * 1_000_000L

internal fun NativeTransport.checkInboundTransferDeadline(deadlineNanos: Long) {
    if (transferDeadlineExpired(deadlineNanos)) throw InboundTransferTimeout()
}

internal fun NativeTransport.configureInboundReadTimeout(deadlineNanos: Long) {
    socket?.soTimeout = remainingTransferTimeoutMillis(deadlineNanos).toInt()
}

internal fun NativeTransport.restoreInboundReadTimeout() {
    runCatching { socket?.soTimeout = SOCKET_READ_TIMEOUT_MS.toInt() }
}

internal fun NativeTransport.inboundFailureReason(error: Exception, deadlineNanos: Long): String = when {
    error is InboundTransferTimeout -> TRANSFER_TIMED_OUT
    error is SocketTimeoutException && transferDeadlineExpired(deadlineNanos) -> TRANSFER_TIMED_OUT
    error is EOFException -> TRANSFER_INTERRUPTED
    else -> TRANSFER_STORAGE
}

internal fun NativeTransport.receiveClipboardFile(
    input: BufferedInputStream,
    transferId: String,
    name: String,
    size: Long,
    mime: String,
) {
    receiveWithinQuota(transferId, size, ReceivedDownloadQuota.Destination.CLIPBOARD) {
        receiveClipboardFileWithinQuota(input, transferId, name, size, mime)
    }
}

private fun NativeTransport.receiveClipboardFileWithinQuota(
    input: BufferedInputStream, transferId: String, name: String, size: Long, mime: String,
) {
    if (Build.VERSION.SDK_INT < 29) {
        sendTransferFailureAndClose(transferId, TRANSFER_STORAGE)
        return
    }
    val values = android.content.ContentValues().apply {
        put(MediaStore.Downloads.DISPLAY_NAME, name)
        put(MediaStore.Downloads.MIME_TYPE, mime)
        put(MediaStore.Downloads.RELATIVE_PATH, "Download/Handover clipboard")
        put(MediaStore.Downloads.IS_PENDING, 1)
    }
    val uri = context.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
    if (uri == null) {
        sendTransferFailureAndClose(transferId, TRANSFER_STORAGE)
        return
    }
    val deadline = inboundTransferDeadline()
    val timeoutTracker = InboundTimeoutTracker(this, deadline)
    try {
        context.contentResolver.openOutputStream(uri)?.use { rawOutput ->
            val output = BufferedOutputStream(rawOutput, FILE_OUTPUT_BUFFER_BYTES)
            copyTransferBytes(input, output, size, "interrupted clipboard transfer") {
                timeoutTracker.checkAndConfigure()
            }
            output.flush()
        } ?: throw java.io.IOException("clipboard output unavailable")
        context.contentResolver.update(uri, ContentValues().apply {
            put(MediaStore.Downloads.IS_PENDING, 0)
        }, null, null)
        context.getSystemService(android.content.ClipboardManager::class.java).setPrimaryClip(
            android.content.ClipData.newUri(context.contentResolver, name, uri),
        )
        sendTransferResult(transferId, "completed", null)
    } catch (error: Exception) {
        context.contentResolver.delete(uri, null, null)
        sendTransferFailureAndClose(
            transferId,
            inboundFailureReason(error, deadline),
        )
    } finally {
        restoreInboundReadTimeout()
    }
}

@SuppressLint("NewApi")
private fun NativeTransport.receivePublicDownload(
    input: BufferedInputStream, transferId: String, name: String, size: Long,
) {
    val values = ContentValues().apply {
        put(MediaStore.Downloads.DISPLAY_NAME, name)
        put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/Handover")
        put(MediaStore.Downloads.IS_PENDING, 1)
    }
    val resolver = context.contentResolver
    val destination = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
    if (destination == null) {
        sendTransferFailureAndClose(transferId, TRANSFER_STORAGE)
        return
    }
    val deadline = inboundTransferDeadline()
    val timeoutTracker = InboundTimeoutTracker(this, deadline)
    try {
        resolver.openOutputStream(destination, "w")!!.use { rawOutput ->
            val output = BufferedOutputStream(rawOutput, FILE_OUTPUT_BUFFER_BYTES)
            copyTransferBytes(input, output, size, "interrupted file transfer") {
                timeoutTracker.checkAndConfigure()
            }
            output.flush()
        }
        resolver.update(destination, ContentValues().apply {
            put(MediaStore.Downloads.IS_PENDING, 0)
        }, null, null)
        notifyReceived("file", name, null, destination)
        broadcast(ACTION_SHARE_RECEIVED, JSONObject().put("kind", "file").put("name", name)
            .put("path", destination.toString()).put("source", serverId ?: serverFingerprint))
        TransferHistory.add(context, "file", name, destination)
        sendTransferResult(transferId, "completed", null)
    } catch (error: Exception) {
        resolver.delete(destination, null, null)
        Log.w(TAG, "native public download failed: ${error.javaClass.simpleName}")
        sendTransferFailureAndClose(
            transferId, inboundFailureReason(error, deadline),
        )
    } finally {
        restoreInboundReadTimeout()
    }
}

internal fun receivedFileChooser(file: Uri, mime: String): Intent {
    require(file.scheme == "content")
    val share = Intent(Intent.ACTION_SEND).apply {
        type = mime
        putExtra(Intent.EXTRA_STREAM, file)
        clipData = android.content.ClipData.newRawUri("Received file", file)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    return Intent.createChooser(share, "Share received file").apply {
        if (Build.VERSION.SDK_INT >= 29) identifier = UUID.randomUUID().toString()
    }
}

internal fun NativeTransport.notifyReceived(kind: String, value: String, url: String?, file: Uri? = null) {
    val manager = context.getSystemService(NotificationManager::class.java)
    manager.createNotificationChannel(NotificationChannel(SHARE_CHANNEL, "Received shares", NotificationManager.IMPORTANCE_DEFAULT))
    val source = (serverId ?: serverFingerprint ?: "unknown desktop").take(12)
    val builder = android.app.Notification.Builder(context, SHARE_CHANNEL)
        .setSmallIcon(android.R.drawable.stat_sys_download_done)
        .setAutoCancel(true)
    if (kind == "url") {
        builder.setContentTitle("URL received from $source")
            .setContentText("Tap to open the received URL")
        val parsed = url?.let { Uri.parse(it) }
        if (parsed != null && parsed.scheme?.lowercase() in setOf("http", "https")) {
            val intent = Intent(Intent.ACTION_VIEW, parsed)
            builder.setContentIntent(PendingIntent.getActivity(context, 0, intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE))
        }
    } else {
        val mime = file?.let {
            context.contentResolver.getType(it)
                ?: java.net.URLConnection.guessContentTypeFromName(value)
                ?: "application/octet-stream"
        } ?: "application/octet-stream"
        val isApk = file != null && (
            value.endsWith(".apk", ignoreCase = true) ||
                mime.equals("application/vnd.android.package-archive", ignoreCase = true)
            )
        if (file != null && isApk) {
            val notificationId = (System.currentTimeMillis() and 0x7fffffff).toInt()
            val appContext = context.applicationContext
            AppUpdater.inspectAsync(appContext, file) { update ->
                val apkBuilder = android.app.Notification.Builder(appContext, SHARE_CHANNEL)
                    .setSmallIcon(android.R.drawable.stat_sys_download_done)
                    .setAutoCancel(true)
                    .setContentTitle(if (update != null) "${appContext.getString(R.string.app_name)} update ready" else "File received from $source")
                    .setContentText(if (update != null) "Version ${update.versionName.ifEmpty { update.versionCode.toString() }} · tap to install" else value)
                if (update != null) {
                    apkBuilder.setContentIntent(PendingIntent.getActivity(
                        appContext, file.hashCode(), AppUpdater.installIntent(appContext, update),
                        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                    ))
                }
                appContext.getSystemService(NotificationManager::class.java)
                    .notify(notificationId, apkBuilder.build())
            }
            return
        }
        builder.setContentTitle("File received from $source")
            .setContentText(value)
        if (file != null) {
            val intent = Intent(Intent.ACTION_VIEW).setDataAndType(file, mime)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            if (file.scheme == "content") {
                val chooser = PendingIntent.getActivity(context, file.hashCode(), receivedFileChooser(file, mime),
                    PendingIntent.FLAG_IMMUTABLE)
                val action = android.app.Notification.Action.Builder(null, "Share", chooser)
                if (Build.VERSION.SDK_INT >= 31) action.setAuthenticationRequired(true)
                builder.addAction(action.build())
            }
            builder.setContentIntent(PendingIntent.getActivity(
                context, file.hashCode(), intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            ))
        }
    }
    manager.notify((System.currentTimeMillis() and 0x7fffffff).toInt(), builder.build())
}

internal fun NativeTransport.sendTransferResult(transferId: String, status: String, reason: String?) {
    if (!isTransferId(transferId)) return
    val result = JSONObject().put("type", "share_result").put("protocol", 1)
        .put("transfer_id", transferId).put("status", status)
    reason?.let { result.put("reason", it) }
    val session = pairedOutput() ?: return
    if (!sendTo(session, result)) runCatching(session.socket::close)
}

internal fun NativeTransport.sendTransferFailureAndClose(transferId: String, reason: String) {
    val session = pairedOutput() ?: return
    if (isTransferId(transferId)) {
        val result = JSONObject().put("type", "share_result").put("protocol", 1)
            .put("transfer_id", transferId).put("status", "failed").put("reason", reason)
        runCatching {
            writerExecutor.submit { withPairedOutput(session) { write(it, result) } }.get(2, TimeUnit.SECONDS)
        }
    }
    runCatching(session.socket::close)
}

internal fun NativeTransport.registerTransfer(
    session: NativeTransport.OutputSession, kind: String, name: String, uri: Uri?, requestedId: String? = null,
): String? = synchronized(pendingTransfers) {
    if (!ownsOutput(session) || pendingTransfers.size >= MAX_PENDING_TRANSFERS) return null
    val id = requestedId ?: UUID.randomUUID().toString().replace("-", "")
    if (!isTransferId(id) || pendingTransfers.containsKey(id)) return null
    val transfer = NativeTransport.PendingTransfer(kind, name, uri)
    try {
        transfer.timeout = transferExpiry.schedule({
            // A capture retry can reuse its ID. Only the original registration may time out.
            if (pendingTransfers.remove(id, transfer)) {
                closeSocketQuietly(session.socket)
                finishTransfer(id, transfer, "failed", TRANSFER_TIMED_OUT)
            }
        }, TRANSFER_TIMEOUT_MS, TimeUnit.MILLISECONDS)
    } catch (_: java.util.concurrent.RejectedExecutionException) {
        return null
    }
    pendingTransfers[id] = transfer
    id
}

internal fun NativeTransport.announceAccepted(id: String) {
    val transfer = pendingTransfers[id] ?: return
    publishTransferResult(transfer.result(id, "accepted"))
}

internal fun NativeTransport.completeTransfer(id: String, status: String, reason: String?) {
    val transfer = pendingTransfers.remove(id) ?: return
    transfer.timeout.cancel(false)
    finishTransfer(id, transfer, status, reason)
}

private fun NativeTransport.finishTransfer(
    id: String, transfer: NativeTransport.PendingTransfer, status: String, reason: String?,
) {
    PhoneCapture.result(context, id, status)
    val result = transfer.result(id, status)
    reason?.let { result.put("reason", it) }
    publishTransferResult(result)
}

internal fun NativeTransport.publishTransferResult(result: JSONObject) {
    TransferHistory.recordResult(
        context,
        result.optString("transfer_id"),
        result.optString("status"),
        result.optString("kind").takeIf(String::isNotEmpty),
        result.optString("name").takeIf(String::isNotEmpty),
        result.optString("uri").takeIf(String::isNotEmpty)?.let(Uri::parse),
        result.optString("reason"),
    )
    broadcast(ACTION_TRANSFER_RESULT, result)
}

internal fun NativeTransport.failPendingTransfers(reason: String) {
    synchronized(pendingTransfers) { pendingTransfers.keys.toList() }.forEach { completeTransfer(it, "failed", reason) }
}
