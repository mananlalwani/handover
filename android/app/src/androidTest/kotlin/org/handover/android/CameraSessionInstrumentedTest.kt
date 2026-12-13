package org.handover.android

import android.graphics.BitmapFactory
import android.os.Build
import android.os.SystemClock
import android.util.Base64
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test

/** Only enable with synthetic camera and audio on the disposable Dev emulator. */
class CameraSessionInstrumentedTest {
    private fun buttons(view: View): Sequence<Button> = sequence {
        if (view is Button) yield(view)
        if (view is ViewGroup) for (i in 0 until view.childCount) yieldAll(buttons(view.getChildAt(i)))
    }

    @Test fun webcamAndMicrophoneStopTogetherWhenActivityLeavesForeground() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("syntheticCamera") == "true")
        assumeTrue(BuildConfig.BUILD_TYPE == "dev" && Build.HARDWARE in setOf("ranchu", "goldfish"))
        val transport = NativeTransport(InstrumentationRegistry.getInstrumentation().targetContext)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val packets = ArrayBlockingQueue<JSONObject>(256)
        val sink = object : ByteArrayOutputStream() {
            override fun flush() {
                if (size() == 0) return
                val data = DataInputStream(toByteArray().inputStream())
                reset()
                assertEquals(data.readInt(), data.available())
                check(packets.offer(JSONObject(String(data.readBytes(), Charsets.UTF_8))))
            }
        }
        // Substitute only the service's session. Exercise the real activity and writer.
        val active = HandoverForegroundService::class.java.getDeclaredField("activeTransport").apply { isAccessible = true }
        val previous = active.get(null)
        try {
            transport.attachOutput(socket, BufferedOutputStream(sink), "fixture")
            transport.serverFingerprint = "fixture"
            transport.webcamSupported = true
            transport.webcamHdSupported = true
            transport.microphoneSupported = true
            active.set(null, transport)
            ActivityScenario.launch(WebcamActivity::class.java).use { scenario ->
                fun tap(label: String) {
                    scenario.onActivity { activity ->
                        val controls = buttons(activity.window.decorView).toList()
                        val button = controls.firstOrNull { it.text.toString() == label }
                        check(button != null && button.isEnabled && button.performClick()) { "Missing enabled $label" }
                    }
                }
                tap("Start webcam")
                tap("Start microphone")
                val deadline = SystemClock.elapsedRealtime() + 15000
                fun next(): JSONObject {
                    val left = deadline - SystemClock.elapsedRealtime()
                    return checkNotNull(packets.poll(left, TimeUnit.MILLISECONDS)) { "Timed out waiting for media" }
                }
                var audio = 0
                var frames = 0
                val jpeg = ByteArrayOutputStream()
                while (frames < 30 || audio < 30) {
                    val packet = next()
                    when (packet.getString("type")) {
                        "microphone" -> {
                            assertEquals(1920, Base64.decode(packet.getString("pcm"), Base64.DEFAULT).size)
                            audio++
                        }
                        "webcam" -> {
                            val part = packet.getInt("part")
                            if (part == 0) jpeg.reset()
                            jpeg.write(Base64.decode(packet.getString("data"), Base64.DEFAULT))
                            if (part + 1 == packet.getInt("jpeg_parts")) {
                                val image = BitmapFactory.decodeByteArray(jpeg.toByteArray(), 0, jpeg.size())
                                assertEquals(1280, image.width)
                                assertEquals(720, image.height)
                                image.recycle()
                                frames++
                            }
                        }
                    }
                }
                tap("Mute")
                transport.writerExecutor.submit {}.get(3, TimeUnit.SECONDS)
                packets.clear()
                repeat(3) {
                    var packet = next()
                    while (packet.getString("type") != "microphone") packet = next()
                    assertArrayEquals(ByteArray(1920), Base64.decode(packet.getString("pcm"), Base64.DEFAULT))
                }
                tap("Unmute")
                scenario.onActivity { assertTrue(it.moveTaskToBack(true)) }
                val stopped = mutableSetOf<String>()
                while (stopped.size < 2) {
                    val packet = next()
                    val type = packet.getString("type")
                    assertFalse(type in stopped)
                    if (type == "webcam" && !packet.has("data") || type == "microphone" && !packet.has("pcm")) stopped.add(type)
                }
                transport.writerExecutor.submit {}.get(3, TimeUnit.SECONDS)
                assertTrue(packets.isEmpty())
            }
        } finally {
            active.set(null, previous)
            transport.stop()
            socket.close()
        }
    }
}
