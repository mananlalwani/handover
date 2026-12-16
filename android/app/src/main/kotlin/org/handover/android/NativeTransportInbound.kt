package org.handover.android

import android.content.ComponentName
import android.media.RingtoneManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.net.Uri
import org.handover.android.NativeTransport.Companion.ACTION_PAIRED
import org.handover.android.NativeTransport.Companion.ACTION_PAIR_REQUEST
import org.handover.android.NativeTransport.Companion.ACTION_REMOTE_RESULT
import org.handover.android.NativeTransport.Companion.ACTION_REVOKED
import org.handover.android.NativeTransport.Companion.ACTION_SHARE_RECEIVED
import org.handover.android.NativeTransport.Companion.ACTION_TRANSFER_RESULT
import org.handover.android.NativeTransport.Companion.MAX_CLIPBOARD_FILE_BYTES
import org.handover.android.NativeTransport.Companion.MAX_FILE_BYTES
import org.handover.android.NativeTransport.Companion.PENDING_CODE_KEY
import org.handover.android.NativeTransport.Companion.PIN_KEY
import org.handover.android.NativeTransport.Companion.TRANSFER_INVALID_RESOURCE
import org.handover.android.NativeTransport.Companion.TRANSFER_REASONS
import org.handover.android.NativeTransport.Companion.TRANSFER_SIZE_LIMIT
import org.handover.android.NativeTransport.Companion.TRANSFER_STORAGE
import org.handover.android.NativeTransport.Companion.isPairingNonce
import org.handover.android.NativeTransport.Companion.isSafeBrowsePath
import org.handover.android.NativeTransport.Companion.isSha256Hex
import org.handover.android.NativeTransport.Companion.isTransferId
import org.handover.android.NativeTransport.Companion.isValidShareUrl
import org.handover.android.NativeTransport.Companion.pairingCode
import org.handover.android.NativeTransport.Companion.pairingCommitment
import org.handover.android.NativeTransport.Companion.safeFileName
import org.json.JSONObject
import java.io.BufferedInputStream

internal fun NativeTransport.handleInbound(message: JSONObject, input: BufferedInputStream) {
    if (message.optInt("protocol", -1) != 1) {
        runCatching { socket?.close() }
        return
    }
    val type = message.optString("type")
    if (handlePairingInbound(type, message)) return
    if (handleAudioInbound(type, message)) return
    if (handleFileAndRemoteInbound(type, message)) return
    if (handleDeviceControlInbound(type, message)) return
    handleShareInbound(type, message, input)
}

private fun NativeTransport.handlePairingInbound(type: String, message: JSONObject): Boolean {
    when (type) {
        "ping" -> sendPairing(JSONObject().put("type", "pong").put("protocol", 1))
        "pong" -> Unit
        "hello" -> {
            val presentedFingerprint = peerFingerprint()
            val advertisedId = message.optString("id")
            if (presentedFingerprint == null || advertisedId != presentedFingerprint) {
                runCatching { socket?.close() }
                return true
            }
            remoteDesktopHostSupported = message.optBoolean("screen_capture", false)
            castAudioSupported = message.optBoolean("cast_audio", false)
            webcamHdSupported = message.optBoolean("webcam_hd", false)
            webcamSupported = message.optBoolean("webcam", false)
            microphoneSupported = message.optBoolean("microphone", false)
            photoImports.supported = message.optBoolean("photo_import", false)
            pagesSupported = message.optBoolean("pages", false)
            volumeControlServer = message.optBoolean("volume_control", false)
            serverId = advertisedId.takeIf { it.isNotEmpty() }
            if (serverFingerprint != null) {
                approvalGranted = true
                return true
            }
            // Unknown server: require a well-formed nonce commitment, then
            // reveal our own opening. The displayed code is derived after
            // both openings arrive, so it binds this ceremony rather than
            // only the long-lived certificates.
            val commit = message.optString("pair_commit")
            if (commit.isEmpty() || !isSha256Hex(commit)) {
                runCatching { socket?.close() }
                return true
            }
            serverCommit = commit
            approvalGranted = false
            val nonce = ownNonce ?: return true
            sendPairing(JSONObject().put("type", "pair_open").put("protocol", 1).put("nonce", nonce))
        }
        "pair_open" -> {
            if (serverFingerprint != null) return true
            if (pendingCode != null) {
                runCatching { socket?.close() }
                return true
            }
            val commit = serverCommit
            val peer = serverId
            val nonce = ownNonce
            val serverNonce = message.optString("nonce")
            if (commit == null || peer == null || nonce == null
                || !isPairingNonce(serverNonce) || pairingCommitment(serverNonce) != commit
            ) {
                runCatching { socket?.close() }
                return true
            }
            val code = pairingCode(identity.deviceId, nonce, peer, serverNonce)
            pendingCode = code
            preferences.edit().putString(PENDING_CODE_KEY, code).apply()
            broadcast(ACTION_PAIR_REQUEST, JSONObject().put("code", code).put("server_id", peer))
        }
        "paired" -> {
            if (!approvalGranted && serverFingerprint == null) return true
            val fingerprint = peerFingerprint() ?: return true
            preferences.edit().putString(PIN_KEY, fingerprint).apply()
            serverFingerprint = fingerprint
            photoImports.refresh()
            holdConnectionWakeLock()
            nearby.stop()
            rememberConnectedEndpoint()
            preferences.edit().remove(PENDING_CODE_KEY).apply()
            broadcast(ACTION_PAIRED, JSONObject().put("server_id", serverId))
            send(JSONObject().put("type", "audio_ready").put("protocol", 1).put("realtime", true).put("managed", true).put("silence_standby", true)
                .put("pause_request", preferences.getString("audio_pause_request", null)))
            sendBattery()
            if (volumeControlServer) sendPhoneVolumeState()
            publishConnectivity()
            // Proactively share the current notification list; the server
            // also requests it, so a lost frame is recovered on request.
            HandoverNotificationService.requestSync(context)
            callObserver.refresh()
            // Same recovery for media sessions.
            MediaObserver.activePushSync()
            // The daemon drops keep-awake requests on disconnect, so a
            // still-enabled request is re-asserted on every session.
            if (desktopAwakeRequested()) requestDesktopAwake(true)
        }
        "revoke" -> {
            stopLaptopAudio()
            clearPairing()
            audioControlsServer = false
            confirmedAudioStatus = null
            confirmedAudioControls = null
            releaseWakeLock()
        }
        else -> return false
    }
    return true
}

private fun NativeTransport.handleAudioInbound(type: String, message: JSONObject): Boolean {
    when (type) {
        "audio_stream_result" -> {
            if (serverFingerprint == null) return true
            val request = message.optString("request_id")
            val accepted = message.optBoolean("accepted", false)
            if (request == preferences.getString("audio_pause_request", null) && accepted) {
                preferences.edit().remove("audio_pause_request").apply()
            }
            if (request == lastAudioRequestId) {
                audioRequestNotice = if (accepted) "Laptop accepted the request; stream state is shown separately."
                    else "Laptop rejected the request. Check the connection and audio support."
                HandoverForegroundService.audioStatusChanged(stateChanged = false)
            }
        }
        "audio_standby" -> {
            if (serverFingerprint == null) return true
            val id = message.optString("stream_id")
            if (NativeTransport.isTransferId(id)) realtimeAudio.setStandby(id, message.optBoolean("standby", false))
        }
        "audio_status" -> {
            if (serverFingerprint == null) return true
            val status = message.optJSONObject("status") ?: return true
            if (status.optLong("revision", -1) < 0) return true
            val previous = confirmedAudioStatus
            if (status.optLong("revision") < (previous?.optLong("revision", -1) ?: -1)) return true
            audioControlsServer = message.optBoolean("controls", false)
            confirmedAudioStatus = JSONObject(status.toString())
            if (!status.optBoolean("enabled", false)) {
                stopLaptopAudio()
            }
            HandoverForegroundService.audioStatusChanged(previous?.optString("state") != status.optString("state"))
            if (audioControlsServer && !audioControlsSessionRequested) {
                audioControlsSessionRequested = true
                requestLaptopAudioControls()
            }
        }
        "audio_controls_result" -> {
            if (serverFingerprint == null) return true
            val snapshot = message.optJSONObject("snapshot")
            val cachedSnapshot = snapshot?.takeIf { cacheAudioControls(it) }
            broadcast(NativeTransport.ACTION_AUDIO_CONTROLS, JSONObject()
                .put("request_id", message.optString("request_id"))
                .apply { cachedSnapshot?.let { put("snapshot", it) } }
                .put("failure", message.optString("failure").takeIf { it.isNotBlank() }))
        }
        "audio_controls_updated" -> {
            if (serverFingerprint == null) return true
            val snapshot = message.optJSONObject("snapshot") ?: return true
            if (cacheAudioControls(snapshot)) {
                broadcast(NativeTransport.ACTION_AUDIO_CONTROLS, JSONObject().put("snapshot", snapshot))
            }
        }
        "audio_rtc_offer" -> {
            val id = message.optString("stream_id")
            if (serverFingerprint != null && serverId != null && isTransferId(id) && preferences.getString("audio_pause_request", null) == null) {
                extendConnectionWakeLock(30_000L)
                stopLaptopAudio()
                realtimeAudio.acceptOffer(id, message.optString("sdp"), message.optString("profile", "balanced"))
            }
        }
        "audio_stop" -> stopLaptopAudio(message.optString("stream_id"))
        else -> return false
    }
    return true
}

private fun NativeTransport.handleFileAndRemoteInbound(type: String, message: JSONObject): Boolean {
    when (type) {
        "remote_desktop_request" -> remoteDesktop.request(message)
        "remote_desktop_signal" -> remoteDesktop.signal(message)
        "filesystem_list" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            val path = message.optString("path", ".")
            if (!isTransferId(requestId)) return true
            if (!isSafeBrowsePath(path)) {
                JSONObject().put("type", "filesystem_failure").put("protocol", 1)
                    .put("request_id", requestId).put("path", path).put("reason", "unavailable")
                    .also(::send)
                return true
            }
            if (message.optBoolean("paged", false)) fileTransfers.handle(message)
        }
        "file_open_v2", "file_read_v2", "file_close_v2" -> {
            if (serverFingerprint != null) fileTransfers.handle(message)
        }
        "filesystem_entries", "filesystem_failure", "custom_command_list", "custom_command_result" -> {
            broadcast(ACTION_REMOTE_RESULT, message)
        }
        else -> return false
    }
    return true
}

private fun NativeTransport.handleDeviceControlInbound(type: String, message: JSONObject): Boolean {
    when (type) {
        "dev_update_result" -> {
            if (BuildConfig.BUILD_TYPE != "dev" || serverFingerprint == null || message.optString("request_id") != devUpdateRequestId) return true
            devUpdateRequestId = null
            val commit = message.optString("commit").take(64).filter { it.isLetterOrDigit() || it == '-' }
            val built = message.optString("built_at").take(32).filter { it.isDigit() || it in "TZ:-" }
            devUpdateNotice = when (message.optString("status")) {
                "busy" -> "Please wait a few seconds before checking again."
                "current" -> "Dev build is up to date · $commit · $built"
                "queued" -> "Requested build $commit · $built. Install becomes available after APK verification."
                else -> "No Dev build is available on the laptop. Run handover-dev build there."
            }
            broadcast(NativeTransport.ACTION_DEV_UPDATE, JSONObject())
        }
        "volume_request" -> { if (serverFingerprint != null && volumeControlServer) sendPhoneVolumeState() }
        "volume_set" -> { if (serverFingerprint != null && volumeControlServer) handlePhoneVolumeSet(message) }
        "battery_request" -> if (pairedOutput() != null) sendBattery()
        "ring" -> handleAudibleCommand(message, "ring")
        "user_ping" -> handleAudibleCommand(message, "ping")
        "keep_awake" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            if (!isTransferId(requestId)) return true
            val inhibit = message.optBoolean("inhibit", false)
            if (setPhoneAwake(inhibit)) {
                sendDeviceCommandResult(requestId, "keep_awake", true, null)
            } else {
                sendDeviceCommandResult(requestId, "keep_awake", false, "unavailable")
            }
        }
        "tethering_settings" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            if (!isTransferId(requestId)) return true
            // Third-party apps cannot toggle tethering directly; opening
            // the system screen for the user is the full extent of it.
            // There is no SDK constant for this action, so the documented
            // action string is used and failure is reported honestly.
            val opened = runCatching {
                context.startActivity(android.content.Intent(
                    "android.settings.TETHER_SETTINGS",
                ).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))
                true
            }.getOrDefault(false)
            sendDeviceCommandResult(
                requestId,
                "tethering",
                opened,
                if (opened) null else "unavailable",
            )
        }
        "lock_device" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            if (!isTransferId(requestId)) return true
            val admin = ComponentName(context, HandoverDeviceAdminReceiver::class.java)
            val manager = context.getSystemService(android.app.admin.DevicePolicyManager::class.java)
            if (!manager.isAdminActive(admin)) {
                sendDeviceCommandResult(requestId, "lock", false, "permission_denied")
            } else {
                runCatching { manager.lockNow() }
                    .onSuccess { sendDeviceCommandResult(requestId, "lock", true, null) }
                    .onFailure { sendDeviceCommandResult(requestId, "lock", false, "rejected") }
            }
        }
        "notifications_request" -> {
            if (serverFingerprint == null) return true
            HandoverNotificationService.requestSync(context)
        }
        "contacts_request" -> {
            if (serverFingerprint == null) return true
            contactsChunkedSupported = message.optBoolean("chunked", false)
            contactRefresh.dispatchSync(contactsChunkedSupported)
        }
        "clipboard_set" -> {
            if (serverFingerprint != null) {
                val requestId = message.optString("request_id")
                if (!isTransferId(requestId)) return true
                val text = message.optString("text")
                val html = message.optString("html").takeIf { it.isNotEmpty() }
                val uri = message.optString("uri").takeIf { it.isNotEmpty() }
                if (!NativeTransport.isValidInboundClipboard(text, html, uri)) {
                    sendDeviceCommandResult(requestId, "clipboard", false, "rejected")
                    return true
                }
                val previousRemoteHash = remoteClipboardHash
                remoteClipboardHash = clipboardHash(text, html, uri)
                runCatching {
                    val clip = richClip(text, html, uri)
                    context.getSystemService(android.content.ClipboardManager::class.java)
                        .setPrimaryClip(clip)
                }.onSuccess {
                    sendDeviceCommandResult(requestId, "clipboard", true, null)
                }.onFailure {
                    remoteClipboardHash = previousRemoteHash
                    sendDeviceCommandResult(requestId, "clipboard", false, "rejected")
                }
            }
        }
        "notification_dismiss" -> {
            if (serverFingerprint == null) return true
            HandoverNotificationService.dismiss(message.optString("key"))
        }
        "notification_reply" -> {
            if (serverFingerprint == null) return true
            HandoverNotificationService.reply(message.optString("key"), message.optString("text"))
        }
        "notification_action" -> {
            if (serverFingerprint == null) return true
            HandoverNotificationService.invokeAction(
                message.optString("key"), message.optString("action_id"),
            )
        }
        "remote_notification" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            if (!isTransferId(requestId)) return true
            val posted = runCatching {
                HandoverNotificationService.postRemote(
                    requestId,
                    message.optString("app"),
                    message.optString("title"),
                    message.optString("body"),
                )
            }.getOrDefault(false)
            if (posted) {
                sendDeviceCommandResult(requestId, "notification", true, null)
            } else {
                sendDeviceCommandResult(requestId, "notification", false, "rejected")
            }
        }
        "call_request" -> {
            if (serverFingerprint == null) return true
            callObserver.refresh()
        }
        "call_control" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            val action = message.optString("action")
            val requested = message.optLong("generation", -1L)
            val stale = requested != callObserver.generation
            val result = when (action) {
                "place" -> if (stale) CallController.Result(false, "stale_state")
                    else CallController.place(context, message.optString("address"))
                "answer" -> if (stale) CallController.Result(false, "stale_state")
                    else CallController.answer(context)
                "decline" -> if (stale) CallController.Result(false, "stale_state")
                    else CallController.hangup(context, decline = true)
                "hangup" -> if (stale) CallController.Result(false, "stale_state")
                    else CallController.hangup(context)
                else -> CallController.Result(false, "rejected")
            }
            send(JSONObject().put("type", "call_result").put("protocol", 1)
                .put("request_id", requestId).put("action", action)
                .put("accepted", result.accepted).apply {
                    result.failure?.let { put("failure", it) }
                })
            callObserver.refresh()
        }
        "media_request" -> {
            if (serverFingerprint == null) return true
            MediaObserver.activePushSync()
        }
        "media_control" -> {
            if (serverFingerprint == null) return true
            val requestId = message.optString("request_id")
            if (!isTransferId(requestId)) return true
            val position = message.takeIf { it.has("position_ms") }?.optLong("position_ms")
            val applied = MediaObserver.executeControl(
                message.optString("player"), message.optString("action"), position,
            )
            sendDeviceCommandResult(
                requestId,
                "media",
                applied,
                if (applied) null else "rejected",
            )
            if (applied) {
                MediaObserver.activePushSync()
                Handler(Looper.getMainLooper()).postDelayed({
                    MediaObserver.activePushSync()
                }, 200)
            }
        }
        else -> return false
    }
    return true
}

private fun NativeTransport.handleShareInbound(
    type: String,
    message: JSONObject,
    input: BufferedInputStream,
) {
    when (type) {
        "app_list_request" -> sendLauncherApps(message.optString("request_id"))
        "launch_app" -> {
            val session = pairedOutput() ?: return
            val appId = message.opt("app_id") as? String ?: return
            ContinuePage.receiveApp(context, session, appId) { ownsOutput(session) }
            broadcast(ACTION_SHARE_RECEIVED, JSONObject().put("kind", "app"))
        }
        "location_review" -> if (android.os.Build.VERSION.SDK_INT >= 30) LocationRequest.offer(this)
        "compose_mail" -> {
            val peer = serverFingerprint ?: return
            val subject = message.opt("subject") as? String ?: return
            val body = message.opt("body") as? String ?: return
            if (subject.toByteArray().size > 240 || subject.any { it.isISOControl() } ||
                body.toByteArray().size > 8192 || body.contains('\u0000')) return
            ContinuePage.receiveDraft(context, peer, subject, body)
            broadcast(ACTION_SHARE_RECEIVED, JSONObject().put("kind", "draft"))
        }
        "capture_request" -> {
            val peer = serverFingerprint ?: return
            val id = message.optString("request_id")
            if (isTransferId(id) && message.opt("scan") is Boolean) {
                PhoneCapture.request(context, peer, id, message.getBoolean("scan"))
                broadcast(ACTION_SHARE_RECEIVED, JSONObject().put("kind", "capture"))
            }
        }
        "share_result" -> {
            if (serverFingerprint == null) return
            val transferId = message.optString("transfer_id")
            if (!isTransferId(transferId)) return
            val status = message.optString("status")
            if (status != "completed" && status != "failed") return
            val reason = message.optString("reason").takeIf { it.isNotEmpty() }
            if ((status == "completed" && reason != null) ||
                (status == "failed" && reason !in TRANSFER_REASONS)) return
            if (!photoImports.acknowledge(transferId, status == "completed")) completeTransfer(transferId, status, reason)
        }
        "clipboard_result" -> {
            if (serverFingerprint == null) return
            val transferId = message.optString("transfer_id")
            val status = message.optString("status")
            if (!isTransferId(transferId) || (status != "completed" && status != "failed")) return
            val reason = message.optString("reason").takeIf { it.isNotEmpty() }
            broadcast(ACTION_TRANSFER_RESULT, JSONObject().put("transfer_id", transferId)
                .put("status", status).apply { reason?.let { put("reason", it) } })
        }
        "share_url" -> {
            if (serverFingerprint == null) return
            val transferId = message.optString("transfer_id")
            val url = message.optString("url")
            val isPage = message.has("page_title")
            if (!isTransferId(transferId) || !isValidShareUrl(url) ||
                (isPage && (!ContinuePage.isWebPage(url) || message.opt("page_title") !is String))) {
                sendTransferResult(transferId, "failed", TRANSFER_INVALID_RESOURCE)
                return
            }
            runCatching {
                if (isPage) {
                    ContinuePage.receive(context, serverFingerprint ?: return, url, message.getString("page_title"))
                } else {
                    notifyReceived("url", url, url)
                    TransferHistory.add(context, "url", url, Uri.parse(url))
                }
                broadcast(ACTION_SHARE_RECEIVED, JSONObject().put("kind", "url").apply { if (!isPage) put("url", url) }
                    .put("source", serverId ?: serverFingerprint))
            }.onSuccess { sendTransferResult(transferId, "completed", null) }
                .onFailure { sendTransferResult(transferId, "failed", TRANSFER_STORAGE) }
        }
        "share_file" -> {
            if (serverFingerprint == null) return
            extendConnectionWakeLock(NativeTransport.INBOUND_TRANSFER_TIMEOUT_MS)
            val transferId = message.optString("transfer_id")
            val name = safeFileName(message.optString("name")) ?: run {
                sendTransferFailureAndClose(transferId, TRANSFER_INVALID_RESOURCE); return
            }
            val size = message.optLong("size", -1L)
            if (size !in 0..MAX_FILE_BYTES) {
                sendTransferFailureAndClose(transferId, TRANSFER_SIZE_LIMIT); return
            }
            if (!isTransferId(transferId)) { socket?.close(); return }
            if (message.optBoolean("markup", false)) {
                receiveMarkup(input, transferId, size)
            } else if (message.optBoolean("clipboard", false)) {
                val mime = message.optString("mime").takeIf { it.isNotEmpty() }
                if (mime == null || size > MAX_CLIPBOARD_FILE_BYTES) {
                    sendTransferFailureAndClose(transferId, TRANSFER_INVALID_RESOURCE); return
                }
                receiveClipboardFile(input, transferId, name, size, mime)
            } else {
                receiveFile(input, transferId, name, size)
            }
        }
    }
}

private fun NativeTransport.cacheAudioControls(snapshot: JSONObject): Boolean {
    if (!snapshot.has("revision") || snapshot.optLong("revision", -1L) < 0L ||
        snapshot.optJSONObject("settings") == null || snapshot.optJSONArray("applications") == null ||
        snapshot.optJSONArray("players") == null
    ) return false
    val currentRevision = confirmedAudioControls?.optLong("revision", -1L) ?: -1L
    if (snapshot.optLong("revision") < currentRevision) return false
    confirmedAudioControls = JSONObject(snapshot.toString())
    return true
}

internal fun NativeTransport.ringPhone() {
    if (serverFingerprint == null) return
    val ringtone = RingtoneManager.getRingtone(
        context,
        RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE),
    )
    ringtone?.play()
    Handler(Looper.getMainLooper()).postDelayed({ ringtone?.stop() }, 4_000)
    val vibrator = context.getSystemService(Vibrator::class.java)
    if (vibrator?.hasVibrator() == true) {
        val effect = VibrationEffect.createOneShot(1200, VibrationEffect.DEFAULT_AMPLITUDE)
        vibrator.vibrate(effect)
    }
}

internal fun NativeTransport.handleAudibleCommand(message: JSONObject, action: String) {
    if (serverFingerprint == null) return
    val requestId = message.optString("request_id")
    if (!isTransferId(requestId)) return
    runCatching { ringPhone() }
        .onSuccess { sendDeviceCommandResult(requestId, action, true, null) }
        .onFailure { sendDeviceCommandResult(requestId, action, false, "unavailable") }
}
