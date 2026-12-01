package org.handover.android

import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketAddress
import org.junit.Assert.*
import org.junit.Test

class EndpointConnectorTest {
    private class TestSocket(private val dial: (SocketAddress) -> Unit = {}) : Socket() {
        var closed = false
        override fun connect(endpoint: SocketAddress, timeout: Int) {
            assertEquals(5_000, timeout)
            dial(endpoint)
        }
        override fun close() { closed = true }
    }

    @Test fun resolvesMagicDnsAgainOnEveryReconnect() {
        val target = ConnectionAddress("laptop.tail123.ts.net", 24837)
        var answer = InetAddress.getByName("100.64.0.1")
        val attempted = mutableListOf<String>()
        val resolve: (String) -> Array<InetAddress> = { host ->
            assertEquals(target.host, host)
            arrayOf(answer)
        }
        repeat(2) {
            connectEndpoint(target, resolve, {
                TestSocket { attempted.add((it as InetSocketAddress).address.hostAddress!!) }
            }, {}, {}).close()
            answer = InetAddress.getByName("100.64.0.2")
        }
        assertEquals(listOf("100.64.0.1", "100.64.0.2"), attempted)
    }

    @Test fun fallsBackAcrossResolvedAddressesAndClosesFailedSocket() {
        val sockets = mutableListOf<TestSocket>()
        val result = connectEndpoint(ConnectionAddress("laptop", 24837), {
            arrayOf(InetAddress.getByName("192.0.2.1"), InetAddress.getByName("100.64.0.1"))
        }, {
            TestSocket { if (sockets.size == 1) throw IOException("Unreachable") }.also { sockets.add(it) }
        }, {}, {})
        assertEquals(2, sockets.size)
        assertTrue(sockets[0].closed)
        assertSame(sockets[1], result)
        assertFalse(sockets[1].closed)
        result.close()
    }

    @Test fun cancellationAfterSocketCreationClosesAttemptWithoutDialing() {
        val socket = TestSocket { fail("Cancelled attempt must not dial") }
        var cancelled = false
        try {
            connectEndpoint(ConnectionAddress("laptop", 24837), { arrayOf(InetAddress.getLoopbackAddress()) },
                { socket }, { check(!cancelled) }, { cancelled = true })
            fail("Expected cancellation")
        } catch (_: IllegalStateException) { }
        assertTrue(socket.closed)
    }

    @Test fun capsResolvedAddressAttempts() {
        var attempts = 0
        try {
            connectEndpoint(ConnectionAddress("laptop", 24837), { Array(100) { InetAddress.getLoopbackAddress() } },
                { TestSocket { attempts++; throw IOException("Unreachable") } }, {}, {})
            fail("Expected failure")
        } catch (_: IOException) { }
        assertEquals(4, attempts)
    }
}
