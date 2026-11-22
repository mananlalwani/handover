package org.handover.android

import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.TextView
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class PairingActivityInstrumentedTest {
    private fun views(root: View): Sequence<View> = sequence {
        yield(root)
        if (root is ViewGroup) for (index in 0 until root.childCount) yieldAll(views(root.getChildAt(index)))
    }

    @Test fun pairingUsesTheAppNavigationAndShowsDiscoveryAndScanTogether() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        ActivityScenario.launch(PairingActivity::class.java).use { scenario ->
            instrumentation.waitForIdleSync()
            scenario.onActivity { activity ->
                val children = views(activity.window.decorView).toList()
                assertTrue(children.filterIsInstance<TextView>().any { it.text.toString() == "Nearby computers" })
                val scan = children.filterIsInstance<Button>().single { it.text.toString() == "Scan QR code" }
                assertTrue(scan.isShown)
                assertFalse(scan.isAllCaps)
                assertEquals(android.graphics.Color.WHITE, scan.currentTextColor)
                assertTrue(children.any { it.contentDescription == "Back to Handover" })
            }
            // A private fixture for visual inspection, never user data or a paired account.
            val bitmap = instrumentation.uiAutomation.takeScreenshot()
            java.io.File(instrumentation.targetContext.cacheDir, "pairing-ui-fixture.png").outputStream().use {
                bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
            }
            bitmap.recycle()
            scenario.onActivity { activity ->
                views(activity.window.decorView).first { it.contentDescription == "Back to Handover" }.performClick()
                assertTrue(activity.isFinishing)
            }
        }
    }
}
