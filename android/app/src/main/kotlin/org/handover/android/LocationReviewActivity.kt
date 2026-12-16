package org.handover.android

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationManager
import android.os.Bundle
import android.os.CancellationSignal
import android.os.SystemClock
import android.view.View
import android.widget.Button
import android.widget.ProgressBar
import android.widget.TextView
import java.text.DateFormat
import java.util.Date
import java.util.UUID
import kotlin.math.roundToInt

internal object LocationRequest {
    data class Review(val id: String, val transport: NativeTransport,
        val session: NativeTransport.OutputSession, val until: Long)
    private const val NOTICE = 7315
    private const val TTL = 120_000L
    private var pending: Review? = null

    @Synchronized fun offer(transport: NativeTransport): Review? {
        val session = transport.pairedOutput() ?: return null
        if (!transport.pagesSupported) return null
        val context = transport.context
        val review = Review(UUID.randomUUID().toString(), transport, session, SystemClock.elapsedRealtime() + TTL)
        pending = review
        val tap = PendingIntent.getActivity(context, 0, Intent(context, LocationReviewActivity::class.java)
            .setAction(review.id), PendingIntent.FLAG_IMMUTABLE)
        val manager = context.getSystemService(NotificationManager::class.java)
        val channel = NativeTransport.SHARE_CHANNEL
        manager.createNotificationChannel(NotificationChannel(channel, "Received shares", NotificationManager.IMPORTANCE_DEFAULT))
        manager.notify(NOTICE, Notification.Builder(context, channel)
            .setSmallIcon(android.R.drawable.ic_menu_mylocation)
            .setContentTitle("Review a location request from Linux")
            .setContentText("Tap to choose whether to share an approximate fix")
            .setContentIntent(tap).setTimeoutAfter(TTL).setAutoCancel(true).build())
        return review
    }

    @Synchronized fun current(id: String?) = pending?.takeIf {
        id == it.id && SystemClock.elapsedRealtime() < it.until && it.transport.ownsOutput(it.session)
    }

    @Synchronized fun clear(transport: NativeTransport, id: String? = null) {
        if (pending?.transport !== transport || id != null && pending?.id != id) return
        pending = null
        transport.context.getSystemService(NotificationManager::class.java).cancel(NOTICE)
    }

    fun description(fix: Location): String {
        val time = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(fix.time))
        return "Approximate location · $time · accuracy ~${fix.accuracy.roundToInt()} m"
    }

    @Synchronized fun send(review: Review, fix: Location): Boolean {
        val transport = review.transport
        fun valid() = SystemClock.elapsedRealtime() < review.until && fresh(fix) &&
            transport.context.checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED
        if (current(review.id) !== review || !valid()) return false
        val link = "https://www.openstreetmap.org/?mlat=${fix.latitude}&mlon=${fix.longitude}"
        // A large transfer may delay the writer past the lifetime of this fix.
        if (!transport.shareUrl(link, review.session.fingerprint, description(fix), review.session, ::valid)) return false
        clear(transport, review.id)
        return true
    }

    fun fresh(fix: Location, now: Long = SystemClock.elapsedRealtimeNanos()) =
        fix.elapsedRealtimeNanos > 0 && fix.elapsedRealtimeNanos in (now - 60_000_000_000L)..now && fix.time > 0 && fix.hasAccuracy() &&
            fix.accuracy.isFinite() && fix.accuracy >= 0 && fix.latitude in -90.0..90.0 && fix.longitude in -180.0..180.0
}

@android.annotation.TargetApi(30)
class LocationReviewActivity : Activity() {
    private lateinit var review: LocationRequest.Review
    private lateinit var info: TextView
    private lateinit var progress: ProgressBar
    private lateinit var send: Button
    private var signal: CancellationSignal? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        applyHandoverTheme()
        super.onCreate(savedInstanceState)
        review = LocationRequest.current(intent.action) ?: return finish()
        window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        info = description("").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true
            visibility = View.GONE
        }
        val locate = primary(Button(this).apply {
            text = "Get approximate location"
            setOnClickListener {
                if (allowed()) locate() else requestPermissions(arrayOf(Manifest.permission.ACCESS_COARSE_LOCATION), 1)
            }
        })
        send = secondary(Button(this).apply { text = "Send map link"; isEnabled = false })
        val cancel = secondary(Button(this).apply { text = "Cancel"; setOnClickListener { finish() } })
        showTool(
            "Location request",
            "Linux · ${review.session.fingerprint.take(8)} requests one approximate location.",
            panel(sectionTitle("Review location"),
                description("Opening the link on Linux shares coordinates with OpenStreetMap."),
                info, progress, locate, send, cancel),
        )
    }

    private fun allowed() = checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION) == PackageManager.PERMISSION_GRANTED

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        if (code != 1) return
        if (allowed()) locate() else info.text = "Location denied. Nothing sent."
    }

    @SuppressLint("MissingPermission")
    private fun locate() {
        if (!allowed() || LocationRequest.current(intent.action) !== review) return finish()
        signal?.cancel()
        send.isEnabled = false
        val manager = getSystemService(LocationManager::class.java)
        val request = CancellationSignal()
        signal = request
        progress.visibility = View.VISIBLE
        info.text = "Waiting for a fresh fix…"
        runCatching {
            val provider = listOf("fused", LocationManager.NETWORK_PROVIDER, LocationManager.GPS_PROVIDER)
                .first { it in manager.allProviders && manager.isProviderEnabled(it) }
            manager.getCurrentLocation(provider, request, mainExecutor) { fix ->
                if (request.isCanceled || isFinishing || isDestroyed) return@getCurrentLocation
                progress.visibility = View.GONE
                if (!allowed() || LocationRequest.current(intent.action) !== review) {
                    finish()
                    return@getCurrentLocation
                }
                if (fix == null || !LocationRequest.fresh(fix)) {
                    info.text = "No recent fix. Try again."
                    return@getCurrentLocation
                }
                val title = LocationRequest.description(fix)
                info.text = "$title\n${fix.latitude}, ${fix.longitude}"
                send.isEnabled = true
                send.setOnClickListener {
                    send.isEnabled = false
                    if (!allowed() || !LocationRequest.fresh(fix) || LocationRequest.current(intent.action) !== review) {
                        info.text = "Fix or request expired. Nothing sent."
                    } else if (LocationRequest.send(review, fix)) {
                        info.text = "Map link queued. Delivery unconfirmed."
                    } else info.text = "Could not queue link."
                }
            }
        }.onFailure {
            progress.visibility = View.GONE
            info.text = "Location unavailable. Check phone settings."
        }
    }

    override fun onDestroy() {
        signal?.cancel()
        if (isFinishing && ::review.isInitialized) LocationRequest.clear(review.transport, review.id)
        super.onDestroy()
    }
}
