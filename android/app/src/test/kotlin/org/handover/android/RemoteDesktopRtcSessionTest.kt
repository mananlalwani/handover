package org.handover.android

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RemoteDesktopRtcSessionTest {
    @Test fun descriptionsRejectUnknownTypesOversizeAndControlCharacters() {
        assertTrue(RemoteDesktopRtcSession.validDescription("offer", "v=0\r\ns=fixture\r\n"))
        assertTrue(RemoteDesktopRtcSession.validDescription("answer", "v=0\r\n"))
        assertFalse(RemoteDesktopRtcSession.validDescription("pranswer", "v=0\r\n"))
        assertFalse(RemoteDesktopRtcSession.validDescription("answer", "not sdp"))
        assertFalse(RemoteDesktopRtcSession.validDescription("offer", "v=0\u0000"))
        assertFalse(RemoteDesktopRtcSession.validDescription("offer", "v=0" + "x".repeat(65536)))
    }
}
