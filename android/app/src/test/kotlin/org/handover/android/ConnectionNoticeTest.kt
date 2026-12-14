package org.handover.android

import org.junit.Assert.assertEquals
import org.junit.Test

class ConnectionNoticeTest {
    @Test
    fun ignoresRedundantUpdatesAndPreservesPlaybackTransitions() {
        val notice = ConnectionNotice()
        val titles = mutableListOf<String>()
        fun update(active: Boolean, state: String?) = notice.update(active, state) { titles.add(it) }

        update(false, null)
        update(false, "reconnecting")
        update(true, null)
        update(true, "playing")
        update(true, "suspended")
        update(true, "reconnecting")
        update(true, "reconnecting")
        update(true, "playing")
        update(false, "playing")
        update(false, null)

        assertEquals(listOf(
            "Handover is ready", "Playing laptop audio", "Laptop audio interrupted",
            "Reconnecting laptop audio", "Playing laptop audio", "Handover is ready",
        ), titles)
    }
}
