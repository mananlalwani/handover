package org.handover.android

import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MainActivityNavigationInstrumentedTest {
    @org.junit.Before
    fun clearUpdatePromptForNavigationFixture() {
        AppUpdater.clearReconnectNeeded(androidx.test.core.app.ApplicationProvider.getApplicationContext())
    }

    private fun views(root: View): Sequence<View> = sequence {
        yield(root)
        if (root is ViewGroup) for (index in 0 until root.childCount) yieldAll(views(root.getChildAt(index)))
    }

    private fun clickableRow(root: View, label: String): View {
        val entry = views(root).filterIsInstance<TextView>()
            .firstOrNull { it.isShown && it.text.toString() == label }
            ?: views(root).filterIsInstance<TextView>().first { it.text.toString() == label }
        var target: View? = entry
        while (target != null && !target.isClickable) target = target.parent as? View
        return requireNotNull(target) { "No clickable ancestor for $label" }
    }

    @Test
    fun sharingToolsUseFeatureNavigationAndScrollableControls() {
        fun <T : android.app.Activity> checkPage(type: Class<T>, title: String, action: String) {
            ActivityScenario.launch(type).use { scenario ->
                scenario.onActivity { activity ->
                    val content = views(activity.window.decorView).filterIsInstance<android.widget.ScrollView>().single()
                    val labels = views(content).filterIsInstance<TextView>().toList()
                    val heading = labels.single { it.text == title }
                    assertTrue(androidx.core.view.ViewCompat.isAccessibilityHeading(heading))
                    assertEquals(activity.palette.onSurface, heading.currentTextColor)
                    val button = labels.single { it.text == action }
                    assertTrue(button.minimumHeight >= activity.dp(48))
                    labels.single { it.contentDescription == "Back to Handover" }.performClick()
                    assertTrue(activity.isFinishing)
                }
            }
        }
        checkPage(MicrophoneActivity::class.java, "Phone microphone", "Start microphone")
        checkPage(WebcamActivity::class.java, "Phone webcam", "Start webcam")
        checkPage(GuestActivity::class.java, "Send to guest", "Scan guest invitation")
    }

    @Test
    fun laptopAudioKeepsControlsUntilTheSnapshotChanges() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.showPage(activity.buildLaptopAudioPage())
                val host = activity.laptopAudioControls
                val snapshot = org.json.JSONObject().put("revision", 1)
                activity.refreshLaptopAudioControls(snapshot)
                val original = host.getChildAt(0)
                activity.refreshLaptopAudioControls(snapshot)
                assertTrue(original === host.getChildAt(0))

                // A different laptop can report the same revision.
                activity.refreshLaptopAudioControls(org.json.JSONObject().put("revision", 1))
                assertTrue(original !== host.getChildAt(0))
                activity.refreshLaptopAudioControls(null)
                assertTrue(views(host).filterIsInstance<TextView>().any {
                    it.text.startsWith("Routing controls unavailable")
                })
            }
        }
    }

    @Test
    fun pdfFallbackKeepsTheSameDocumentWhenTheReaderIgnoresThePage() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val prefs = context.getSharedPreferences("handover_native_peers", android.content.Context.MODE_PRIVATE)
        val previous = prefs.getString(NativeTransport.PIN_KEY, null)
        val requests = mutableListOf<String>()
        val monitor = object : android.app.Instrumentation.ActivityMonitor() {
            override fun onStartActivity(intent: android.content.Intent): android.app.Instrumentation.ActivityResult? {
                if (intent.action != android.content.Intent.ACTION_VIEW) return null
                requests.add(intent.dataString.orEmpty())
                return android.app.Instrumentation.ActivityResult(android.app.Activity.RESULT_CANCELED, null)
            }
        }
        instrumentation.addMonitor(monitor)
        try {
            val document = "https://example.org/a%20b.pdf?query=x%26y"
            prefs.edit().putString(NativeTransport.PIN_KEY, "pdf-test").commit()
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    ContinuePage.receive(context, "pdf-test", "$document#page=7&zoom=90", "PDF · page 7")
                    activity.refreshStatus()
                    fun click(label: String) {
                        views(activity.pageHost).filterIsInstance<TextView>()
                            .first { it.isShown && it.text.toString() == label }.performClick()
                    }
                    click("Open at requested page")
                    assertEquals(listOf("$document#page=7&zoom=90"), requests)
                    click("Open without page number")
                    assertEquals(listOf("$document#page=7&zoom=90", "$document#zoom=90"), requests)
                    assertEquals(null, ContinuePage.current(context))
                }
            }
        } finally {
            instrumentation.removeMonitor(monitor)
            ContinuePage.clear(context)
            prefs.edit().putString(NativeTransport.PIN_KEY, previous).commit()
        }
    }

    @Test
    fun toolSearchMatchesDescriptionsAndOnlyBuildsSelectedPages() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                assertEquals(setOf("home"), activity.pagesByKey.keys)
                val home = activity.pageHost
                val search = views(home).filterIsInstance<android.widget.SearchView>().single()
                search.setQuery(" CAMERA ", false)
                assertTrue(clickableRow(home, "Phone webcam").isShown)
                assertTrue(!clickableRow(home, "Phone microphone").isShown)
                search.setQuery("nothing matches", false)
                assertTrue(views(home).filterIsInstance<TextView>().any { it.isShown && it.text.startsWith("No matching tools") })
                search.setQuery("storage", false)
                val files = clickableRow(home, "Files, power & commands")
                assertTrue(files.isShown)
                files.performClick()
                assertEquals(setOf("home", "feature:Files & commands"), activity.pagesByKey.keys)
                views(home).first { it.contentDescription == "Back to Handover" }.performClick()
                search.setQuery("", false)
                assertTrue(clickableRow(home, "Phone sharing").isShown)
                assertTrue(clickableRow(home, "Settings").isShown)
            }
        }
    }

    @Test
    fun phoneScreenShowsRequestsWhileOpenAndRemovesThemOnDecline() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val request = RemoteDesktopCapture.Request("screen-home", "Test desktop", { _, _ -> }, {}, {})
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            try {
                scenario.onActivity { activity ->
                    clickableRow(activity.pageHost, "Phone sharing").performClick()
                    clickableRow(activity.pageHost, "Phone screen").performClick()
                    val labels = views(activity.pageHost).filterIsInstance<TextView>().map { it.text.toString() }.toList()
                    assertTrue("Accessibility settings" in labels && "Select keyboard" in labels)
                    assertTrue("Review request" !in labels)
                    checkNotNull(RemoteDesktopCapture.register(activity, request))
                }
                instrumentation.waitForIdleSync()
                scenario.onActivity { activity ->
                    val controls = views(activity.pageHost).filterIsInstance<TextView>()
                    assertTrue(controls.any { it.text == "Review request" && it.isShown })
                    views(activity.pageHost).first { it.contentDescription == "Back to Handover" }.performClick()
                    assertTrue(views(activity.pageHost).filterIsInstance<TextView>().any {
                        it.text == "Review screen sharing request" && it.isShown
                    })
                    clickableRow(activity.pageHost, "Phone sharing").performClick()
                    clickableRow(activity.pageHost, "Phone screen").performClick()
                    views(activity.pageHost).filterIsInstance<TextView>().single { it.text == "Decline" }.performClick()
                }
                instrumentation.waitForIdleSync()
                scenario.onActivity { activity ->
                    assertTrue(RemoteDesktopCapture.currentId() == null)
                    assertTrue(views(activity.pageHost).filterIsInstance<TextView>().none { it.text == "Review request" })
                }
            } finally {
                RemoteDesktopCapture.finish(request.sessionId, "closed")
            }
        }
    }

    @Test
    fun everyHomeDestinationOpensAndReturnsWithoutLosingHomePosition() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity -> activity.pageScroll!!.scrollTo(0, 300) }
            instrumentation.waitForIdleSync()
            var homePosition = 0
            scenario.onActivity { activity ->
                homePosition = activity.pageScroll!!.scrollY
                assertTrue(homePosition > 0)
            }
            val categories = listOf(
                "Phone sharing" to listOf(
                    "Notifications" to "Notifications",
                    "Contacts" to "Contacts",
                    "Phone apps" to "Phone apps",
                    "Phone screen" to "Phone screen",
                    "Activity" to "Activity",
                ),
                "Control your laptop" to listOf(
                    "Remote desktop" to "Remote desktop",
                    "Presentation" to "Presentation remote",
                    "Files, power & commands" to "Files & commands",
                    "Laptop audio" to "Laptop audio",
                    "System volume" to "System volume",
                ),
                "Settings" to listOf(
                    "Connection" to "Connection",
                    "Permissions" to "Permissions",
                    "Updates" to "Updates",
                    "Diagnostics" to "Diagnostics",
                ),
            )
            categories.forEach { (category, destinations) ->
                destinations.forEach { (label, title) ->
                    scenario.onActivity { activity ->
                        clickableRow(activity.pageHost, category).performClick()
                        clickableRow(activity.pageHost, label).performClick()
                    }
                    instrumentation.waitForIdleSync()
                    scenario.onActivity { activity ->
                        assertEquals("$label starts at the top", 0, activity.pageScroll!!.scrollY)
                        assertTrue("$label opens its page", views(activity.pageHost).filterIsInstance<TextView>()
                            .any { it.text.toString() == title && androidx.core.view.ViewCompat.isAccessibilityHeading(it) })
                        views(activity.pageHost).first { it.contentDescription == "Back to Handover" }.performClick()
                    }
                    instrumentation.waitForIdleSync()
                    scenario.onActivity { activity ->
                        assertEquals("$label returns to the previous home position", homePosition, activity.pageScroll!!.scrollY)
                    }
                }
            }
        }
    }

    @Test
    fun recreationRestoresTheSelectedPageAndItsScrollPosition() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                clickableRow(activity.pageHost, "Settings").performClick()
                clickableRow(activity.pageHost, "Permissions").performClick()
            }
            instrumentation.waitForIdleSync()
            scenario.onActivity { activity -> activity.pageScroll!!.scrollTo(0, 240) }
            instrumentation.waitForIdleSync()
            var priorScroll = 0
            scenario.onActivity { activity ->
                assertTrue(views(activity.pageHost).filterIsInstance<TextView>()
                    .any { it.text.toString() == "Permissions" && androidx.core.view.ViewCompat.isAccessibilityHeading(it) })
                priorScroll = activity.pageScroll!!.scrollY
                assertTrue("The selected page has scrollable content", priorScroll > 0)
            }

            scenario.recreate()
            instrumentation.waitForIdleSync()
            scenario.onActivity { activity ->
                assertTrue(views(activity.pageHost).filterIsInstance<TextView>()
                    .any { it.text.toString() == "Permissions" && androidx.core.view.ViewCompat.isAccessibilityHeading(it) })
                assertEquals(priorScroll, activity.pageScroll!!.scrollY)
            }
        }
    }

    @Test
    @androidx.test.filters.SdkSuppress(minSdkVersion = 30)
    fun leavingNotificationSearchClosesTheKeyboard() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                clickableRow(activity.pageHost, "Phone sharing").performClick()
                clickableRow(activity.pageHost, "Notifications").performClick()
            }
            instrumentation.waitForIdleSync()
            val focusDeadline = android.os.SystemClock.elapsedRealtime() + 5_000
            while (true) {
                var focused = false
                scenario.onActivity { focused = it.hasWindowFocus() }
                if (focused) break
                check(android.os.SystemClock.elapsedRealtime() < focusDeadline) { "Activity should have window focus" }
                Thread.sleep(25)
            }
            scenario.onActivity { activity ->
                val search = views(activity.pageHost).filterIsInstance<android.widget.EditText>().single()
                search.requestFocus()
                androidx.core.view.WindowCompat.getInsetsController(activity.window, search)
                    .show(androidx.core.view.WindowInsetsCompat.Type.ime())
            }
            fun awaitKeyboard(visible: Boolean) {
                val deadline = android.os.SystemClock.elapsedRealtime() + 5_000
                while (true) {
                    var actual = false
                    scenario.onActivity { activity ->
                        actual = activity.window.decorView.rootWindowInsets
                            ?.isVisible(android.view.WindowInsets.Type.ime()) == true
                    }
                    if (actual == visible) return
                    check(android.os.SystemClock.elapsedRealtime() < deadline) { "Keyboard visibility should become $visible" }
                    Thread.sleep(25)
                }
            }
            awaitKeyboard(true)
            instrumentation.waitForIdleSync()
            scenario.onActivity { activity ->
                val search = views(activity.pageHost).filterIsInstance<android.widget.EditText>().single()
                val bounds = android.graphics.Rect()
                assertTrue("Search stays visible with the keyboard open", search.getGlobalVisibleRect(bounds))
                val keyboard = activity.window.decorView.rootWindowInsets.getInsets(android.view.WindowInsets.Type.ime())
                assertTrue("Search stays above the keyboard", bounds.bottom <= activity.window.decorView.height - keyboard.bottom)
            }
            scenario.onActivity { activity ->
                views(activity.pageHost).first { it.contentDescription == "Back to Handover" }.performClick()
            }
            awaitKeyboard(false)
        }
    }

}
