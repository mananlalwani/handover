package org.handover.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GuestReceiverTest {
    @Test fun invitationRequiresPrivateAddressAndExactPin() {
        val invite = "handover-guest-v1:192.168.1.12:41000:${"a".repeat(64)}:${"b".repeat(32)}"
        assertEquals(41000, GuestReceiver.parse(invite).port)
        for (bad in listOf("example.org", "1.1.1.1", "127.0.0.1", "192.168.1.256")) {
            assertTrue(runCatching { GuestReceiver.parse(invite.replace("192.168.1.12", bad)) }.isFailure)
        }
        assertTrue(runCatching { GuestReceiver.parse(invite.dropLast(1)) }.isFailure)
        assertTrue(runCatching { GuestReceiver.parse(invite.replace("aaa", "AAA")) }.isFailure)
    }
}
