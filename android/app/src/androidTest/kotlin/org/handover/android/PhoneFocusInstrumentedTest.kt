package org.handover.android

import android.app.NotificationManager
import android.content.Context
import android.os.Build
import android.os.ParcelFileDescriptor
import android.service.notification.Condition
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Test

class PhoneFocusInstrumentedTest {
    @Test
    @androidx.test.filters.SdkSuppress(minSdkVersion = 35)
    fun togglesOnlyOwnRule() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        assumeTrue(Build.HARDWARE in setOf("ranchu", "goldfish") && context.packageName.endsWith(".dev"))
        val manager = context.getSystemService(NotificationManager::class.java)
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun access(command: String) {
            ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(
                "cmd notification $command ${context.packageName}")).bufferedReader().use { it.readText() }
        }
        val previous = manager.isNotificationPolicyAccessGranted
        val focus = PhoneFocus(context)
        var created = false
        try {
            if (!previous) access("allow_dnd")
            check(manager.isNotificationPolicyAccessGranted)
            assumeTrue(focus.rule() == null)
            val before = manager.automaticZenRules.keys
            created = true
            focus.set(true)
            val id = requireNotNull(focus.rule()).key
            assertEquals(Condition.STATE_TRUE, manager.getAutomaticZenRuleState(id))
            focus.set(false)
            assertEquals(Condition.STATE_FALSE, manager.getAutomaticZenRuleState(id))
            assertEquals(before + id, manager.automaticZenRules.keys)
        } finally {
            if (created) focus.rule()?.let { manager.removeAutomaticZenRule(it.key) }
            if (!previous) access("disallow_dnd")
        }
    }
}
