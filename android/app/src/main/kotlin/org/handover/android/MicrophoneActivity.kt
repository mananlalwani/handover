package org.handover.android

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Bundle
import android.util.Base64
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

private const val MICROPHONE_PERMISSION_REQUEST = 2

class MicrophoneActivity : Activity() {
    private lateinit var microphone: MicrophoneControls

    override fun onCreate(savedInstanceState: Bundle?) {
        applyHandoverTheme()
        super.onCreate(savedInstanceState)
        microphone = MicrophoneControls(this)
        showTool("Phone microphone", "Use this phone as a microphone on Linux.", microphone.panel)
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        microphone.onRequestPermissionsResult(code, results)
    }

    override fun onPause() {
        microphone.stopCapture()
        super.onPause()
    }
}

internal class MicrophoneControls(private val activity: Activity) {
    val panel: LinearLayout
    private val status: TextView
    private val start: Button
    private val mute: Button
    private var busy = false
    @Volatile private var running = false
    @Volatile private var muted = false
    private val audio by lazy { activity.getSystemService(AudioManager::class.java) }

    init {
        status = activity.description("Leaving this screen stops audio sharing.").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        start = Button(activity).apply {
            text = "Start microphone"
            setOnClickListener { if (running) stopCapture() else if (!busy) begin() }
        }
        mute = Button(activity).apply {
            text = "Mute"
            visibility = android.view.View.GONE
            isEnabled = false
            setOnClickListener {
                muted = !muted
                text = if (muted) "Unmute" else "Mute"
            }
        }
        panel = activity.panel(
            activity.sectionTitle("Microphone"),
            status,
            activity.primary(start),
            activity.secondary(mute),
        )
    }

    fun stopCapture() {
        if (!running) return
        start.isEnabled = false
        mute.isEnabled = false
        running = false
    }


    fun onRequestPermissionsResult(code: Int, results: IntArray) {
        if (code != MICROPHONE_PERMISSION_REQUEST) return
        if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) {
            if (!busy) begin()
        } else {
            status.text = "Microphone permission denied."
        }
    }

    private fun hasRecordPermission() = activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
        PackageManager.PERMISSION_GRANTED

    private fun permitted(modeMonitor: AudioModeMonitor) = hasRecordPermission() && modeMonitor.isNormalMode()

    private fun begin() {
        val transport = HandoverForegroundService.microphoneTransport()
        val session = transport?.pairedOutput()
        if (transport == null || session == null) {
            status.text = "Connect to a paired desktop with phone microphone support enabled."
            return
        }
        if (activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            status.text = "Allow microphone access to start sharing."
            activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), MICROPHONE_PERMISSION_REQUEST)
            return
        }
        busy = true
        running = true
        muted = false
        start.text = "Stop"
        mute.visibility = android.view.View.VISIBLE
        mute.isEnabled = true
        status.text = "Starting microphone…"
        panel.keepScreenOn = true
        Thread({
            try {
                capture(transport, session)
            } catch (_: Exception) {
                // Recording may become unavailable at any time.
            } finally {
                running = false
                transport.sendTo(session, message())
                activity.runOnUiThread {
                    panel.keepScreenOn = false
                    start.text = "Start microphone"
                    start.isEnabled = true
                    busy = false
                    mute.visibility = android.view.View.GONE
                    mute.text = "Mute"
                    mute.isEnabled = false
                    status.text = "Microphone stopped. Check connection, permissions and call status before restarting."
                }
            }
        }, "handover-phone-mic").start()
    }

    private fun message() = JSONObject().put("type", "microphone").put("protocol", 1)

    @android.annotation.SuppressLint("MissingPermission")
    private fun capture(transport: NativeTransport, session: NativeTransport.OutputSession) {
        AudioModeMonitor(audio).use { modeMonitor ->
            if (!running || !permitted(modeMonitor) || !transport.ownsOutput(session)) return
            val channel = AudioFormat.CHANNEL_IN_MONO
            val format = AudioFormat.ENCODING_PCM_16BIT
            val size = AudioRecord.getMinBufferSize(48000, channel, format)
            if (size <= 0) return
            val recorder = AudioRecord(MediaRecorder.AudioSource.MIC, 48000, channel, format, maxOf(size, 7680))
            val pending = AtomicBoolean()
            val frame = ByteArray(1920)
            val silence = Base64.encodeToString(frame, Base64.NO_WRAP)
            try {
                recorder.startRecording()
                if (recorder.recordingState != AudioRecord.RECORDSTATE_RECORDING) return
                activity.runOnUiThread { status.text = "Recording for the paired desktop. Select Handover Phone Microphone on Linux." }
                while (running && permitted(modeMonitor) && transport.ownsOutput(session)) {
                    if (recorder.read(frame, 0, frame.size) != frame.size || !running || !permitted(modeMonitor)) break
                    if (!pending.compareAndSet(false, true)) continue
                    val packet = message().put("pcm", if (muted) silence else Base64.encodeToString(frame, Base64.NO_WRAP))
                    if (!transport.enqueue {
                        try {
                            transport.withPairedOutput(session) {
                                if (running && permitted(modeMonitor)) {
                                    if (muted) packet.put("pcm", silence)
                                    transport.write(it, packet)
                                }
                            }
                        } catch (_: Exception) {
                            running = false
                        } finally {
                            pending.set(false)
                        }
                    }) break
                }
            } finally {
                recorder.release()
            }
        }
    }
}
