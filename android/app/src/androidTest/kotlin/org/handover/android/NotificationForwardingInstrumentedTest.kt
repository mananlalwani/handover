package org.handover.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.os.Process
import android.os.UserHandle
import android.service.notification.StatusBarNotification
import androidx.test.core.app.ApplicationProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.ImageView
import android.widget.EditText
import android.widget.Switch
import android.widget.TextView
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class NotificationForwardingInstrumentedTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    private fun awaitCondition(description: String, condition: () -> Boolean) {
        val deadline = android.os.SystemClock.elapsedRealtime() + 10_000
        while (!condition()) {
            check(android.os.SystemClock.elapsedRealtime() < deadline) { description }
            Thread.sleep(25)
        }
    }

    private fun views(root: View): Sequence<View> = sequence {
        yield(root)
        if (root is ViewGroup) for (index in 0 until root.childCount) yieldAll(views(root.getChildAt(index)))
    }

    @Test
    fun phonePickerRemovesForwardedStateButKeepsThePhoneNotification() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        fun shell(command: String) {
            instrumentation.uiAutomation.executeShellCommand(command).use {
                java.io.FileInputStream(it.fileDescriptor).use { stream -> stream.readBytes() }
            }
        }
        val settings = NotificationForwarding(context)
        val previous = settings.isAllowed(context.packageName)
        val listenerEnabled = HandoverNotificationService.isEnabled(context)
        val manager = context.getSystemService(NotificationManager::class.java)
        val channel = "forwarding_fixture"
        val tag = "forwarding_fixture"
        shell("pm grant ${context.packageName} android.permission.POST_NOTIFICATIONS")
        shell("cmd notification allow_listener ${context.packageName}/org.handover.android.HandoverNotificationService")
        manager.createNotificationChannel(NotificationChannel(channel, "Forwarding test", NotificationManager.IMPORTANCE_LOW))
        try {
            settings.setAllowed(context.packageName, true)
            manager.notify(tag, 173, Notification.Builder(context, channel)
                .setSmallIcon(android.R.drawable.stat_notify_chat).setContentTitle("Forwarding test")
                .setContentText("Current phone notification").build())
            awaitCondition("Listener should expose the posted fixture") {
                HandoverNotificationService.snapshotFor(context).second.any { it.title == "Forwarding test" }
            }
            val key = manager.activeNotifications.first { it.tag == tag }.key
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                fun clickMenu(activity: MainActivity, label: String) {
                    val title = views(activity.window.decorView).filterIsInstance<TextView>()
                        .firstOrNull { it.isShown && it.text.toString() == label }
                        ?: views(activity.window.decorView).filterIsInstance<TextView>()
                            .first { it.text.toString() == label }
                    var target: View? = title
                    while (target != null && !target.isClickable) target = target.parent as? View
                    requireNotNull(target) { "No clickable ancestor for $label" }.performClick()
                }
                fun openPicker() {
                    scenario.onActivity { activity ->
                        if (views(activity.window.decorView).filterIsInstance<EditText>()
                                .none { it.hint?.toString() == "Search apps" }) {
                            clickMenu(activity, "Phone sharing")
                            clickMenu(activity, "Notifications")
                        }
                        views(activity.window.decorView).filterIsInstance<EditText>()
                            .first { it.hint?.toString() == "Search apps" }.setText(context.packageName)
                    }
                }
                fun pickerSwitch(activity: MainActivity): Switch? =
                    views(activity.window.decorView).filterIsInstance<Switch>()
                        .firstOrNull { it.tag == context.packageName }
                fun pickerLoaded(): Boolean {
                    var loaded = false
                    scenario.onActivity { loaded = pickerSwitch(it) != null }
                    return loaded
                }
                openPicker()
                awaitCondition("Picker should load the posting app") { pickerLoaded() }
                scenario.onActivity { pickerSwitch(it)!!.performClick() }
                assertFalse(NotificationForwarding(context).isAllowed(context.packageName))
                assertFalse(HandoverNotificationService.snapshotFor(context).second.any { it.key == key })
                assertTrue("The notification stays on the phone", manager.activeNotifications.any { it.key == key })
                assertFalse("A stale desktop dismissal must be rejected", HandoverNotificationService.dismiss(key))
                assertTrue(manager.activeNotifications.any { it.key == key })
                scenario.recreate()
                openPicker()
                awaitCondition("Picker should reload the saved choice") { pickerLoaded() }
                scenario.onActivity { assertFalse(pickerSwitch(it)!!.isChecked) }
                scenario.onActivity { pickerSwitch(it)!!.performClick() }
                assertTrue(HandoverNotificationService.snapshotFor(context).second.any { it.key == key })
                assertTrue(HandoverNotificationService.dismiss(key))
                awaitCondition("Explicit allowed dismissal should reach Android") {
                    manager.activeNotifications.none { it.key == key }
                }
            }
        } finally {
            settings.setAllowed(context.packageName, previous)
            manager.cancel(tag, 173)
            manager.deleteNotificationChannel(channel)
            if (!listenerEnabled) shell("cmd notification disallow_listener ${context.packageName}/org.handover.android.HandoverNotificationService")
        }
    }

    @Test
    fun pickerReusesUnchangedIconsAndInvalidatesUpdatedPackages() {
        val settings = NotificationForwarding(context)
        val apps = settings.apps()
        val current = apps.single { it.packageName == context.packageName }
        val reopened = settings.apps(apps).single { it.packageName == context.packageName }
        assertTrue(current === reopened)
        val obsolete = current.copy(source = "old install")
        val refreshed = settings.apps(listOf(obsolete)).single { it.packageName == context.packageName }
        assertFalse(refreshed === obsolete)
        assertEquals(current.source, refreshed.source)
        assertEquals(current.label, refreshed.label)
    }

    @Test
    fun bulkChoicesApplyToAllAppsWhileSearchingAndSurviveReload() {
        val preferences = context.getSharedPreferences("notification_forwarding", Context.MODE_PRIVATE)
        val previous = preferences.getStringSet("blocked_packages", emptySet()).orEmpty().toSet()
        val settings = NotificationForwarding(context)
        val apps = settings.apps()
        assertTrue("Fixture needs several apps to test filtered bulk changes", apps.size > 1)
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                fun clickMenu(activity: MainActivity, label: String) {
                    val title = views(activity.window.decorView).filterIsInstance<TextView>()
                        .firstOrNull { it.isShown && it.text.toString() == label }
                        ?: views(activity.window.decorView).filterIsInstance<TextView>()
                            .first { it.text.toString() == label }
                    var target: View? = title
                    while (target != null && !target.isClickable) target = target.parent as? View
                    requireNotNull(target) { "No clickable ancestor for $label" }.performClick()
                }
                fun openPicker() {
                    scenario.onActivity { activity ->
                        if (views(activity.window.decorView).filterIsInstance<EditText>()
                                .none { it.hint?.toString() == "Search apps" }) {
                            clickMenu(activity, "Phone sharing")
                            clickMenu(activity, "Notifications")
                        }
                        views(activity.window.decorView).filterIsInstance<EditText>()
                            .first { it.hint?.toString() == "Search apps" }.setText(context.packageName)
                    }
                    awaitCondition("Picker should load the app row") {
                        var loaded = false
                        scenario.onActivity { activity ->
                            loaded = views(activity.window.decorView).filterIsInstance<Switch>()
                                .any { it.tag == context.packageName }
                        }
                        loaded
                    }
                }
                fun click(label: String) {
                    scenario.onActivity { activity ->
                        views(activity.window.decorView).filterIsInstance<Button>()
                            .first { it.text.toString() == label }.performClick()
                    }
                }
                openPicker()
                var detached = false
                scenario.onActivity { activity ->
                    val toggle = views(activity.window.decorView).filterIsInstance<Switch>()
                        .first { it.tag == context.packageName }
                    val row = toggle.parent as View
                    row.addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
                        override fun onViewAttachedToWindow(v: View) = Unit
                        override fun onViewDetachedFromWindow(v: View) { detached = true }
                    })
                    views(activity.window.decorView).filterIsInstance<EditText>()
                        .first { it.hint.toString() == "Search apps" }.setText(context.packageName.uppercase())
                    assertNotNull(views(row).filterIsInstance<ImageView>().single().drawable)
                    val label = views(row).filterIsInstance<TextView>().first { it.text.toString() == context.applicationInfo.loadLabel(context.packageManager).toString() }
                    val packageLabel = views(row).filterIsInstance<TextView>()
                        .first { it.text.toString() == context.packageName }
                    assertTrue(label.textSize > packageLabel.textSize)
                    assertTrue(label.typeface.isBold)
                }
                click("Block all")
                scenario.onActivity { activity ->
                    assertFalse("Equivalent searches and bulk updates keep the row attached", detached)
                    assertFalse(views(activity.window.decorView).filterIsInstance<Switch>()
                        .first { it.tag == context.packageName }.isChecked)
                }
                assertTrue("Bulk block includes apps outside the search", apps.all { !settings.isAllowed(it.packageName) })
                assertTrue("Future apps keep the documented default", settings.isAllowed("org.handover.uninstalled.fixture"))
                scenario.recreate()
                openPicker()
                scenario.onActivity { activity ->
                    assertFalse(views(activity.window.decorView).filterIsInstance<Switch>()
                        .first { it.tag == context.packageName }.isChecked)
                }
                click("Allow all")
                assertTrue(apps.all { NotificationForwarding(context).isAllowed(it.packageName) })
                scenario.onActivity { activity ->
                    val toggle = views(activity.window.decorView).filterIsInstance<Switch>()
                        .first { it.tag == context.packageName }
                    (toggle.parent as View).performClick()
                    assertFalse("The full row toggles forwarding", toggle.isChecked)
                }
                assertFalse(settings.isAllowed(context.packageName))
            }
        } finally {
            preferences.edit().putStringSet("blocked_packages", previous).commit()
            HandoverNotificationService.requestSync(context)
        }
    }

    @Test
    fun appChoiceFiltersBothNewAndUpdatedNotificationsAndSurvivesReload() {
        val settings = NotificationForwarding(context)
        val packageName = context.packageName
        val previous = settings.isAllowed(packageName)
        val notification = Notification.Builder(context, "fixture")
            .setSmallIcon(android.R.drawable.stat_notify_chat)
            .setContentTitle("Battery monitor")
            .setContentText("Battery at 81%")
            .build()
        val posted = StatusBarNotification(packageName, packageName, 42, "filter-fixture",
            Process.myUid(), Process.myPid(), 0, notification, UserHandle.getUserHandleForUid(Process.myUid()), 1L)
        try {
            settings.setAllowed(packageName, true)
            assertNotNull(HandoverNotificationService.snapshot(context, posted))
            settings.setAllowed(packageName, false)
            assertFalse(NotificationForwarding(context).isAllowed(packageName))
            assertNull("Opted-out app must not forward its current content",
                HandoverNotificationService.snapshot(context, posted))
            notification.extras.putCharSequence(Notification.EXTRA_TEXT, "Battery at 82%")
            assertNull("An update from the same opted-out app must stay blocked",
                HandoverNotificationService.snapshot(context, posted))
            assertTrue("Unrelated apps keep forwarding by default", settings.isAllowed("org.example.other"))
            settings.setAllowed(packageName, true)
            assertEquals("Battery at 82%", HandoverNotificationService.snapshot(context, posted)?.body)
        } finally {
            settings.setAllowed(packageName, previous)
        }
    }

    @Test
    @androidx.test.filters.SdkSuppress(minSdkVersion = 31)
    fun reviewRequiresCurrentActivityIntent() {
        val pkg = context.packageName
        val target = android.app.PendingIntent.getActivity(context, 148,
            android.content.Intent(context, MainActivity::class.java), android.app.PendingIntent.FLAG_IMMUTABLE)
        fun fixture(time: Long, intent: android.app.PendingIntent?, visibility: Int = Notification.VISIBILITY_PRIVATE) =
            StatusBarNotification(pkg, pkg, 145, "open", Process.myUid(), Process.myPid(), 0,
                Notification.Builder(context, "fixture").setContentIntent(intent).setVisibility(visibility).build(),
                UserHandle.getUserHandleForUid(Process.myUid()), time)
        val first = fixture(1, target)
        val id = requireNotNull(NotificationOpens.action(first)).id
        try {
            assertEquals(target, NotificationOpens.resolve(first, id))
            assertNull(NotificationOpens.resolve(fixture(2, target), id))
            assertNull(NotificationOpens.action(fixture(3, null)))
            assertNull(NotificationOpens.action(fixture(4, target, Notification.VISIBILITY_SECRET)))
            val broadcast = android.app.PendingIntent.getBroadcast(context, 148,
                android.content.Intent("test").setPackage(pkg), android.app.PendingIntent.FLAG_IMMUTABLE)
            assertNull(NotificationOpens.action(fixture(5, broadcast)))
            broadcast.cancel()
            NotificationOpens.remove(first.key)
            assertNull(NotificationOpens.resolve(first, id))
        } finally {
            NotificationOpens.remove(first.key)
            target.cancel()
        }
    }

    @Test
    @androidx.test.filters.SdkSuppress(minSdkVersion = 31)
    fun onlyRemotelyUsableActionsAreAdvertisedWithTheirOriginalIndices() {
        val intent = android.app.PendingIntent.getActivity(context, 0,
            android.content.Intent(context, MainActivity::class.java), android.app.PendingIntent.FLAG_IMMUTABLE)
        val icon = android.graphics.drawable.Icon.createWithResource(context, android.R.drawable.ic_menu_send)
        val protected = Notification.Action.Builder(icon, "Protected reply", intent)
            .addRemoteInput(android.app.RemoteInput.Builder("reply").build())
            .setAuthenticationRequired(true).build()
        val plain = Notification.Action.Builder(icon, "Mark read", intent).build()
        val notification = Notification.Builder(context, "fixture")
            .setSmallIcon(android.R.drawable.stat_notify_chat).addAction(protected).addAction(plain).build()
        val pkg = context.packageName
        val posted = StatusBarNotification(pkg, pkg, 43, "action-fixture",
            Process.myUid(), Process.myPid(), 0, notification, UserHandle.getUserHandleForUid(Process.myUid()), 1L)
        val settings = NotificationForwarding(context)
        val previous = settings.isAllowed(pkg)
        try {
            settings.setAllowed(pkg, true)
            val forwarded = requireNotNull(HandoverNotificationService.snapshot(context, posted))
            val action = forwarded.actions.single()
            assertEquals("Mark read", action.label)
            assertEquals(forwarded.actions, requireNotNull(HandoverNotificationService.snapshot(context, posted)).actions)
            assertEquals(intent, NotificationOpens.resolveAction(posted, action.id))
            assertNull(NotificationOpens.resolveAction(posted, "1"))
            val replacement = Notification.Action.Builder(icon, "Delete", intent).build()
            notification.actions = arrayOf(protected, replacement)
            assertNull(NotificationOpens.resolveAction(posted, action.id))
            val updated = requireNotNull(HandoverNotificationService.snapshot(context, posted))
            assertFalse(action.id == updated.actions.single().id)
            assertNull(NotificationOpens.resolveAction(posted, action.id))
            NotificationOpens.remove(posted.key)
            assertNull(NotificationOpens.resolveAction(posted, updated.actions.single().id))
            assertFalse(forwarded.replySupported)
        } finally {
            settings.setAllowed(pkg, previous)
        }
    }

    @Test
    @androidx.test.filters.SdkSuppress(minSdkVersion = 33)
    fun notificationActionsRecheckKeyguardWhenInvoked() {
        val keyguard = context.getSystemService(android.app.KeyguardManager::class.java)
        org.junit.Assume.assumeTrue(android.os.Build.HARDWARE in setOf("ranchu", "goldfish") && !keyguard.isDeviceSecure)
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun shell(command: String) = android.os.ParcelFileDescriptor.AutoCloseInputStream(
            automation.executeShellCommand(command),
        ).bufferedReader().use { it.readText().trim() }

        val manager = context.getSystemService(NotificationManager::class.java)
        val settings = NotificationForwarding(context)
        val pkg = context.packageName
        val previous = settings.isAllowed(pkg)
        val listenerEnabled = HandoverNotificationService.isEnabled(context)
        val disabled = shell("locksettings get-disabled")
        check(disabled in setOf("true", "false"))
        val channel = "keyguard_fixture"
        val intent = android.app.PendingIntent.getBroadcast(context, 172,
            android.content.Intent("org.handover.android.TEST_REPLY").setPackage(pkg),
            android.app.PendingIntent.FLAG_MUTABLE)
        val icon = android.graphics.drawable.Icon.createWithResource(context, android.R.drawable.ic_menu_send)
        val action = Notification.Action.Builder(icon, "Reply", intent)
            .addRemoteInput(android.app.RemoteInput.Builder("reply").build()).build()
        val protected = Notification.Action.Builder(icon, "Private", intent)
            .setAuthenticationRequired(true).build()
        try {
            shell("locksettings set-disabled false")
            shell("pm grant $pkg android.permission.POST_NOTIFICATIONS")
            shell("cmd notification allow_listener $pkg/org.handover.android.HandoverNotificationService")
            settings.setAllowed(pkg, true)
            manager.createNotificationChannel(NotificationChannel(channel, "Keyguard test", NotificationManager.IMPORTANCE_LOW))
            manager.notify(channel, 172, Notification.Builder(context, channel)
                .setSmallIcon(android.R.drawable.stat_notify_chat).setContentTitle(channel)
                .addAction(protected).addAction(action).build())
            fun snapshot() = HandoverNotificationService.snapshotFor(context).second.firstOrNull { it.title == channel }
            awaitCondition("Listener should expose the reply fixture") { snapshot() != null }
            val posted = requireNotNull(snapshot())
            val reply = posted.actions.single()
            assertEquals("Reply", reply.label)
            assertTrue(posted.replySupported)
            assertFalse(HandoverNotificationService.invokeAction(posted.key, "0"))
            assertTrue(HandoverNotificationService.invokeAction(posted.key, reply.id))
            assertTrue(HandoverNotificationService.reply(posted.key, "before lock"))

            shell("input keyevent KEYCODE_SLEEP")
            awaitCondition("Emulator did not lock") { keyguard.isKeyguardLocked }
            // A delayed onNotificationPosted can invalidate the first snapshot's IDs.
            // Exercise the current action so a stale ID alone cannot satisfy this check.
            val locked = requireNotNull(snapshot())
            assertEquals(posted.key, locked.key)
            val lockedReply = locked.actions.single()
            assertEquals("Reply", lockedReply.label)
            assertFalse(HandoverNotificationService.invokeAction(locked.key, lockedReply.id))
            assertFalse(HandoverNotificationService.invokeAction(posted.key, reply.id))
            assertFalse(HandoverNotificationService.reply(posted.key, "while locked"))

            shell("input keyevent KEYCODE_WAKEUP")
            shell("wm dismiss-keyguard")
            awaitCondition("Emulator did not unlock") { !keyguard.isKeyguardLocked }
            assertTrue(HandoverNotificationService.invokeAction(locked.key, lockedReply.id))
            assertTrue(HandoverNotificationService.reply(posted.key, "after unlock"))
        } finally {
            shell("input keyevent KEYCODE_WAKEUP")
            shell("wm dismiss-keyguard")
            shell("locksettings set-disabled $disabled")
            manager.cancel(channel, 172)
            manager.deleteNotificationChannel(channel)
            intent.cancel()
            settings.setAllowed(pkg, previous)
            if (!listenerEnabled) shell("cmd notification disallow_listener $pkg/org.handover.android.HandoverNotificationService")
        }
    }
}
