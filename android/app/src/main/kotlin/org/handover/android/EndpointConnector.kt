package org.handover.android

import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket

/** Resolves afresh and bounds TCP attempts across a hostname's addresses. */
internal fun connectEndpoint(
    target: ConnectionAddress,
    resolve: (String) -> Array<InetAddress>,
    createSocket: () -> Socket,
    checkActive: () -> Unit,
    trackSocket: (Socket) -> Unit,
): Socket {
    checkActive()
    val addresses = resolve(target.host)
    for (address in addresses.take(4)) {
        checkActive()
        val candidate = createSocket()
        trackSocket(candidate)
        try {
            checkActive()
            candidate.connect(InetSocketAddress(address, target.port), 5_000)
            checkActive()
            return candidate
        } catch (error: Exception) {
            runCatching(candidate::close)
            if (error !is IOException) throw error
        }
    }
    throw IOException("Endpoint unreachable")
}
