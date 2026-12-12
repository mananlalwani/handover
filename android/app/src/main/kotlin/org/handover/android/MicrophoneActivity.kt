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
import android.view.WindowManager
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

class MicrophoneActivity : Activity() {
    private lateinit var status: TextView
    private lateinit var start: Button
    private lateinit var mute: Button
    private var busy = false
    @Volatile private var running = false
    @Volatile private var muted = false
    private val audio by lazy { getSystemService(AudioManager::class.java) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        status = TextView(this).apply {
            text = "Send microphone audio to your paired desktop while this screen is open."
        }
        start = Button(this).apply {
            text = "Start microphone"
            setOnClickListener { if (running) stopCapture() else if (!busy) begin() }
        }
        mute = Button(this).apply {
            text = "Mute"
            isEnabled = false
            setOnClickListener {
                muted = !muted
                text = if (muted) "Unmute" else "Mute"
            }
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = android.view.Gravity.CENTER
            setPadding(48, 48, 48, 48)
            addView(status)
            addView(start)
            addView(mute)
        })
    }

    private fun stopCapture() {
        start.isEnabled = false
        mute.isEnabled = false
        running = false
    }

    override fun onPause() {
        if (running) stopCapture()
        super.onPause()
    }

    private fun permitted() = checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
        PackageManager.PERMISSION_GRANTED && audio.mode == AudioManager.MODE_NORMAL

    private fun begin() {
        val transport = HandoverForegroundService.microphoneTransport()
        val session = transport?.pairedOutput()
        if (transport == null || session == null) {
            status.text = "Connect to a paired desktop with phone microphone support enabled."
            return
        }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            status.text = "Allow microphone access and tap Start again."
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 1)
            return
        }
        busy = true
        running = true
        muted = false
        start.text = "Stop"
        mute.isEnabled = true
        status.text = "Starting microphone…"
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        Thread({
            try {
                capture(transport, session)
            } catch (_: Exception) {
                // Recording may become unavailable at any time.
            } finally {
                running = false
                transport.sendTo(session, message())
                runOnUiThread {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    start.text = "Start microphone"
                    start.isEnabled = true
                    busy = false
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
        if (!running || !permitted() || !transport.ownsOutput(session)) return
        val channel = AudioFormat.CHANNEL_IN_MONO
        val format = AudioFormat.ENCODING_PCM_16BIT
        val size = AudioRecord.getMinBufferSize(48000, channel, format)
        if (size <= 0) return
        val recorder = AudioRecord(MediaRecorder.AudioSource.MIC, 48000, channel, format, maxOf(size, 7680))
        val pending = AtomicBoolean()
        val frame = ByteArray(1920)
        try {
            recorder.startRecording()
            if (recorder.recordingState != AudioRecord.RECORDSTATE_RECORDING) return
            runOnUiThread { status.text = "Recording for the paired desktop. Select Handover Phone Microphone on Linux." }
            while (running && permitted() && transport.ownsOutput(session)) {
                if (recorder.read(frame, 0, frame.size) != frame.size || !running || !permitted()) break
                if (!pending.compareAndSet(false, true)) continue
                if (muted) frame.fill(0)
                val packet = message().put("pcm", Base64.encodeToString(frame, Base64.NO_WRAP))
                if (!transport.enqueue {
                    try {
                        transport.withPairedOutput(session) {
                            if (running && permitted()) {
                                if (muted) packet.put("pcm", Base64.encodeToString(ByteArray(1920), Base64.NO_WRAP))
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
