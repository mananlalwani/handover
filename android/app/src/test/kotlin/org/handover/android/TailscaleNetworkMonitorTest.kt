package org.handover.android

import java.net.InetAddress
import org.junit.Assert.*
import org.junit.Test

class TailscaleNetworkMonitorTest {
    @Test fun vpnSnapshotsTrackAllRoutesButOnlyTailnetLinksArmAlerts() {
        val published = mutableListOf<Set<String>>()
        val links = VpnLinks<String> { published.add(it) }
        val other = InetAddress.getByName("10.0.0.2")
        val tailnet = InetAddress.getByName("100.64.0.3")
        links.update("work", setOf(other))
        links.update("work", setOf(other))
        assertEquals(1, published.size)
        assertFalse(links.hasTailnet)
        links.update("personal", setOf(tailnet))
        assertTrue(links.hasTailnet)
        assertEquals(setOf("10.0.0.2", "100.64.0.3"), published.last())
        links.update("personal", setOf(other))
        assertFalse(links.hasTailnet)
        links.update("work", emptySet())
        assertEquals(setOf("10.0.0.2"), published.last())
        links.update("personal", emptySet())
        assertTrue(published.last().isEmpty())
        assertEquals(setOf("10.0.0.2"), published.first())
    }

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
