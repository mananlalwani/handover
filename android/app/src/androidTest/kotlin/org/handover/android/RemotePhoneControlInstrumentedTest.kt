package org.handover.android

import android.content.Intent
import android.view.MotionEvent
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.atomic.AtomicInteger

/** Run on a disposable emulator with accessibility and the remote IME explicitly enabled. */
@RunWith(AndroidJUnit4::class)
class RemotePhoneControlInstrumentedTest {
    @Test fun approvedSessionTypesTextAndDispatchesTwoFingerGestures() {
        assumeTrue(android.os.Build.HARDWARE in setOf("ranchu", "goldfish"))
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val enabled = android.provider.Settings.Secure.getString(context.contentResolver, "enabled_accessibility_services").orEmpty()
        assumeTrue(enabled == "org.handover.android/org.handover.android.RemotePhoneInputService")
        val automation = instrumentation.getUiAutomation(android.app.UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES)
        // Instrumentation restarts the target process. Rebind the already-enabled test service.
        android.os.ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand("settings delete secure enabled_accessibility_services")).use { it.readBytes() }
        android.os.ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand("settings put secure enabled_accessibility_services org.handover.android/org.handover.android.RemotePhoneInputService")).use { it.readBytes() }
        val serviceDeadline = android.os.SystemClock.uptimeMillis() + 5000
        while (RemotePhoneInputService.active == null && android.os.SystemClock.uptimeMillis() < serviceDeadline) android.os.SystemClock.sleep(50)
        assertNotNull("Enabled accessibility service did not bind", RemotePhoneInputService.active)
        val id = "emulator-input-test"
        val pointers = AtomicInteger(0)
        val request = RemoteDesktopCapture.Request(id, "Synthetic desktop", { _, _ -> }, {}, {})
        fun send(json: String) = RemotePhoneInput.receive(id, json.toByteArray())
        fun await(condition: () -> Boolean) {
            val deadline = android.os.SystemClock.uptimeMillis() + 5000
            while (!condition() && android.os.SystemClock.uptimeMillis() < deadline) {
                instrumentation.waitForIdleSync()
                android.os.SystemClock.sleep(30)
            }
            assertTrue(condition())
        }
        ActivityScenario.launch(RemoteEditorTestActivity::class.java).use { scenario ->
            lateinit var editor: EditText
            scenario.onActivity { activity ->
                editor = activity.findViewById<EditText>(android.R.id.edit).apply {
                    setSingleLine(false)
                    setOnTouchListener { _, event ->
                        if (event.actionMasked != MotionEvent.ACTION_CANCEL) pointers.updateAndGet { maxOf(it, event.pointerCount) }
                        false
                    }
                }
                editor.requestFocus()
                activity.getSystemService(InputMethodManager::class.java).showSoftInput(editor, InputMethodManager.SHOW_IMPLICIT)
            }
            try {
                await { var ready = false; scenario.onActivity {
                    it.getSystemService(InputMethodManager::class.java).showSoftInput(editor, InputMethodManager.SHOW_IMPLICIT)
                    ready = RemoteKeyboard.available()
                }; ready }
                assertFalse(context.getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked)
                assertNotNull(RemoteDesktopCapture.register(context, request))
                assertTrue(RemoteDesktopCapture.approve(id, Intent(), control = true))
                assertNotNull(RemoteDesktopCapture.claim(id))
                RemoteDesktopCapture.connected(id)
                instrumentation.runOnMainSync { send("""{"action":"text","text":"Hello 😀"}""") }
                var text = ""
                await { scenario.onActivity { text = editor.text.toString() }; text == "Hello 😀" }
                instrumentation.runOnMainSync { send("""{"action":"key","key":"a","ctrl":true}""") }
                await { var selected = false; scenario.onActivity { selected = editor.selectionStart == 0 && editor.selectionEnd == editor.length() }; selected }
                instrumentation.runOnMainSync { send("""{"action":"text","text":"Replacement"}""") }
                await { scenario.onActivity { text = editor.text.toString() }; text == "Replacement" }
                instrumentation.runOnMainSync { send("""{"action":"pinch","x":0.5,"y":0.3,"scale":2}""") }
                await { pointers.get() == 2 }
                RemoteDesktopCapture.revokeInput(id)
                instrumentation.runOnMainSync { send("""{"action":"text","text":"Denied"}""") }
                instrumentation.waitForIdleSync()
                scenario.onActivity { assertEquals("Replacement", editor.text.toString()) }
            } finally { RemoteDesktopCapture.finish(id, "closed") }
        }
    }
}
