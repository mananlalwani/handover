package org.handover.android

import android.content.ClipData
import android.content.ClipDescription
import android.content.Intent
import android.net.Uri
import android.os.Build
import org.json.JSONObject
import java.security.MessageDigest
import java.util.UUID
import org.handover.android.NativeTransport.Companion.CLIPBOARD_SYNC_KEY
import org.handover.android.NativeTransport.Companion.OVERLAY_ASSIST_KEY
import org.handover.android.NativeTransport.Companion.MAX_CLIPBOARD_FILE_BYTES
import org.handover.android.NativeTransport.Companion.fileMetadata

fun NativeTransport.setClipboardSync(enabled: Boolean) {
    preferences.edit().putBoolean(CLIPBOARD_SYNC_KEY, enabled).apply()
    configureClipboardSync(enabled)
}

fun NativeTransport.clipboardSyncEnabled(): Boolean = preferences.getBoolean(CLIPBOARD_SYNC_KEY, false)

fun NativeTransport.setOverlayAssist(enabled: Boolean) {
    preferences.edit().putBoolean(OVERLAY_ASSIST_KEY, enabled).apply()
    configureClipboardLogMonitor()
}

fun NativeTransport.overlayAssistEnabled(): Boolean = preferences.getBoolean(OVERLAY_ASSIST_KEY, false)

fun NativeTransport.overlayPermissionGranted(): Boolean =
    android.provider.Settings.canDrawOverlays(context)

internal fun NativeTransport.shouldAssistBackgroundRead(clipWasNull: Boolean): Boolean =
    NativeTransport.shouldAssistBackgroundRead(
        clipboardSyncEnabled(),
        overlayAssistEnabled(),
        overlayPermissionGranted(),
        clipWasNull,
    )

internal fun NativeTransport.configureClipboardSync(enabled: Boolean) {
    configureClipboardLogMonitor()
    val manager = context.getSystemService(android.content.ClipboardManager::class.java)
    clipboardListener?.let(manager::removePrimaryClipChangedListener)
    clipboardListener = null
    if (!enabled) return
    val listener = android.content.ClipboardManager.OnPrimaryClipChangedListener {
        if (serverFingerprint == null) return@OnPrimaryClipChangedListener
        sendAutomaticClipboardToLinux()
    }
    clipboardListener = listener
    manager.addPrimaryClipChangedListener(listener)
}

internal fun NativeTransport.configureClipboardLogMonitor() {
    val generation = synchronized(clipboardLogLock) {
        clipboardLogGeneration++
        clipboardLogProcess?.destroy()
        clipboardLogProcess = null
        clipboardLogGeneration
    }
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
    if (!shouldAssistBackgroundRead(true)) return
    if (context.checkSelfPermission(android.Manifest.permission.READ_LOGS) !=
        android.content.pm.PackageManager.PERMISSION_GRANTED) return

    Thread({
        var process: Process? = null
        try {
            val filter = if (Build.VERSION.SDK_INT > 35) {
                "E ClipboardService"
            } else {
                "ClipboardService:E"
            }
            process = ProcessBuilder("logcat", "-T", "1", filter, "*:S").start()
            runCatching { process.errorStream.close() }
            val active = synchronized(clipboardLogLock) {
                if (running && clipboardLogGeneration == generation) {
                    clipboardLogProcess = process
                    true
                } else {
                    false
                }
            }
            if (!active) {
                process.destroy()
                return@Thread
            }
            process.inputStream.bufferedReader().useLines { lines ->
                lines.filter { it.contains(context.packageName) }.forEach {
                    context.startActivity(Intent(context, ClipboardReadActivity::class.java).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or
                            Intent.FLAG_ACTIVITY_CLEAR_TASK or
                            Intent.FLAG_ACTIVITY_NO_ANIMATION)
                    })
                }
            }
        } catch (_: Exception) {
            // The assist remains unavailable if log access is revoked or
            // Android rejects the background activity launch.
        } finally {
            synchronized(clipboardLogLock) {
                if (clipboardLogProcess === process) clipboardLogProcess = null
            }
            runCatching { process?.destroy() }
        }
    }, "handover-clipboard-monitor").apply { isDaemon = true }.start()
}

internal fun clipboardHash(text: String, html: String?, uri: String?): String {
    return receiptHash(text, html, uri)
}

internal fun receiptHash(vararg fields: String?): String {
    val key = fields.joinToString("") { "${it.orEmpty().length}:${it.orEmpty()}" }
    return MessageDigest.getInstance("SHA-256").digest(key.toByteArray(Charsets.UTF_8))
        .joinToString("") { "%02x".format(it) }
}

internal fun richClip(text: String, html: String?, uri: String?): ClipData {
    val types = mutableListOf(ClipDescription.MIMETYPE_TEXT_PLAIN)
    if (html != null) types.add(ClipDescription.MIMETYPE_TEXT_HTML)
    if (uri != null) types.add(ClipDescription.MIMETYPE_TEXT_URILIST)
    return ClipData("Handover", types.toTypedArray(), ClipData.Item(text, html, null, uri?.let(Uri::parse)))
}

private fun NativeTransport.readClip(): ClipData? = runCatching {
    context.getSystemService(android.content.ClipboardManager::class.java).primaryClip
}.getOrNull()

fun NativeTransport.sendClipboardToLinux(): Boolean =
    serverFingerprint != null && sendClipboardPayload(readClip(), automatic = false)

fun NativeTransport.sendAutomaticClipboardToLinux(): Boolean =
    serverFingerprint != null && sendClipboardPayload(readClip(), automatic = true)

internal fun NativeTransport.isSensitiveClip(clip: ClipData): Boolean =
    clip.description.extras?.getBoolean("android.content.extra.IS_SENSITIVE", false) == true

internal fun NativeTransport.sendClipboardPayload(clip: ClipData?, automatic: Boolean): Boolean {
    if (clip == null || clip.itemCount == 0 || (automatic && isSensitiveClip(clip))) return false
    val item = clip.getItemAt(0)
    val source = item.uri
    // Never coerce a provider URI to text. That could open an unrelated stream
    // or leak a local content address after the read grant expired.
    if (source?.scheme == "content") {
        if (automatic) return false
        val mime = runCatching { context.contentResolver.getType(source) }.getOrNull()
            ?: return false
        if (mime.isBlank() || mime.length > 128 || mime.any { it.isISOControl() }) return false
        return sendClipboardFile(source, mime)
    }
    val uri = source?.toString()?.takeIf(NativeTransport::isValidShareUrl)
    if (source != null && uri == null) return false
    val text = item.text?.toString() ?: uri ?: return false
    val html = item.htmlText?.takeIf(String::isNotEmpty)
    if (!NativeTransport.isValidInboundClipboard(text, html, uri)) return false
    if (automatic) {
        if (remoteClipboardHash == clipboardHash(text, html, uri)) return false
        remoteClipboardHash = null
    }
    return send(JSONObject().put("type", "clipboard_post").put("protocol", 1).put("text", text).apply {
        html?.let { put("html", it) }
        uri?.let { put("uri", it) }
    })
}

internal fun NativeTransport.sendClipboardFile(uri: Uri, mime: String): Boolean {
    val session = pairedOutput() ?: return false
    val metadata = runCatching { fileMetadata(context.contentResolver, uri, null) }.getOrNull() ?: return false
    // A stale FileProvider entry can still report a name and zero size.
    if (metadata.second > MAX_CLIPBOARD_FILE_BYTES || (mime.startsWith("image/") && metadata.second == 0L)) return false
    return enqueue {
        var streamStarted = false
        try {
            if (!ownsOutput(session)) return@enqueue
            val transferId = UUID.randomUUID().toString().replace("-", "")
            streamOutboundFile(session, uri, metadata.second, JSONObject().put("type", "clipboard_file").put("protocol", 1)
                .put("transfer_id", transferId).put("name", metadata.first).put("size", metadata.second).put("mime", mime)) {
                streamStarted = true
            }
        } catch (_: Exception) {
            if (streamStarted) runCatching(session.socket::close)
        }
    }
}
