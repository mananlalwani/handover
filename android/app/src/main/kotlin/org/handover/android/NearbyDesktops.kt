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
    private var uiVisible = false
    private var windowStopTask: java.util.concurrent.ScheduledFuture<*>? = null

    fun snapshot(): List<NearbyDesktop> = synchronized(lock) { found.values.toList() }

    private fun changed(state: String = status) {
        status = state
        transport.broadcast(NativeTransport.ACTION_DISCOVERY, JSONObject().put("state", state))
    }

    fun setUiVisible(visible: Boolean) {
        val shouldStart = synchronized(lock) {
            uiVisible = visible
            if (visible) {
                windowStopTask?.cancel(false)
                windowStopTask = null
                transport.running && (transport.socket == null || transport.serverFingerprint == null)
            } else {
                if (listener != null) scheduleWindowStopLocked()
                false
            }
        }
        if (shouldStart) start()
    }

    fun startWindow() {
        val alreadyRunning = synchronized(lock) {
            if (listener != null) {
                if (!uiVisible) scheduleWindowStopLocked()
                true
            } else {
                false
            }
        }
        if (!alreadyRunning) start()
    }

    private fun scheduleWindowStopLocked() {
        windowStopTask?.cancel(false)
        if (transport.connectionTimeout.isShutdown) return
        windowStopTask = runCatching {
            transport.connectionTimeout.schedule({
                val shouldStop = synchronized(lock) { !uiVisible && listener != null }
                if (shouldStop) stop()
            }, DISCOVERY_WINDOW_MS, java.util.concurrent.TimeUnit.MILLISECONDS)
        }.getOrNull()
    }

    fun retry() {
        if (status == "unavailable" || status == "permission_needed" || status == "idle") {
            stop()
            start()
        } else {
            startWindow()
        }
    }

    fun start() {
        synchronized(lock) {
            if (listener != null) {
                if (!uiVisible) scheduleWindowStopLocked()
                return
            }
        }
        val type = if (BuildConfig.BUILD_TYPE == "dev") "_handover-dev._tcp" else "_handover._tcp"
        val discoveryListener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(serviceType: String) {
                synchronized(lock) { if (listener !== this) return }
                changed("searching")
            }

            override fun onDiscoveryStopped(serviceType: String) {
                val shouldRelease = synchronized(lock) { listener == null }
                if (shouldRelease) releaseMulticastLock()
            }

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                val wasCurrent = synchronized(lock) {
                    if (listener !== this) return@synchronized false
                    listener = null
                    true
                }
                if (!wasCurrent) return
                releaseMulticastLock()
                changed("unavailable")
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                val shouldRelease = synchronized(lock) { listener == null }
                if (shouldRelease) releaseMulticastLock()
            }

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
        synchronized(lock) {
            listener = discoveryListener
            if (!uiVisible) scheduleWindowStopLocked()
        }
        runCatching {
            if (!transport.multicastLock.isHeld) transport.multicastLock.acquire()
        }
        try {
            if (Build.VERSION.SDK_INT >= 33) {
                transport.nsd.discoverServices(
                    type,
                    NsdManager.PROTOCOL_DNS_SD,
                    NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build(),
                    transport.context.mainExecutor,
                    discoveryListener,
                )
            } else {
                transport.nsd.discoverServices(
                    type,
                    NsdManager.PROTOCOL_DNS_SD,
                    discoveryListener,
                )
            }
        } catch (_: SecurityException) {
            synchronized(lock) { listener = null }
            releaseMulticastLock()
            changed("permission_needed")
        } catch (_: Exception) {
            synchronized(lock) { listener = null }
            releaseMulticastLock()
            changed("unavailable")
        }
    }

    private fun releaseMulticastLock() {
        runCatching {
            if (transport.multicastLock.isHeld) transport.multicastLock.release()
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
                                (identity == pin || info.serviceName.startsWith("Handover-${pin.take(12)}"))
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
        val active = synchronized(lock) {
            windowStopTask?.cancel(false)
            windowStopTask = null
            val current = listener
            listener = null
            queue.clear()
            found.clear()
            resolving = false
            current
        }
        active?.let { runCatching { transport.nsd.stopServiceDiscovery(it) } }
        releaseMulticastLock()
        status = "idle"
    }

    companion object {
        private const val DISCOVERY_WINDOW_MS = 30_000L
    }
}
