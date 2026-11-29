package org.handover.android

import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import org.json.JSONObject
import java.net.InetAddress

internal data class NearbyDesktop(
    val key: String,
    val name: String,
    val host: InetAddress,
    val port: Int,
    val network: Network?,
)

/** Sequential, bounded resolution; never dials an unknown laptop before selection. */
internal class NearbyDesktops(private val transport: NativeTransport) {
    private val lock = Any()
    private val found = linkedMapOf<String, NearbyDesktop>()
    private val queue = ArrayDeque<NsdServiceInfo>()
    private var resolving = false

    @Volatile
    var status = "idle"
        private set

    private var listener: NsdManager.DiscoveryListener? = null

    fun snapshot(): List<NearbyDesktop> = synchronized(lock) { found.values.toList() }

    private fun changed(state: String = status) {
        status = state
        transport.broadcast(NativeTransport.ACTION_DISCOVERY, JSONObject().put("state", state))
    }

    fun retry() {
        if (status == "unavailable" || status == "permission_needed" || status == "idle") {
            stop()
            start()
        }
    }

    fun start() {
        val type = if (BuildConfig.BUILD_TYPE == "dev") "_handover-dev._tcp" else "_handover._tcp"
        listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(serviceType: String) {
                changed("searching")
            }

            override fun onDiscoveryStopped(serviceType: String) = Unit

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                changed("unavailable")
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = Unit

            override fun onServiceFound(info: NsdServiceInfo) {
                synchronized(lock) {
                    if (
                        queue.size + found.size >= 16 ||
                        found.containsKey(info.serviceName) ||
                        queue.any { it.serviceName == info.serviceName }
                    ) {
                        return
                    }
                    queue.addLast(info)
                }
                resolveNext()
            }

            override fun onServiceLost(info: NsdServiceInfo) {
                synchronized(lock) { found.remove(info.serviceName) }
                changed()
            }
        }
        try {
            if (Build.VERSION.SDK_INT >= 33) {
                transport.nsd.discoverServices(
                    type,
                    NsdManager.PROTOCOL_DNS_SD,
                    NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build(),
                    transport.context.mainExecutor,
                    requireNotNull(listener),
                )
            } else {
                transport.nsd.discoverServices(
                    type,
                    NsdManager.PROTOCOL_DNS_SD,
                    requireNotNull(listener),
                )
            }
        } catch (_: SecurityException) {
            changed("permission_needed")
        } catch (_: Exception) {
            changed("unavailable")
        }
    }

    private fun resolveNext() {
        val info = synchronized(lock) {
            if (resolving || queue.isEmpty() || !transport.running) return
            resolving = true
            queue.removeFirst()
        }
        try {
            transport.nsd.resolveService(
                info,
                object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                        complete()
                    }

                    override fun onServiceResolved(info: NsdServiceInfo) {
                        if (transport.running && info.host != null && info.port in 1..65535) {
                            val identity = info.attributes["identity"]?.toString(Charsets.UTF_8)
                            val name = info.attributes["name"]
                                ?.toString(Charsets.UTF_8)
                                ?.take(100)
                                ?.filter { !it.isISOControl() }
                                ?.takeIf { it.isNotBlank() }
                                ?: info.serviceName.take(100)
                            val entry = NearbyDesktop(
                                info.serviceName,
                                name,
                                info.host,
                                info.port,
                                if (Build.VERSION.SDK_INT >= 33) info.network else null,
                            )
                            synchronized(lock) {
                                if (found.size < 16) found[entry.key] = entry
                            }
                            // A known identity may reconnect automatically. Unknown devices stay in the picker.
                            val pin = transport.serverFingerprint
                            if (
                                pin != null &&
                                (identity == pin || info.serviceName.startsWith("Handover-${pin.take(12)}")) &&
                                !transport.manualEndpoint
                            ) {
                                transport.selectNearby(entry.key, reconnect = false)
                            }
                            changed("searching")
                        }
                        complete()
                    }

                    private fun complete() {
                        synchronized(lock) { resolving = false }
                        resolveNext()
                    }
                },
            )
        } catch (_: Exception) {
            synchronized(lock) { resolving = false }
            changed("unavailable")
            resolveNext()
        }
    }

    fun stop() {
        listener?.let { runCatching { transport.nsd.stopServiceDiscovery(it) } }
        listener = null
        synchronized(lock) {
            queue.clear()
            found.clear()
            resolving = false
        }
    }
}
