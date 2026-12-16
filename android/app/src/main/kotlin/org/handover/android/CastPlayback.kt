package org.handover.android

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.projection.MediaProjection
import android.os.Build
import android.os.SystemClock
import android.util.Base64
import org.json.JSONObject
import java.io.Closeable
import java.util.concurrent.atomic.AtomicBoolean

/** Tracks AudioManager.mode without per-frame Binder IPCs during audio streaming. */
internal class AudioModeMonitor(private val audio: AudioManager) : Closeable {
    @Volatile private var cachedMode = audio.mode
    @Volatile private var lastReadMs = SystemClock.elapsedRealtime()
    private val listener: AudioManager.OnModeChangedListener? = if (Build.VERSION.SDK_INT >= 31) {
        AudioManager.OnModeChangedListener { mode ->
            cachedMode = mode
            lastReadMs = SystemClock.elapsedRealtime()
        }.also {
            runCatching { audio.addOnModeChangedListener(Runnable::run, it) }
        }
    } else null

    fun isNormalMode(): Boolean {
        if (listener != null) return cachedMode == AudioManager.MODE_NORMAL
        val now = SystemClock.elapsedRealtime()
        if (now - lastReadMs >= MODE_TTL_MS) {
            cachedMode = audio.mode
            lastReadMs = now
        }
        return cachedMode == AudioManager.MODE_NORMAL
    }

    override fun close() {
        if (Build.VERSION.SDK_INT >= 31) {
            listener?.let { active -> runCatching { audio.removeOnModeChangedListener(active) } }
        }
    }

    companion object {
        private const val MODE_TTL_MS = 300L
    }
}

/** Playback capture only. Never fall back to the physical microphone. */
internal class CastPlayback(
    private val transport: NativeTransport,
    private val session: NativeTransport.OutputSession,
    private val id: String,
) {
    private val closed = AtomicBoolean()
    private val pending = AtomicBoolean()

    fun stop() { closed.set(true) }

    private fun message() = JSONObject().put("type", "cast_audio")
        .put("protocol", 1).put("session_id", id)

    @android.annotation.TargetApi(29)
    @android.annotation.SuppressLint("MissingPermission")
    fun start(context: Context, projection: MediaProjection?, unavailable: () -> Unit) {
        Thread({
            try {
                val manager = context.getSystemService(AudioManager::class.java)
                val config = AudioPlaybackCaptureConfiguration.Builder(requireNotNull(projection))
                    .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                    .addMatchingUsage(AudioAttributes.USAGE_GAME).build()
                val format = AudioFormat.Builder().setSampleRate(48000)
                    .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build()
                val recorder = AudioRecord.Builder().setAudioPlaybackCaptureConfig(config)
                    .setAudioFormat(format).build()
                AudioModeMonitor(manager).use { modeMonitor ->
                    try {
                        if (closed.get()) return@Thread
                        recorder.startRecording()
                        val frame = ByteArray(1920)
                        while (!closed.get() && transport.ownsOutput(session) && modeMonitor.isNormalMode()) {
                            check(recorder.read(frame, 0, frame.size) == frame.size)
                            if (closed.get() || !pending.compareAndSet(false, true)) continue
                            val packet = message().put("pcm", Base64.encodeToString(frame, Base64.NO_WRAP))
                            if (!transport.enqueue {
                                try {
                                    transport.withPairedOutput(session) {
                                        if (!closed.get() && modeMonitor.isNormalMode()) transport.write(it, packet)
                                    }
                                } catch (_: Exception) {
                                    if (!closed.getAndSet(true)) unavailable()
                                } finally {
                                    pending.set(false)
                                }
                            }) break
                        }
                    } finally {
                        recorder.release()
                    }
                }
            } catch (_: Exception) {
                // Projection revocation or policy restrictions can interrupt recording.
            } finally {
                if (!closed.getAndSet(true)) unavailable()
                transport.sendTo(session, message())
            }
        }, "handover-playback").start()
    }
}
