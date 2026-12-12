package org.handover.android

import android.content.Context
import android.content.ContextWrapper
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.BufferedInputStream
import java.io.ByteArrayInputStream
import java.net.InetAddress
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

@RunWith(AndroidJUnit4::class)
class PairingForgetInstrumentedTest {
    private fun checkForget(remote: Boolean) {
        val base: Context = ApplicationProvider.getApplicationContext()
        val context = object : ContextWrapper(base) {
            override fun getSharedPreferences(name: String, mode: Int) =
                base.getSharedPreferences("pairing_forget_fixture_$name", mode)
        }
        val transport = NativeTransport(context)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        try {
            transport.preferences.edit().clear()
                .putString(NativeTransport.PIN_KEY, "ab".repeat(32))
                .putString("last_endpoint", "192.0.2.1:24837")
                .putString("manual_endpoint", "192.0.2.1:24837")
                .putString("qr_endpoints", "old invitation")
                .putStringSet("saved_endpoints", setOf("192.0.2.1:24837", "100.64.0.1:24837"))
                .putString(NativeTransport.PENDING_CODE_KEY, "12345678").commit()
            transport.serverFingerprint = "ab".repeat(32)
            transport.connectToSavedEndpoint()
            assertTrue(transport.connectTo("laptop.tail123.ts.net"))
            val port = if (BuildConfig.BUILD_TYPE == "dev") 24838 else 24837
            assertEquals(setOf("192.0.2.1:24837", "100.64.0.1:24837", "laptop.tail123.ts.net:$port"),
                transport.preferences.getStringSet("saved_endpoints", emptySet()))
            transport.qrFingerprint = transport.serverFingerprint
            transport.endpoint = InetAddress.getByName("192.0.2.1") to 24837
            transport.pendingCode = "12345678"
            transport.approvalGranted = true
            transport.socket = socket
            if (remote) transport.handleInbound(JSONObject().put("type", "revoke").put("protocol", 1),
                BufferedInputStream(ByteArrayInputStream(byteArrayOf())))
            else transport.revoke()
            transport.writerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            assertNull("Forget must stop the current reconnect target", transport.endpoint)
            assertTrue("Forget must close the connection", socket.isClosed)
            assertNull(transport.serverFingerprint)
            assertNull(transport.qrFingerprint)
            assertNull(transport.pendingCode)
            assertFalse(transport.approvalGranted)
            for (key in listOf(NativeTransport.PIN_KEY, "last_endpoint", "manual_endpoint", "qr_endpoints", "saved_endpoints", NativeTransport.PENDING_CODE_KEY)) {
                assertFalse("Forget must remove $key", transport.preferences.contains(key))
            }
            transport.connectToSavedEndpoint()
            assertNull("A forgotten desktop must stay forgotten", transport.endpoint)
            transport.persistEndpoints()
            assertTrue("Forget must also clear the in-memory fallback addresses",
                transport.preferences.getStringSet("saved_endpoints", emptySet()).orEmpty().isEmpty())
        } finally {
            transport.stop()
            transport.preferences.edit().clear().commit()
        }
    }
    @Test fun forgettingOnPhoneStopsReconnectAndClearsSavedConnection() = checkForget(false)
    @Test fun desktopRevocationStopsReconnectAndClearsSavedConnection() = checkForget(true)
}
