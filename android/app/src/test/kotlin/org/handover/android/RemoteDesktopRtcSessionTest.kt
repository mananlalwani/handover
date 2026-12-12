package org.handover.android

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RemoteDesktopRtcSessionTest {
    @Test fun projectionFollowsAppBoundsAndRotationWithinEncoderLimits() {
        val size = RemoteDesktopRtcSession.Companion::scaledCaptureSize
        org.junit.Assert.assertEquals(720 to 1280, size(1080, 1920))
        org.junit.Assert.assertEquals(1280 to 720, size(1920, 1080))
        org.junit.Assert.assertEquals(330 to 414, size(331, 415))
        org.junit.Assert.assertEquals(2 to 1280, size(1, 2048))
        assertTrue(runCatching { size(0, 1) }.isFailure)
    }

    @Test fun descriptionsRejectUnknownTypesOversizeAndControlCharacters() {
        assertTrue(RemoteDesktopRtcSession.validDescription("offer", "v=0\r\ns=fixture\r\n"))
        assertTrue(RemoteDesktopRtcSession.validDescription("answer", "v=0\r\n"))
        assertFalse(RemoteDesktopRtcSession.validDescription("pranswer", "v=0\r\n"))
        assertFalse(RemoteDesktopRtcSession.validDescription("answer", "not sdp"))
        assertFalse(RemoteDesktopRtcSession.validDescription("offer", "v=0\u0000"))
        assertFalse(RemoteDesktopRtcSession.validDescription("offer", "v=0" + "x".repeat(65536)))
    }
}
