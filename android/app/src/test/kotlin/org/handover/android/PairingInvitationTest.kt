package org.handover.android

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class PairingInvitationTest {
    private fun invitation(channel: String = "stable", endpoints: List<String> = listOf("192.168.1.2:24837"), fingerprint: String = "ab".repeat(32)): String = JSONObject()
        .put("type", "handover-pairing").put("version", 1).put("channel", channel)
        .put("fingerprint", fingerprint).put("endpoints", JSONArray(endpoints)).toString()

    @Test fun acceptsPublicConnectionHintsAndNormalizesFingerprint() {
        val parsed = PairingInvitation.parse(invitation(fingerprint = "AB".repeat(32)), "stable")!!
        assertEquals("ab".repeat(32), parsed.fingerprint)
        assertEquals(listOf("192.168.1.2:24837"), parsed.endpoints)
    }
    @Test fun rejectsOtherChannelsAndMalformedIdentities() {
        assertNull(PairingInvitation.parse(invitation("dev"), "stable"))
        assertNull(PairingInvitation.parse(invitation(fingerprint = "bad"), "stable"))
        assertNull(PairingInvitation.parse("not a QR invitation", "stable"))
        assertNull(PairingInvitation.parse(" ".repeat(4097), "stable"))
    }
    @Test fun rejectsNamesLoopbackInvalidAddressesAndUnboundedEndpointLists() {
        for (address in listOf("example.com:80", "127.0.0.1:24837", "0.0.0.0:24837", "224.0.0.1:24837", "192.168.1.2:0", "192.168.1.2:65536", "192.168.300.2:24837")) {
            assertNull(address, PairingInvitation.parse(invitation(endpoints = listOf(address)), "stable"))
        }
        assertNull(PairingInvitation.parse(invitation(endpoints = emptyList()), "stable"))
        assertNull(PairingInvitation.parse(invitation(endpoints = List(9) { "192.168.1.2:24837" }), "stable"))
    }
}
