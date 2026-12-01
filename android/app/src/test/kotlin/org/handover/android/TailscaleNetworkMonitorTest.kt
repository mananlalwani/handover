package org.handover.android

import java.net.InetAddress
import org.junit.Assert.*
import org.junit.Test

class TailscaleNetworkMonitorTest {
    @Test fun recognizesTailnetAddressBoundaries() {
        for (ip in listOf("100.64.0.0", "100.127.255.255", "fd7a:115c:a1e0::1")) {
            assertTrue(ip, isTailscaleAddress(InetAddress.getByName(ip)))
        }
        for (ip in listOf("100.63.255.255", "100.128.0.0", "192.168.1.2", "fd7a:115c:a1e1::1", "::1")) {
            assertFalse(ip, isTailscaleAddress(InetAddress.getByName(ip)))
        }
    }

    @Test fun neverAlertsForStartupOfflineOrHandoverSocketFailures() {
        val alert = NetworkLossAlert()
        assertFalse(alert.update(false, 0))
        assertFalse(alert.update(false, 60_000))
        assertFalse(alert.pending)
    }

    @Test fun reportsSustainedLossOnceThenRearmsOnRecovery() {
        val alert = NetworkLossAlert()
        assertFalse(alert.update(true, 0))
        assertFalse(alert.update(false, 100))
        assertTrue(alert.pending)
        assertFalse(alert.update(false, 3_099))
        assertTrue(alert.update(false, 3_100))
        assertFalse(alert.pending)
        assertFalse(alert.update(false, 60_000))
        assertFalse(alert.update(true, 60_001))
        assertFalse(alert.update(false, 60_002))
        assertTrue(alert.update(false, 63_002))
    }

    @Test fun replacementVpnDuringHandoffCancelsPendingAlert() {
        val alert = NetworkLossAlert()
        alert.update(true, 0)
        alert.update(false, 100)
        assertFalse(alert.update(true, 200))
        assertFalse(alert.pending)
        assertFalse(alert.update(true, 3_100))
    }
}
