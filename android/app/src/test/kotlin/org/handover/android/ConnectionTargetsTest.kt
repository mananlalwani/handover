package org.handover.android

import org.junit.Assert.*
import org.junit.Test

class ConnectionTargetsTest {
    private fun target(raw: String, network: String? = null) =
        ConnectionTargets.Target(requireNotNull(ConnectionAddress.parse(raw)), network)

    @Test fun acceptsMagicDnsAndDefaultPortWithoutResolving() {
        assertEquals(ConnectionAddress("laptop.tail123.ts.net", 24837), ConnectionAddress.parse(" laptop.tail123.ts.net "))
        assertEquals(ConnectionAddress("laptop", 24838), ConnectionAddress.parse("laptop", defaultPort = 24838))
        assertEquals(ConnectionAddress("laptop", 1234), ConnectionAddress.parse("laptop:1234"))
        assertEquals("[fd7a:115c:a1e0::1]:24837", ConnectionAddress.parse("[fd7a:115c:a1e0::1]").toString())
        for (invalid in listOf("", "host:0", "host:65536", "host:", "host:2:3", "host/path", "user@host", "host name", "[::1]garbage")) {
            assertNull(invalid, ConnectionAddress.parse(invalid))
        }
    }

    @Test fun failedLanFallsBackToTailnetAndSuccessIsRetriedFirst() {
        val routes = ConnectionTargets<String>()
        val lan = target("192.168.1.2", "wifi")
        val tailnet = target("laptop.tail123.ts.net")
        routes.add(lan)
        routes.add(tailnet)
        assertEquals(lan, routes.next())
        assertEquals(tailnet, routes.next())
        routes.succeeded(tailnet)
        assertEquals(tailnet, routes.next())
        assertEquals(lan, routes.next())
    }

    @Test fun fallbackIsImmediateOnlyOnceUntilSuccessOrExplicitSelection() {
        val routes = ConnectionTargets<String>()
        val lan = target("192.168.1.2")
        val vpn = target("100.64.0.1")
        routes.add(lan)
        assertFalse(routes.takeImmediateFallback(routes.next()!!))
        routes.add(vpn)
        assertTrue(routes.takeImmediateFallback(routes.next()!!))
        assertEquals(vpn, routes.next())
        assertFalse(routes.takeImmediateFallback(vpn))
        routes.add(lan)
        assertFalse(routes.takeImmediateFallback(routes.next()!!))
        routes.succeeded(vpn)
        assertEquals(vpn, routes.next())
        assertTrue(routes.takeImmediateFallback(vpn))
        assertEquals(lan, routes.next())
        routes.add(vpn, prefer = true)
        assertTrue(routes.takeImmediateFallback(routes.next()!!))
        routes.clear()
        assertFalse(routes.takeImmediateFallback(vpn))
    }

    @Test fun addingOrSelectingAnotherAddressRetainsExistingFallbacks() {
        val routes = ConnectionTargets<String>()
        val lan = target("192.168.1.2", "wifi")
        val tailnet = target("100.64.0.1")
        routes.add(lan)
        routes.add(tailnet, prefer = true)
        routes.add(lan)
        assertEquals(tailnet, routes.next())
        assertEquals(lan, routes.next())
        assertEquals(2, routes.addresses().size)
    }

    @Test fun lostWifiReleasesNetworkBindingAndForgettingRemovesEveryTarget() {
        val routes = ConnectionTargets<String>()
        routes.add(target("192.168.1.2", "wifi"))
        routes.removeNetwork("wifi")
        assertNull(routes.next()!!.network)
        routes.clear()
        assertNull(routes.next())
        assertTrue(routes.addresses().isEmpty())
    }

    @Test fun repeatedDiscoveryCannotGrowSavedTargetsWithoutBound() {
        val routes = ConnectionTargets<String>()
        repeat(100) { routes.add(target("192.168.1.${it + 1}")) }
        assertEquals(16, routes.addresses().size)
        repeat(32) { assertNotNull(routes.next()) }
    }
}
