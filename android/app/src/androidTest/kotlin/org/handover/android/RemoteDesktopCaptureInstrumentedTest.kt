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
    @Test fun captureChoicesAreVisibleBeforeKeyboardSetupAndCancelGrantsNothing() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val request = RemoteDesktopCapture.Request("consent-ui", "Test desktop", { _, _ -> }, {}, {})
        assertNotNull(RemoteDesktopCapture.register(context, request))
        try {
            val intent = Intent(context, RemoteDesktopConsentActivity::class.java).putExtra("session_id", request.sessionId)
            androidx.test.core.app.ActivityScenario.launch<RemoteDesktopConsentActivity>(intent).use { scenario ->
                scenario.onActivity { activity ->
                    fun views(view: android.view.View): List<android.view.View> = buildList {
                        add(view)
                        if (view is android.view.ViewGroup) {
                            for (index in 0 until view.childCount) addAll(views(view.getChildAt(index)))
                        }
                    }
                    val all = views(activity.window.decorView)
                    fun button(label: String) = all.filterIsInstance<android.widget.Button>().single { it.text == label }
                    assertTrue(button("Share entire screen").isShown)
                    assertFalse(button("Select keyboard").isShown)
                    assertTrue(all.filterIsInstance<android.widget.CompoundButton>().none { it.isChecked })
                    button("Keyboard settings").performClick()
                    assertTrue(button("Select keyboard").isShown)
                    button("Cancel").performClick()
                }
            }
            InstrumentationRegistry.getInstrumentation().waitForIdleSync()
            assertNull(RemoteDesktopCapture.currentId())
        } finally {
            RemoteDesktopCapture.finish(request.sessionId, "closed")
        }
    }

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
