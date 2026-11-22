package org.handover.android

import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class RemoteDesktopCaptureInstrumentedTest {
    @Test fun consentIsSingleUseAndStaleSessionsCannotClaimOrStopReplacement() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val states = mutableListOf<String>()
        fun request(id: String) = RemoteDesktopCapture.Request(id, "Test desktop", { _, _ -> }, { states.add(it) }, {})
        try {
            assertNotNull(RemoteDesktopCapture.register(context, request("first")))
            assertNull(RemoteDesktopCapture.register(context, request("replacement")))
            assertNull(RemoteDesktopCapture.claim("first"))
            assertFalse(RemoteDesktopCapture.approve("stale", Intent()))
            assertTrue(RemoteDesktopCapture.approve("first", Intent(), control = true))
            assertFalse(RemoteDesktopCapture.approve("first", Intent()))
            assertNull(RemoteDesktopCapture.claim("stale"))
            assertNotNull(RemoteDesktopCapture.claim("first"))
            assertFalse(RemoteDesktopCapture.controlApproved("first"))
            RemoteDesktopCapture.connected("first")
            assertFalse(RemoteDesktopCapture.inputAllowed("first"))
            assertNull(RemoteDesktopCapture.claim("first"))
            RemoteDesktopCapture.finish("first", "closed")
            InstrumentationRegistry.getInstrumentation().waitForIdleSync()
            assertEquals(listOf("closed"), states)
            assertNotNull(RemoteDesktopCapture.register(context, request("replacement")))
            RemoteDesktopCapture.cancel("first")
            RemoteDesktopCapture.finish("first", "closed")
            InstrumentationRegistry.getInstrumentation().waitForIdleSync()
            assertEquals("replacement", RemoteDesktopCapture.currentId())
        } finally {
            RemoteDesktopCapture.currentId()?.let { RemoteDesktopCapture.finish(it, "closed") }
        }
    }
}
