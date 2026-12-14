package org.handover.android

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import android.view.WindowManager
import android.widget.Button
import android.widget.LinearLayout

@android.annotation.TargetApi(33)
internal class GuestHotspot(private val activity: Activity) {
    val panel: LinearLayout
    private val info = activity.description("")
    private val toggle = Button(activity)
    private val handler = Handler(Looper.getMainLooper())
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private var generation = 0
    private val expire = Runnable { stop("Local network expired.") }

    init {
        // Keep temporary network credentials out of screenshots and Recents.
        activity.window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        panel = activity.panel(activity.sectionTitle("Temporary Wi-Fi"), info, activity.secondary(toggle))
        stop("No router? Start a temporary Wi-Fi network without internet. Joining can interrupt the computer’s current connection.")
        toggle.setOnClickListener {
            if (reservation != null) stop("Local network stopped.") else start()
        }
    }

    fun close() = stop("")

    private fun stop(reason: String) {
        generation++
        handler.removeCallbacks(expire)
        reservation?.close()
        reservation = null
        info.text = reason
        toggle.text = "Start local network"
        toggle.isEnabled = true
    }

    @android.annotation.SuppressLint("MissingPermission")
    private fun start() {
        if (activity.checkSelfPermission(Manifest.permission.NEARBY_WIFI_DEVICES) != PackageManager.PERMISSION_GRANTED) {
            info.text = "Allow Nearby devices, then tap Start again."
            activity.requestPermissions(arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES), 4)
            return
        }
        val attempt = ++generation
        toggle.isEnabled = false
        info.text = "Starting local network…"
        handler.postDelayed(expire, 10 * 60 * 1000L)
        val callback = object : WifiManager.LocalOnlyHotspotCallback() {
            override fun onStarted(network: WifiManager.LocalOnlyHotspotReservation) {
                if (attempt != generation) {
                    network.close()
                    return
                }
                reservation = network
                val config = network.softApConfiguration
                val name = config.wifiSsid?.toString()
                val password = config.passphrase
                if (name.isNullOrBlank() || password.isNullOrBlank()) {
                    stop("Android did not supply a protected network.")
                    return
                }
                info.text = "Join $name on Linux with password $password. Run handover-guest receive with the new Wi-Fi address, then scan above. No internet. Ends after 10 minutes or when you leave this activity."
                toggle.text = "Stop local network"
                toggle.isEnabled = true
            }

            override fun onFailed(reason: Int) {
                if (attempt == generation) stop("Wi-Fi hotspot unavailable ($reason). Check tethering and Wi-Fi settings.")
            }

            override fun onStopped() {
                if (attempt == generation) stop("Android stopped the local network.")
            }
        }
        runCatching {
            activity.getSystemService(WifiManager::class.java).startLocalOnlyHotspot(callback, handler)
        }.onFailure { stop("Local-only Wi-Fi is unavailable on this device.") }
    }
}
