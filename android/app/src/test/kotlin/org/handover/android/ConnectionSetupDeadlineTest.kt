package org.handover.android

import java.io.DataInputStream
import java.io.IOException
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit
import org.junit.Assert.*
import org.junit.Test

class ConnectionSetupDeadlineTest {
    @Test(timeout = 5000)
    fun slow_frame_is_interrupted_at_the_total_deadline() {
        ServerSocket(0).use { listener ->
            Socket("127.0.0.1", listener.localPort).use { client ->
                listener.accept().use { peer ->
                    val scheduler = ScheduledThreadPoolExecutor(1)
                    client.soTimeout = 2000
                    val bytes = scheduler.scheduleAtFixedRate({
                        runCatching { peer.getOutputStream().write(1) }
                    }, 0, 10, TimeUnit.MILLISECONDS)
                    try {
                        ConnectionSetupDeadline(client, scheduler, 150).use {
                            val started = System.nanoTime()
                            assertThrows(IOException::class.java) {
                                DataInputStream(client.getInputStream()).readFully(ByteArray(1024))
                            }
                            assertTrue(client.isClosed)
                            assertTrue(System.nanoTime() - started < TimeUnit.SECONDS.toNanos(2))
                        }
                    } finally {
                        bytes.cancel(false)
                        scheduler.shutdownNow()
                    }
                }
            }
        }
    }

    @Test(timeout = 5000)
    fun authenticated_connection_outlives_its_setup_deadline() {
        val scheduler = ScheduledThreadPoolExecutor(1)
        Socket().use { socket ->
            try {
                ConnectionSetupDeadline(socket, scheduler, 75).use { it.complete() }
                val passedDeadline = CountDownLatch(1)
                scheduler.schedule({ passedDeadline.countDown() }, 150, TimeUnit.MILLISECONDS)
                assertTrue(passedDeadline.await(2, TimeUnit.SECONDS))
                assertFalse(socket.isClosed)
            } finally { scheduler.shutdownNow() }
        }
    }

    @Test(timeout = 5000)
    fun expired_attempt_cannot_authenticate_even_if_the_timer_thread_is_delayed() {
        val scheduler = ScheduledThreadPoolExecutor(1)
        val unblock = CountDownLatch(1)
        scheduler.execute { unblock.await() }
        Socket().use { socket ->
            try {
                ConnectionSetupDeadline(socket, scheduler, 50).use {
                    assertFalse(CountDownLatch(1).await(100, TimeUnit.MILLISECONDS))
                    assertThrows(SocketTimeoutException::class.java) { it.complete() }
                    assertTrue(socket.isClosed)
                }
            } finally {
                unblock.countDown()
                scheduler.shutdownNow()
            }
        }
    }
}
