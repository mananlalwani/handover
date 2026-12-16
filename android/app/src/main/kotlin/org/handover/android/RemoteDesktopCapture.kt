package org.handover.android

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.ColorStateList
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.Settings
import android.view.View
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.LinearLayout
import android.widget.Switch

/** In-process consent handoff. Capture grants are single-use and never persisted. */
internal object RemoteDesktopCapture {
    data class Request(
        val sessionId: String,
        val peerName: String,
        val onDescription: (String, String) -> Unit,
        val onState: (String) -> Unit,
        val onInput: (ByteArray) -> Unit,
        val preview: Boolean = true,
        val audio: CastPlayback? = null,
    )

    private val main = Handler(Looper.getMainLooper())
    val listeners = java.util.concurrent.CopyOnWriteArraySet<Runnable>()

    private fun changed() {
        main.post { listeners.forEach { it.run() } }
    }

    @Synchronized
    fun reviewId(): String? = request?.sessionId?.takeIf { !claimed && consent == null }

    fun reviewIntent(context: Context, id: String) =
        Intent(context, RemoteDesktopConsentActivity::class.java)
            .setData(Uri.parse("handover-internal://capture/$id"))
            .putExtra("session_id", id)

    private var request: Request? = null
    private var consent: Intent? = null
    private var claimed = false
    private var controlAllowed = false
    private var mediaReady = false
    private var stopCapture: (() -> Unit)? = null
    private var answer: ((String) -> Unit)? = null
    private var preview: ((Boolean) -> Unit)? = null

    @Synchronized
    fun register(context: Context, value: Request): PendingIntent? {
        if (request != null || !validId(value.sessionId) || value.peerName.length > 100) return null
        request = value
        claimed = false
        mediaReady = false
        controlAllowed = false
        changed()
        main.postDelayed({ expire(value) }, 60_000)
        return PendingIntent.getActivity(
            context,
            0,
            reviewIntent(context, value.sessionId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_CANCEL_CURRENT,
        )
    }

    internal fun validId(id: String): Boolean = id.length in 1..128 &&
        id.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '-' || it == '_' }

    @Synchronized
    private fun expire(expected: Request) {
        if (request === expected && consent == null && !claimed) {
            finish(expected.sessionId, "timed-out")
        }
    }

    @Synchronized
    fun pending(id: String): Request? = request?.takeIf { it.sessionId == id && !claimed }

    @Synchronized
    fun approve(id: String, grant: Intent, control: Boolean = false, audio: Boolean = false): Boolean {
        if (pending(id) == null || consent != null) return false
        if (!audio) request = request?.copy(audio = null)
        consent = grant
        changed()
        controlAllowed = control && RemotePhoneInputService.active != null
        return true
    }

    @Synchronized
    fun claim(id: String): Pair<Request, Intent>? {
        val value = pending(id) ?: return null
        val grant = consent ?: return null
        consent = null
        claimed = true
        return value to grant
    }

    @Synchronized
    fun bind(
        id: String,
        stop: () -> Unit,
        receiveAnswer: (String) -> Unit,
        setPreview: (Boolean) -> Unit,
    ): Boolean {
        if (request?.sessionId != id || !claimed) return false
        stopCapture = stop
        answer = receiveAnswer
        preview = setPreview
        return true
    }

    fun receiveAnswer(id: String, sdp: String) {
        if (!RemoteDesktopRtcSession.validDescription("answer", sdp)) return
        main.post {
            synchronized(this) {
                if (request?.sessionId == id) answer?.invoke(sdp)
            }
        }
    }

    fun setPreview(id: String, enabled: Boolean) {
        main.post {
            synchronized(this) {
                if (request?.sessionId == id) preview?.invoke(enabled)
            }
        }
    }

    fun cancel(id: String) {
        revokeInput(id)
        main.post {
            synchronized(this) {
                if (request?.sessionId == id) {
                    val stop = stopCapture
                    if (stop == null) finish(id, "closed") else stop()
                }
            }
        }
    }

    @Synchronized
    fun finish(id: String, state: String) {
        val value = request?.takeIf { it.sessionId == id } ?: return
        value.audio?.stop()
        request = null
        changed()
        consent = null
        claimed = false
        controlAllowed = false
        mediaReady = false
        stopCapture = null
        answer = null
        preview = null
        main.post { value.onState(state) }
    }

    @Synchronized
    fun controlApproved(id: String): Boolean =
        request?.sessionId == id && claimed && controlAllowed

    @Synchronized
    fun inputAllowed(id: String): Boolean = controlApproved(id) && mediaReady

    @Synchronized
    fun connected(id: String) {
        if (request?.sessionId == id && claimed) mediaReady = true
    }

    @Synchronized
    fun revokeInput(id: String) {
        if (request?.sessionId == id) {
            mediaReady = false
            controlAllowed = false
        }
    }

    @Synchronized
    fun currentId(): String? = request?.sessionId
}

/** Non-exported UI: only the user can grant the Android capture permission. */
class RemoteDesktopConsentActivity : Activity() {
    private var sessionId = ""
    private val dismissStale = Runnable {
        if (RemoteDesktopCapture.reviewId() != sessionId) finish()
    }
    private var enableControl: Button? = null
    private var control: Switch? = null
    private var audio: Switch? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        sessionId = intent.getStringExtra("session_id").orEmpty()
        val request = RemoteDesktopCapture.pending(sessionId)?.takeIf { RemoteDesktopCapture.reviewId() == sessionId }
        if (request == null) {
            finish()
            return
        }
        val p = palette
        fun divider() = View(this).apply {
            setBackgroundColor(p.divider)
            layoutParams = LinearLayout.LayoutParams(-1, dp(1))
        }
        fun option(label: String) = Switch(this).apply {
            text = label
            textSize = 15f
            minHeight = dp(48)
            switchPadding = dp(12)
            setTextColor(
                ColorStateList(
                    arrayOf(intArrayOf(-android.R.attr.state_enabled), intArrayOf()),
                    intArrayOf(p.disabledText, p.onSurface),
                ),
            )
            thumbTintList = ColorStateList(
                arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
                intArrayOf(p.primary, p.onSurfaceVariant),
            )
            trackTintList = ColorStateList(
                arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
                intArrayOf(p.selectedChip, p.outline),
            )
        }
        fun action(label: String, click: () -> Unit) = secondary(
            Button(this).apply {
                text = label
                setOnClickListener { click() }
            },
        )
        fun dismissButton(label: String, click: () -> Unit) = secondary(
            Button(this).apply {
                text = label
                setOnClickListener { click() }
            },
        ).apply {
            background = RippleDrawable(
                ColorStateList.valueOf(p.ripple),
                GradientDrawable().apply {
                    setColor(android.graphics.Color.TRANSPARENT)
                    cornerRadius = dp(14).toFloat()
                    setStroke(dp(1), p.outline)
                },
                null,
            )
            setTextColor(p.onSurfaceVariant)
        }

        val sections = mutableListOf<View>()
        val input = option("Allow remote control")
        control = input
        val options = mutableListOf<View>(
            sectionTitle("Entire screen"),
            description("Everything visible on your screen will be shared. Control allows taps, swipes and typing."),
            divider(),
            input,
        )
        if (request.audio != null) {
            val sound = option("Share media and game audio")
            audio = sound
            sound.setOnCheckedChangeListener { box, enabled ->
                if (enabled && checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
                    box.isChecked = false
                    requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO), 83)
                }
            }
            options += sound
            options += description("Includes audio from apps that allow playback capture.")
        }
        val setup = action("Set up remote control") {
            startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
        }
        enableControl = setup
        options += primary(
            Button(this).apply {
                text = "Share entire screen"
                setOnClickListener {
                    val manager = getSystemService(MediaProjectionManager::class.java)
                    val capture = if (Build.VERSION.SDK_INT >= 34) {
                        manager.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
                    } else {
                        manager.createScreenCaptureIntent()
                    }
                    startActivityForResult(capture, 81)
                }
            },
        )
        options += setup
        sections += panel(*options.toTypedArray())

        if (Build.VERSION.SDK_INT >= 34) {
            sections += panel(
                sectionTitle("View only"),
                description("Share a single app or your screen without sound or remote control."),
                action("Choose what to share") {
                    val manager = getSystemService(MediaProjectionManager::class.java)
                    startActivityForResult(manager.createScreenCaptureIntent(), 82)
                },
            )
        }

        val keyboard = action("Set up remote keyboard") {
            startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
        }
        val select = action("Select keyboard") {
            getSystemService(InputMethodManager::class.java).showInputMethodPicker()
        }
        keyboard.visibility = View.GONE
        select.visibility = View.GONE
        val expand = secondary(
            Button(this).apply {
                text = "Keyboard settings"
                setOnClickListener {
                    val open = keyboard.visibility == View.GONE
                    keyboard.visibility = if (open) View.VISIBLE else View.GONE
                    select.visibility = keyboard.visibility
                    text = if (open) "Hide keyboard settings" else "Keyboard settings"
                }
            },
        )
        sections += panel(
            sectionTitle("Remote keyboard"),
            description("Optional setup to type from your paired desktop."),
            expand,
            keyboard,
            select,
        )
        sections += dismissButton("Cancel") {
            RemoteDesktopCapture.cancel(sessionId)
            finish()
        }
        showTool("Share phone screen", "${request.peerName} wants to see your screen.", *sections.toTypedArray())
    }

    override fun onStart() {
        super.onStart()
        RemoteDesktopCapture.listeners.add(dismissStale)
        dismissStale.run()
    }

    override fun onStop() {
        RemoteDesktopCapture.listeners.remove(dismissStale)
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        val enabled = RemotePhoneInputService.active != null
        enableControl?.visibility = if (enabled) View.GONE else View.VISIBLE
        control?.visibility = if (enabled) View.VISIBLE else View.GONE
        control?.isEnabled = enabled
        if (!enabled) control?.isChecked = false
    }

    @Deprecated("Activity result API used consistently with the existing native activity")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != 81 && requestCode != 82) return
        if (
            resultCode == RESULT_OK &&
            data != null &&
            RemoteDesktopCapture.approve(sessionId, data,
                requestCode == 81 && control?.isChecked == true,
                requestCode == 81 && audio?.isChecked == true)
        ) {
            try {
                startForegroundService(
                    Intent(this, RemoteDesktopCaptureService::class.java)
                        .putExtra("session_id", sessionId),
                )
            } catch (_: Exception) {
                RemoteDesktopCapture.finish(sessionId, "capture-start-failed")
            }
        } else {
            RemoteDesktopCapture.finish(sessionId, "permission-denied")
        }
        finish()
    }
}

/** Owns the projection, notification, and RTC sender for exactly one user-approved session. */
class RemoteDesktopCaptureService : Service() {
    private var sessionId: String? = null
    private var rtc: RemoteDesktopRtcSession? = null

    @Volatile
    private var stopped = false
    private var mediaConnected = false
    private val main = Handler(Looper.getMainLooper())

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val id = intent?.getStringExtra("session_id").orEmpty()
        if (intent?.action == "stop") {
            if (sessionId == id) shutdown("closed")
            else if (sessionId == null && !stopped) stopSelf(startId)
            return START_NOT_STICKY
        }
        if (sessionId != null) return START_NOT_STICKY
        val (request, grant) = RemoteDesktopCapture.claim(id) ?: run {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        sessionId = id
        try {
            val manager = getSystemService(NotificationManager::class.java)
            manager.createNotificationChannel(
                NotificationChannel(
                    "remote_screen",
                    "Screen sharing",
                    NotificationManager.IMPORTANCE_LOW,
                ),
            )
            val stop = PendingIntent.getService(
                this,
                0,
                Intent(this, RemoteDesktopCaptureService::class.java)
                    .setAction("stop")
                    .setData(Uri.parse("handover-internal://stop/$id"))
                    .putExtra("session_id", id),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_CANCEL_CURRENT,
            )
            val notification = Notification.Builder(this, "remote_screen")
                .setSmallIcon(R.drawable.ic_handover)
                .setContentTitle(if (request.audio == null) "Sharing your screen" else "Sharing screen with media audio enabled")
                .setContentText(request.peerName)
                .setOngoing(true)
                .addAction(Notification.Action.Builder(null, "Stop sharing", stop).build())
                .build()
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(
                    1803,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                )
            } else {
                startForeground(1803, notification)
            }
            var previewEnabled = request.preview
            var pendingAnswer: String? = null
            val bound = RemoteDesktopCapture.bind(
                id,
                stop = { shutdown("closed") },
                receiveAnswer = { sdp ->
                    val current = rtc
                    if (current != null) current.setRemoteDescription("answer", sdp)
                    else pendingAnswer = sdp
                },
                setPreview = { enabled ->
                    previewEnabled = enabled
                    rtc?.setVideoEnabled(enabled)
                },
            )
            if (!bound) {
                shutdown("closed")
                return START_NOT_STICKY
            }
            request.onState("connecting")
            main.postDelayed({ if (!stopped && !mediaConnected) shutdown("timed-out") }, 30_000)
            RemoteDesktopRtcSession.initExecutor.execute {
                val created = try {
                    RemoteDesktopRtcSession.sender(
                        this,
                        id,
                        grant,
                        onLocalDescription = { type, sdp ->
                            main.post {
                                if (!stopped && RemoteDesktopCapture.currentId() == id) {
                                    request.onDescription(type, sdp)
                                }
                            }
                        },
                        onState = { state ->
                            main.post {
                                if (state !in setOf("connecting", "connected")) {
                                    shutdown(state)
                                } else if (!stopped) {
                                    if (state == "connected") {
                                        if (!mediaConnected && request.audio != null && Build.VERSION.SDK_INT >= 29) {
                                            request.audio.start(this, rtc?.projection()) {
                                                main.post {
                                                    if (!stopped) manager.notify(1803, Notification.Builder(this, "remote_screen")
                                                        .setSmallIcon(R.drawable.ic_handover)
                                                        .setContentTitle("Sharing screen. Playback audio unavailable.")
                                                        .setOngoing(true)
                                                        .addAction(Notification.Action.Builder(null, "Stop sharing", stop).build())
                                                        .build())
                                                }
                                            }
                                        }
                                        mediaConnected = true
                                        RemoteDesktopCapture.connected(id)
                                    }
                                    request.onState(state)
                                }
                            }
                        },
                        onRemoteInput = { bytes ->
                            if (!stopped && RemoteDesktopCapture.currentId() == id) {
                                request.onInput(bytes)
                            }
                        },
                    )
                } catch (_: Exception) {
                    main.post { shutdown("capture-start-failed") }
                    return@execute
                }
                main.post {
                    if (stopped || sessionId != id) {
                        RemoteDesktopRtcSession.initExecutor.execute { created.stop() }
                        return@post
                    }
                    rtc = created
                    created.setVideoEnabled(previewEnabled)
                    created.createOffer()
                    pendingAnswer?.let { sdp ->
                        pendingAnswer = null
                        created.setRemoteDescription("answer", sdp)
                    }
                }
            }
        } catch (_: Exception) {
            shutdown("capture-start-failed")
        }
        return START_NOT_STICKY
    }

    private fun shutdown(state: String) {
        if (stopped) return
        stopped = true
        sessionId?.let(RemoteDesktopCapture::revokeInput)
        val id = sessionId
        sessionId = null
        val capture = rtc
        rtc = null
        // Never join the capturer's thread from its own callback.
        Thread({
            try {
                capture?.stop()
            } finally {
                main.post {
                    if (id != null) RemoteDesktopCapture.finish(id, state)
                    stopForeground(STOP_FOREGROUND_REMOVE)
                    stopSelf()
                }
            }
        }, "handover-screen-stop").start()
    }

    override fun onDestroy() {
        shutdown("closed")
        super.onDestroy()
    }
}
