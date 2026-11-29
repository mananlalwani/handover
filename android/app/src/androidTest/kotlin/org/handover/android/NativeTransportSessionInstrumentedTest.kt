package org.handover.android

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test
import org.junit.runner.RunWith
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

@RunWith(AndroidJUnit4::class)
class NativeTransportSessionInstrumentedTest {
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
