package org.handover.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import java.net.InetAddress

/** Recognizes the address ranges used by Tailscale without claiming to know app login state. */
internal fun isTailscaleAddress(address: InetAddress): Boolean {
    val bytes = address.address.map { it.toInt() and 255 }
    return when (bytes.size) {
        4 -> bytes[0] == 100 && bytes[1] in 64..127
        16 -> bytes.take(6) == listOf(0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0)
        else -> false
    }
}

/** Only alerts after an observed available network stays absent through the handoff window. */
internal class NetworkLossAlert(private val delayMillis: Long = 3_000) {
    private var seenAvailable = false
    private var lostAt: Long? = null
    private var alerted = false
    val pending: Boolean get() = lostAt != null && !alerted

    fun update(available: Boolean, now: Long): Boolean {
        if (available) {
            seenAvailable = true
            lostAt = null
            alerted = false
        } else if (seenAvailable) {
            val since = lostAt ?: now.also { lostAt = it }
            if (!alerted && now - since >= delayMillis) {
                alerted = true
                return true
            }
        }
        return false
    }
}

/** Updated on the monitor handler. Publish a fresh snapshot to the audio thread only on change. */
internal class VpnLinks<N>(private val publish: (Set<String>) -> Unit) {
    private val links = mutableMapOf<N, Set<InetAddress>>()
    val hasTailnet: Boolean get() = links.values.any { it.any(::isTailscaleAddress) }

    fun update(network: N, addresses: Set<InetAddress>) {
        if (links[network].orEmpty() == addresses) return
        if (addresses.isEmpty()) links.remove(network) else links[network] = addresses
        publish(links.values.flatMap { it }.mapNotNull { it.hostAddress?.lowercase() }.toSet())
    }
}

/** Watches VPN link addresses. Socket failures never count as a Tailscale outage. */
internal class TailscaleNetworkMonitor(
    private val context: Context,
    vpnAddressesChanged: (Set<String>) -> Unit,
    private val changed: (Network?) -> Unit,
) {
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)
    private val notifications = context.getSystemService(NotificationManager::class.java)
    private val handler = Handler(Looper.getMainLooper())
    private val networks = VpnLinks<Network>(vpnAddressesChanged)
    private val alert = NetworkLossAlert()
    private val checkLoss = Runnable { updateAlert() }
    private var started = false
    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            if (!started) return
            refresh(network)
            changed(null)
        }
        override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
            if (!started) return
            refresh(network, properties)
            changed(null)
        }
        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
            if (started) refresh(network)
        }
        override fun onLost(network: Network) {
            if (!started) return
            networks.update(network, emptySet())
            updateAlert()
            changed(network)
        }
    }

    fun start() {
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "Network alerts", NotificationManager.IMPORTANCE_DEFAULT))
        // NetworkRequest normally excludes VPNs. Clear that default explicitly.
        val request = NetworkRequest.Builder().removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .addTransportType(NetworkCapabilities.TRANSPORT_VPN).build()
        started = true
        try { connectivity.registerNetworkCallback(request, callback, handler) }
        catch (error: RuntimeException) { started = false; throw error }
    }

    private fun refresh(network: Network, properties: LinkProperties? = connectivity.getLinkProperties(network)) {
        val vpn = connectivity.getNetworkCapabilities(network)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
        val addresses = if (vpn) properties?.linkAddresses.orEmpty().map { it.address }.toSet() else emptySet()
        networks.update(network, addresses)
        updateAlert()
    }

    private fun updateAlert() {
        handler.removeCallbacks(checkLoss)
        if (alert.update(networks.hasTailnet, SystemClock.elapsedRealtime())) {
            val open = PendingIntent.getActivity(context, 0, Intent(context, MainActivity::class.java),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
            val notification = Notification.Builder(context, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_sys_warning)
                .setContentTitle("VPN connection lost")
                .setContentText("Check Tailscale if your desktop is unreachable. Handover will try saved addresses.")
                .setStyle(Notification.BigTextStyle().bigText("Android no longer reports the VPN connection. Check Tailscale if your desktop is unreachable. Handover will try other saved addresses."))
                .setContentIntent(open).setAutoCancel(true).build()
            // Notification permission and channel preferences remain under the user's control.
            try { notifications.notify(NOTIFICATION_ID, notification) } catch (_: SecurityException) { }
        }
        if (networks.hasTailnet) notifications.cancel(NOTIFICATION_ID)
        if (alert.pending) handler.postDelayed(checkLoss, 3_000)
    }

    fun stop() {
        if (started) connectivity.unregisterNetworkCallback(callback)
        started = false
        handler.removeCallbacks(checkLoss)
        notifications.cancel(NOTIFICATION_ID)
    }

    private companion object {
        const val CHANNEL = "handover_network_alerts"
        const val NOTIFICATION_ID = 24837
    }
}
