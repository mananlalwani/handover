package org.handover.android

import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit

/** Closes this attempt's socket even while TLS or a frame read is blocked. */
internal class ConnectionSetupDeadline(
    private val socket: Socket,
    scheduler: ScheduledExecutorService,
    timeoutMillis: Long,
) : AutoCloseable {
    private val lock = Any()
    private val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMillis)
    private var finished = false
    private var expired = false
    private val timeout = scheduler.schedule({
        val shouldClose = synchronized(lock) {
            if (finished) false else { expired = true; finished = true; true }
        }
        if (shouldClose) runCatching(socket::close)
    }, timeoutMillis, TimeUnit.MILLISECONDS)

    fun complete() {
        val timedOut = synchronized(lock) {
            if (expired || !finished && System.nanoTime() - deadline >= 0) {
                expired = true
                finished = true
                true
            } else {
                finished = true
                timeout.cancel(false)
                false
            }
        }
        if (timedOut) {
            runCatching(socket::close)
            throw SocketTimeoutException("Connection setup timed out")
        }
    }

    override fun close() {
        synchronized(lock) {
            finished = true
            timeout.cancel(false)
        }
    }
}
