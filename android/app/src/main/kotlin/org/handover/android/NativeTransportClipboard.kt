package org.handover.android

import android.content.Intent
import android.net.Uri
import android.os.Build
import org.json.JSONObject
import java.security.MessageDigest
import java.util.UUID
import org.handover.android.NativeTransport.Companion.CLIPBOARD_SYNC_KEY
import org.handover.android.NativeTransport.Companion.OVERLAY_ASSIST_KEY
import org.handover.android.NativeTransport.Companion.STREAM_BUFFER_BYTES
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
        val clip = manager.primaryClip
        if (clip == null) {
            return@OnPrimaryClipChangedListener
        }
        if (isSensitiveClip(clip)) return@OnPrimaryClipChangedListener
        val item = clip.getItemAt(0) ?: return@OnPrimaryClipChangedListener
        val text = item.coerceToText(context)?.toString() ?: ""
        if (text.toByteArray(Charsets.UTF_8).size > 32 * 1024) return@OnPrimaryClipChangedListener
        val hash = clipboardHash(text)
        if (remoteClipboardHash == hash) {
            remoteClipboardHash = null
            return@OnPrimaryClipChangedListener
        }
        sendClipboardPayload(manager.primaryClip)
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

internal fun NativeTransport.clipboardHash(text: String): String = MessageDigest.getInstance("SHA-256")
    .digest(text.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }

fun NativeTransport.sendClipboardToLinux(): Boolean {
    if (serverFingerprint == null) return false
    val manager = context.getSystemService(android.content.ClipboardManager::class.java)
    return sendClipboardPayload(manager.primaryClip)
}

fun NativeTransport.sendAutomaticClipboardToLinux(): Boolean {
    if (serverFingerprint == null) return false
    val manager = context.getSystemService(android.content.ClipboardManager::class.java)
    val clip = manager.primaryClip ?: return false
    if (isSensitiveClip(clip)) return false
    return sendClipboardPayload(clip)
}

internal fun NativeTransport.isSensitiveClip(clip: android.content.ClipData): Boolean =
    clip.description.extras?.getBoolean("android.content.extra.IS_SENSITIVE", false) == true

internal fun NativeTransport.sendClipboardPayload(clip: android.content.ClipData?): Boolean {
    val item = clip?.getItemAt(0) ?: return false
    val text = item.coerceToText(context)?.toString() ?: ""
    if (text.toByteArray(Charsets.UTF_8).size > 32 * 1024) return false
    val html = item.htmlText
    val uri = item.uri?.toString()
    val mime = clip.description?.getMimeType(0)
    if (uri != null && mime != null && !mime.startsWith("text/"))
        return sendClipboardFile(item.uri!!, mime)
    val richSize = text.toByteArray(Charsets.UTF_8).size +
        (html?.toByteArray(Charsets.UTF_8)?.size ?: 0) +
        (uri?.toByteArray(Charsets.UTF_8)?.size ?: 0)
    if (richSize > 48 * 1024 || (html?.toByteArray(Charsets.UTF_8)?.size ?: 0) > 32 * 1024 ||
        (uri?.toByteArray(Charsets.UTF_8)?.size ?: 0) > 32 * 1024) return false
    return send(JSONObject().put("type", "clipboard_post").put("protocol", 1).put("text", text).apply {
        if (!html.isNullOrEmpty()) put("html", html)
        if (!uri.isNullOrEmpty()) put("uri", uri)
    })
}

internal fun NativeTransport.sendClipboardFile(uri: Uri, mime: String): Boolean {
    val session = pairedOutput() ?: return false
    val metadata = runCatching { fileMetadata(context.contentResolver, uri, null) }.getOrNull() ?: return false
    if (metadata.second > 10 * 1024 * 1024) return false
    return enqueue {
        try {
            if (!ownsOutput(session)) return@enqueue
            val transferId = UUID.randomUUID().toString().replace("-", "")
            streamOutboundFile(session, uri, metadata.second, JSONObject().put("type", "clipboard_file").put("protocol", 1)
                .put("transfer_id", transferId).put("name", metadata.first).put("size", metadata.second).put("mime", mime))
        } catch (_: Exception) {
            runCatching(session.socket::close)
        }
    }
}
