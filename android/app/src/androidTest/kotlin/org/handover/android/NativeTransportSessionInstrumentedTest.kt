package org.handover.android

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.BufferedOutputStream
import java.io.BufferedInputStream
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import org.json.JSONObject

@RunWith(AndroidJUnit4::class)
class NativeTransportSessionInstrumentedTest {
    @Test
    fun launcherListRequiresTheSamePairedDesktopAndExplicitConsent() {
        val transport = NativeTransport(ApplicationProvider.getApplicationContext())
        val prefs = transport.preferences
        val previous = prefs.getString(NativeTransport.APP_LIST_PEER, null)
        val frames = java.util.concurrent.LinkedBlockingQueue<JSONObject>()
        val sink = object : ByteArrayOutputStream() {
            override fun flush() {
                if (size() == 0) return
                frames.offer(requireNotNull(ControlFrameReader(BufferedInputStream(ByteArrayInputStream(toByteArray()))).read()))
                reset()
            }
        }
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        try {
            transport.attachOutput(socket, BufferedOutputStream(sink), "phone-app-fixture")
            transport.serverFingerprint = "phone-app-fixture"
            for (peer in listOf(null, "other", "phone-app-fixture")) {
                prefs.edit().putString(NativeTransport.APP_LIST_PEER, peer).apply()
                transport.sendLauncherApps("a".repeat(32))
                val frame = requireNotNull(frames.poll(5, java.util.concurrent.TimeUnit.SECONDS))
                val apps = frame.getJSONArray("apps")
                assertTrue(frame.getBoolean("enabled") == (peer == "phone-app-fixture"))
                if (peer != "phone-app-fixture") assertTrue(apps.length() == 0)
                else assertTrue((0 until apps.length()).any { apps.getJSONObject(it).getString("id") == transport.context.packageName })
            }
        } finally {
            prefs.edit().putString(NativeTransport.APP_LIST_PEER, previous).apply()
            transport.stop()
            socket.close()
        }
    }

    @Test
    fun platform_json_extensions_are_rejected_before_frame_parsing() {
        val transport = NativeTransport(ApplicationProvider.getApplicationContext())
        try {
            val nested = "[".repeat(65) + "0" + "]".repeat(65)
            val lenient = """{'a':'"','nested':$nested,'z':'"'}"""
            assertTrue(JSONObject(lenient).has("nested"))
            val valid = ByteArrayOutputStream()
            transport.write(BufferedOutputStream(valid), JSONObject().put("valid", true))
            transport.write(BufferedOutputStream(valid), JSONObject().put("large", "x".repeat(60_000)))
            transport.write(BufferedOutputStream(valid), JSONObject().put("last", true))
            valid.write(99)
            val input = BufferedInputStream(ByteArrayInputStream(valid.toByteArray()))
            val frames = ControlFrameReader(input)
            assertTrue(frames.read()!!.getBoolean("valid"))
            assertTrue(frames.read()!!.getString("large").length == 60_000)
            assertTrue(frames.read()!!.getBoolean("last"))
            assertTrue(input.read() == 99)
            for (payload in listOf(lenient, """{/* " */ "nested":$nested /* " */}""")) {
                val bytes = ByteArrayOutputStream()
                val hostile = payload.toByteArray(Charsets.UTF_8)
                bytes.write(java.nio.ByteBuffer.allocate(4).putInt(hostile.size).array())
                bytes.write(hostile)
                assertNull(ControlFrameReader(BufferedInputStream(ByteArrayInputStream(bytes.toByteArray()))).read())
            }
        } finally { transport.stop() }
    }

    @Test
    fun paired_writes_remain_bound_to_the_attached_session_and_peer() {
        val transport = NativeTransport(ApplicationProvider.getApplicationContext())
        val first = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val second = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        try {
            val firstSession = transport.attachOutput(first, BufferedOutputStream(ByteArrayOutputStream()), "first")
            transport.serverFingerprint = "first"
            assertSame(firstSession, transport.pairedOutput())

            val secondSession = transport.attachOutput(second, BufferedOutputStream(ByteArrayOutputStream()), "second")
            assertFalse("The old socket must not authorize a write for the replacement peer",
                transport.ownsOutput(firstSession))
            assertNull("The replacement certificate is not paired until the ceremony completes",
                transport.pairedOutput())

            transport.serverFingerprint = "second"
            assertSame(secondSession, transport.pairedOutput())
        } finally {
            transport.stop()
            runCatching { first.close() }
            runCatching { second.close() }
        }
    }
}
