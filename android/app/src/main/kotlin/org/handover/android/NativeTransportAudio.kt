package org.handover.android

import org.handover.android.NativeTransport.Companion.ACTION_DEV_UPDATE
import org.handover.android.NativeTransport.Companion.isTransferId
import org.json.JSONObject
import java.util.UUID

internal fun NativeTransport.handleAudioCallPhase(phase: String) {
    val callEnded = phase == "idle" && previousAudioCallPhase in listOf("ringing", "off_hook")
    previousAudioCallPhase = phase
    realtimeAudio.setCallActive(phase in listOf("ringing", "off_hook"))
    if (callEnded) realtimeAudio.resumeAfterCall()
}

internal fun NativeTransport.requestDevUpdate(): Boolean {
    if (BuildConfig.BUILD_TYPE != "dev" || serverFingerprint == null || devUpdateRequestId != null) return false
    val expected = pairedOutput() ?: return false
    @Suppress("DEPRECATION")
    val installed = context.packageManager.getPackageInfo(context.packageName, 0)
    val code = if (android.os.Build.VERSION.SDK_INT >= 28) installed.longVersionCode else installed.versionCode.toLong()
    val id = UUID.randomUUID().toString().replace("-", "")
    devUpdateRequestId = id
    devUpdateNotice = "Requesting the latest Dev build from your laptop…"
    val queued = sendTo(
        expected,
        JSONObject().put("type", "dev_update_request").put("protocol", 1)
            .put("request_id", id).put("installed_version", code),
    )
    if (!queued) {
        devUpdateRequestId = null
        return false
    }
    android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
        if (devUpdateRequestId == id) {
            devUpdateRequestId = null
            devUpdateNotice = "No Dev build response. Check the laptop connection."
            broadcast(ACTION_DEV_UPDATE, JSONObject())
        }
    }, 30_000)
    return true
}

internal fun NativeTransport.setLaptopAudioStreaming(enabled: Boolean): Boolean {
    if (!enabled) {
        // One durable pending stop, including when the control link is down.
        val request = UUID.randomUUID().toString().replace("-", "")
        lastAudioRequestId = request
        audioRequestNotice = "Stop requested; waiting for laptop confirmation."
        preferences.edit().putString("audio_pause_request", request).commit()
        stopLaptopAudio()
        if (connectionState() == "connected" && serverFingerprint != null) {
            send(JSONObject().put("type", "audio_stream_set").put("protocol", 1).put("enabled", false).put("request_id", request))
        }
        return true
    }
    if (connectionState() != "connected" || serverFingerprint == null) return false
    preferences.edit().remove("audio_pause_request").apply()
    val request = UUID.randomUUID().toString().replace("-", "")
    lastAudioRequestId = request
    audioRequestNotice = "Start requested; waiting for laptop confirmation."
    return send(
        JSONObject().put("type", "audio_stream_set")
            .put("protocol", 1).put("enabled", true).put("request_id", request),
    )
}

internal fun NativeTransport.setLaptopAudioProfile(profile: String): Boolean {
    if (connectionState() != "connected" || profile !in listOf("balanced", "music", "low_delay")) return false
    val request = UUID.randomUUID().toString().replace("-", "")
    lastAudioRequestId = request
    audioRequestNotice = "Preset requested; waiting for laptop confirmation."
    return send(JSONObject().put("type", "audio_profile_set").put("protocol", 1).put("profile", profile).put("request_id", request))
}

internal fun NativeTransport.laptopAudioStatus(): JSONObject? =
    confirmedAudioStatus?.let { JSONObject(it.toString()).put("request_notice", audioRequestNotice) }

internal fun NativeTransport.laptopAudioControls(): JSONObject? =
    confirmedAudioControls?.let { JSONObject(it.toString()) }

internal fun NativeTransport.requestLaptopAudioControls(change: JSONObject? = null): Boolean {
    if (connectionState() != "connected" || serverFingerprint == null || !audioControlsServer) return false
    val requestId = UUID.randomUUID().toString().replace("-", "")
    val message = JSONObject().put("type", "audio_controls_request").put("protocol", 1)
        .put("request_id", requestId)
    change?.let { message.put("change", JSONObject(it.toString())) }
    return send(message)
}

internal fun NativeTransport.toggleLaptopPlayback(id: String): Boolean {
    if (connectionState() != "connected" || serverFingerprint == null || !isTransferId(id)) return false
    return send(
        JSONObject().put("type", "audio_playback_toggle")
            .put("protocol", 1).put("stream_id", id),
    )
}

internal fun NativeTransport.listenDuringCall(enabled: Boolean): Boolean = realtimeAudio.listenDuringCall(enabled)

internal fun NativeTransport.stopLaptopAudio(id: String? = null) {
    realtimeAudio.stop(id)
}
