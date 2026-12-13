package org.handover.android

/** Addresses are hints. The transport authenticates every attempt against the paired identity. */
internal data class ConnectionAddress(val host: String, val port: Int) {
    override fun toString(): String = if (host.contains(':')) "[$host]:$port" else "$host:$port"

    companion object {
        fun parse(raw: String, defaultPort: Int = 24837): ConnectionAddress? {
            val value = raw.trim()
            if (value.isEmpty() || value.length > 260 || value.any { it.isWhitespace() || it.isISOControl() }) return null
            val host: String
            val port: Int
            if (value.startsWith('[')) {
                val end = value.indexOf(']')
                if (end <= 1) return null
                host = value.substring(1, end)
                val suffix = value.substring(end + 1)
                port = if (suffix.isEmpty()) defaultPort else {
                    if (!suffix.startsWith(':')) return null
                    suffix.drop(1).toIntOrNull() ?: return null
                }
                if (!host.contains(':') || host.any { it !in "0123456789abcdefABCDEF:." }) return null
            } else {
                if (value.count { it == ':' } > 1) return null
                host = value.substringBefore(':').lowercase()
                port = if (value.contains(':')) value.substringAfter(':').toIntOrNull() ?: return null else defaultPort
                if (host.isEmpty() || host.length > 253 || host.any { !it.isLetterOrDigit() && it != '.' && it != '-' }) return null
            }
            return ConnectionAddress(host, port).takeIf { port in 1..65535 }
        }
    }
}

/** Bounded rotation, with successful routes tried first on the next reconnect. */
internal class ConnectionTargets<N> {
    data class Target<N>(val address: ConnectionAddress, val network: N? = null)
    private val targets = mutableListOf<Target<N>>()
    private var next = 0
    private var fallbackAvailable = true

    @Synchronized fun add(target: Target<N>, prefer: Boolean = false) {
        val old = targets.indexOfFirst { it.address == target.address }
        if (old >= 0) targets[old] = target
        else {
            if (targets.size == 16) {
                if (!prefer) return
                targets.removeAt(targets.lastIndex)
            }
            targets.add(target)
        }
        if (prefer) {
            next = targets.indexOfFirst { it.address == target.address }
            fallbackAvailable = true
        }
    }

    @Synchronized fun next(): Target<N>? {
        if (targets.isEmpty()) return null
        val target = targets[next.mod(targets.size)]
        next = (next + 1).mod(targets.size)
        return target
    }

    // Give a new pairing or a previously successful connection one immediate
    // alternative. An offline laptop must not cause a tight retry loop.
    @Synchronized fun takeImmediateFallback(failed: Target<N>): Boolean {
        if (!fallbackAvailable || targets.size < 2 || targets[next].address == failed.address) return false
        fallbackAvailable = false
        return true
    }

    @Synchronized fun succeeded(target: Target<N>) {
        fallbackAvailable = true
        targets.indexOfFirst { it.address == target.address }.takeIf { it >= 0 }?.let { next = it }
    }

    @Synchronized fun removeNetwork(network: N) {
        // Keep the address, but let the system route it after its old network disappears.
        targets.replaceAll { if (it.network == network) it.copy(network = null) else it }
    }

    @Synchronized fun addresses(): List<String> = targets.map { it.address.toString() }
    @Synchronized fun clear() { targets.clear(); next = 0; fallbackAvailable = true }
}
