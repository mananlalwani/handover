package org.handover.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.net.Uri
import android.net.ConnectivityManager
import android.net.Network
import android.os.IBinder

/** Owns the native transport while the user has enabled Handover connectivity. */
class HandoverForegroundService : Service() {
    private var laptopAudioId: String? = null
    private val connectionNotice = ConnectionNotice()
    private lateinit var batteryObserver: BatteryObserver
    private lateinit var mediaObserver: MediaObserver
    private lateinit var transport: NativeTransport
    private lateinit var connectivityManager: ConnectivityManager
    private lateinit var tailscaleMonitor: TailscaleNetworkMonitor
    private lateinit var connectivityCallback: ConnectivityManager.NetworkCallback
    private val sharePrepExecutor = java.util.concurrent.Executors.newSingleThreadExecutor { r ->
        Thread(r, "handover-share-prep").apply { isDaemon = true }
    }

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel(this)
        updateAudioNotification(null)
        transport = NativeTransport(applicationContext)
        connectivityManager = getSystemService(ConnectivityManager::class.java)
        connectivityCallback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                transport.publishConnectivity()
                transport.networkChanged()
            }
            override fun onLost(network: Network) {
                transport.publishConnectivity()
                // Losing default status does not necessarily remove the underlying network.
                transport.networkChanged(network.takeIf { connectivityManager.getNetworkCapabilities(it) == null })
            }
            override fun onLinkPropertiesChanged(network: Network, properties: android.net.LinkProperties) {
                transport.networkChanged()
            }
            override fun onCapabilitiesChanged(network: Network, capabilities: android.net.NetworkCapabilities) {
                transport.publishConnectivity()
            }
        }
        connectivityManager.registerDefaultNetworkCallback(connectivityCallback)
        activeService = this
        activeTransport = transport
        HandoverNotificationService.transport = transport
        MediaObserver.transport = transport
        transport.start()
        if (visibleUiCount.get() > 0) transport.onUiVisibilityChanged(true)
        tailscaleMonitor = TailscaleNetworkMonitor(
            this,
            vpnAddressesChanged = { transport.realtimeAudio.vpnAddresses = it },
            changed = { lost -> transport.networkChanged(lost) },
        )
        tailscaleMonitor.start()
        batteryObserver = BatteryObserver(this) { reading ->
            transport.publishBattery(reading)
        }
        batteryObserver.start()
        mediaObserver = MediaObserver(this)
        mediaObserver.start()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = when (intent?.action) {
        ACTION_STOP_AUDIO -> transport.setLaptopAudioStreaming(false).let { START_STICKY }
        ACTION_PAIR -> transport.approvePair(intent.getStringExtra(EXTRA_CODE).orEmpty()).let { START_STICKY }
        ACTION_REVOKE -> transport.revoke().let { START_STICKY }
        ACTION_SEARCH_DESKTOPS -> transport.nearby.retry().let { START_STICKY }
        ACTION_SELECT_DESKTOP -> transport.selectNearby(intent.getStringExtra("desktop").orEmpty()).let { START_STICKY }
        ACTION_CONNECT_QR -> transport.connectQr(intent.getStringExtra("invitation").orEmpty()).let { START_STICKY }
        ACTION_CONNECT -> transport.connectTo(intent.getStringExtra(EXTRA_ADDRESS).orEmpty()).let { START_STICKY }
        ACTION_SHARE_URL -> {
            if (!transport.shareUrl(intent.getStringExtra(EXTRA_URL).orEmpty(),
                    intent.getStringExtra(EXTRA_EXPECTED_PEER).orEmpty(), intent.getStringExtra(Intent.EXTRA_TITLE))) {
                sendBroadcast(Intent(ACTION_SHARE_QUEUE_FAILED).setPackage(packageName))
            }
            START_STICKY
        }
        ACTION_SHARE_FILE -> {
            val uri = intent.getParcelableExtra<Uri>(EXTRA_URI)
            if (uri == null) {
                sendBroadcast(Intent(ACTION_SHARE_QUEUE_FAILED).setPackage(packageName))
            } else {
                val expectedPeer = intent.getStringExtra(EXTRA_EXPECTED_PEER).orEmpty()
                val expectedName = intent.getStringExtra(EXTRA_NAME).orEmpty()
                if (!sharePrepExecutor.isShutdown) {
                    runCatching {
                        sharePrepExecutor.execute {
                            transport.shareFile(uri, expectedPeer, expectedName)
                        }
                    }
                }
            }
            START_STICKY
        }
        ACTION_SEND_CLIPBOARD -> transport.sendClipboardToLinux().let { START_STICKY }
        else -> START_STICKY
    }

    override fun onDestroy() {
        batteryObserver.stop()
        mediaObserver.stop()
        connectivityManager.unregisterNetworkCallback(connectivityCallback)
        tailscaleMonitor.stop()
        if (activeTransport === transport) activeTransport = null
        if (activeService === this) activeService = null
        sharePrepExecutor.shutdownNow()
        transport.stop()
        if (HandoverNotificationService.transport === transport) {
            HandoverNotificationService.transport = null
        }
        if (MediaObserver.transport === transport) {
            MediaObserver.transport = null
        }
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun updateAudioNotification(id: String?) {
        laptopAudioId = id
        val state = if (id == null) null else activeTransport?.laptopAudioStatus()?.optString("state")
        connectionNotice.update(id != null, state) { title ->
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                val connected = android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                val types = if (id == null) connected else connected or android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
                startForeground(NOTIFICATION_ID, notification(title), types)
            } else {
                startForeground(NOTIFICATION_ID, notification(title))
            }
        }
    }

    private fun notification(title: String): Notification = Notification.Builder(this, CHANNEL_ID)
        .setContentTitle(title)
        .setContentText(if (laptopAudioId != null) "Using the phone media output" else "Waiting for a trusted desktop connection")
        .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
        .setOnlyAlertOnce(true)
        .setOngoing(laptopAudioId != null)
        .addAction(Notification.Action.Builder(
            null,
            "Send clipboard",
            PendingIntent.getService(
                this,
                2,
                Intent(this, HandoverForegroundService::class.java).setAction(ACTION_SEND_CLIPBOARD),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            ),
        ).build())
        .apply {
            if (laptopAudioId != null) addAction(Notification.Action.Builder(null, "Stop audio",
                PendingIntent.getService(this@HandoverForegroundService, 3,
                    Intent(this@HandoverForegroundService, HandoverForegroundService::class.java).setAction(ACTION_STOP_AUDIO),
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)).build())
        }
        .build()

    companion object {
        @Volatile private var activeService: HandoverForegroundService? = null
        private val visibleUiCount = java.util.concurrent.atomic.AtomicInteger(0)
        internal fun setUiVisible(visible: Boolean) {
            val count = if (visible) visibleUiCount.incrementAndGet()
            else visibleUiCount.updateAndGet { (it - 1).coerceAtLeast(0) }
            activeTransport?.onUiVisibilityChanged(count > 0)
        }
        internal fun audioStarted(id: String) {
            android.os.Handler(android.os.Looper.getMainLooper()).post { activeService?.updateAudioNotification(id) }
        }
        internal fun audioStopped(id: String) {
            android.os.Handler(android.os.Looper.getMainLooper()).post {
                activeService?.let { if (it.laptopAudioId == id) it.updateAudioNotification(null) }
            }
        }
        const val ACTION_STOP_AUDIO = "org.handover.android.STOP_AUDIO"
        @Volatile private var activeTransport: NativeTransport? = null
        internal fun webcamTransport() = activeTransport?.takeIf { it.webcamSupported }
        internal fun microphoneTransport() = activeTransport?.takeIf { it.microphoneSupported }
        internal fun desktopTransport(): RemoteDesktopTransport? = activeTransport?.remoteDesktop
        fun requestDevUpdate(): Boolean = activeTransport?.requestDevUpdate() == true
        fun devUpdateNotice(): String = activeTransport?.devUpdateNotice.orEmpty()
        fun refreshCallsIfRunning() { activeTransport?.refreshCalls() }
        fun presentation(action: String, deltaX: Int = 0, deltaY: Int = 0) {
            activeTransport?.presentationControl(action, deltaX, deltaY)
        }
        fun volume(action: String) { activeTransport?.volumeControl(action) }
        fun laptopAudioStatus(): org.json.JSONObject? = activeTransport?.laptopAudioStatus()
        // The transport replaces this snapshot on updates. UI consumers only read it.
        internal fun laptopAudioControls(): org.json.JSONObject? = activeTransport?.confirmedAudioControls
        fun requestLaptopAudioControls(): Boolean = activeTransport?.requestLaptopAudioControls() == true
        fun configureLaptopAudio(change: org.json.JSONObject): Boolean =
            activeTransport?.requestLaptopAudioControls(change) == true
        fun setLaptopAudioProfile(profile: String): Boolean = activeTransport?.setLaptopAudioProfile(profile) == true
        internal val audioStatusListeners = java.util.concurrent.CopyOnWriteArraySet<Runnable>()

        internal fun audioStatusChanged(stateChanged: Boolean) {
            // Diagnostics arrive throughout playback. With the UI closed they
            // only need to update the snapshot, without waking the main thread.
            if (!stateChanged && audioStatusListeners.isEmpty()) return
            android.os.Handler(android.os.Looper.getMainLooper()).post {
                if (stateChanged) activeService?.let { it.updateAudioNotification(it.laptopAudioId) }
                audioStatusListeners.forEach { it.run() }
            }
        }
        fun setLaptopAudioStreaming(enabled: Boolean): Boolean =
            activeTransport?.setLaptopAudioStreaming(enabled) == true
        fun listenDuringCall(enabled: Boolean): Boolean = activeTransport?.listenDuringCall(enabled) == true
        fun toggleLaptopPlayback(): Boolean {
            val id = activeService?.laptopAudioId ?: return false
            return activeTransport?.toggleLaptopPlayback(id) == true
        }
        fun remoteInput(action: String, deltaX: Int = 0, deltaY: Int = 0,
                        button: Int = 0, text: String? = null) {
            activeTransport?.remoteInput(action, deltaX, deltaY, button, text)
        }
        fun syncContacts() {
            val transport = activeTransport ?: return
            Thread({ transport.requestContactsSync() }, "handover-contacts-sync")
                .apply { isDaemon = true }.start()
        }
        internal fun returnCapture(request: PhoneCapture.Request, file: java.io.File) = activeTransport?.returnCapture(request, file) == true
        internal fun refreshPhotoImports(verify: Boolean = false) { activeTransport?.photoImports?.refresh(verify) }
        internal fun importStatus(): String = activeTransport?.photoImports?.status ?: "Waiting for the desktop"
        fun sendClipboard() { activeTransport?.sendClipboardToLinux() }
        fun sendAutomaticClipboard() { activeTransport?.sendAutomaticClipboardToLinux() }
        fun browseLinux(path: String): Boolean = activeTransport?.requestLinuxDirectory(path) == true
        fun runLinuxCommand(name: String): Boolean = activeTransport?.runLinuxCommand(name) == true
        fun requestLinuxCommands(): Boolean = activeTransport?.requestLinuxCommands() == true
        fun setClipboardSync(enabled: Boolean) { activeTransport?.setClipboardSync(enabled) }
        fun clipboardSyncEnabled(): Boolean = activeTransport?.clipboardSyncEnabled() == true
        fun setOverlayAssist(enabled: Boolean) { activeTransport?.setOverlayAssist(enabled) }
        fun overlayAssistEnabled(): Boolean = activeTransport?.overlayAssistEnabled() == true
        fun overlayPermissionGranted(): Boolean =
            activeTransport?.overlayPermissionGranted() == true
        fun requestDesktopAwake(inhibit: Boolean) { activeTransport?.requestDesktopAwake(inhibit) }
        fun desktopAwakeRequested(): Boolean = activeTransport?.desktopAwakeRequested() == true
        fun phoneAwakeHeld(): Boolean = activeTransport?.phoneAwakeHeld() == true
        fun connectionState(): String = activeTransport?.connectionState() ?: "offline"

        fun startIfPaired(context: android.content.Context) {
            if (!NativeTransport.shouldAutoStartService(NativeTransport.trustedPeerFingerprint(context))) {
                return
            }
            val intent = Intent(context, HandoverForegroundService::class.java)
            runCatching { context.startForegroundService(intent) }
        }

        const val ACTION_PAIR = "org.handover.android.PAIR"
        const val ACTION_REVOKE = "org.handover.android.REVOKE"
        internal fun nearbyDesktops(): List<NearbyDesktop> = activeTransport?.nearby?.snapshot().orEmpty()
        internal fun discoveryStatus(): String = activeTransport?.nearby?.status ?: "idle"
        const val ACTION_SEARCH_DESKTOPS = "org.handover.android.SEARCH_DESKTOPS"
        const val ACTION_SELECT_DESKTOP = "org.handover.android.SELECT_DESKTOP"
        const val ACTION_CONNECT_QR = "org.handover.android.CONNECT_QR"
        const val ACTION_CONNECT = "org.handover.android.CONNECT"
        const val EXTRA_CODE = "code"
        const val EXTRA_ADDRESS = "address"
        internal const val EXTRA_EXPECTED_PEER = "expected_peer"
        internal const val EXTRA_NAME = "confirmed_name"
        const val ACTION_SHARE_URL = "org.handover.android.SHARE_URL"
        const val ACTION_SHARE_FILE = "org.handover.android.SHARE_FILE"
        const val ACTION_SHARE_QUEUE_FAILED = "org.handover.android.SHARE_QUEUE_FAILED"
        const val ACTION_SEND_CLIPBOARD = "org.handover.android.SEND_CLIPBOARD"
        const val EXTRA_URL = "url"
        const val EXTRA_URI = "uri"
        private const val CHANNEL_ID = "handover_connection"

        private fun createNotificationChannel(context: android.content.Context) {
            context.getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Handover connection", NotificationManager.IMPORTANCE_LOW),
            )
        }

        internal fun connectionNotificationSettings(context: android.content.Context): Intent {
            createNotificationChannel(context)
            return Intent(android.provider.Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, context.packageName)
                .putExtra(android.provider.Settings.EXTRA_CHANNEL_ID, CHANNEL_ID)
        }
        private const val NOTIFICATION_ID = 1
    }
}

/** Only publish changes to the visible status or foreground service type. */
internal class ConnectionNotice {
    private enum class Status(val title: String) {
        READY("Handover is ready"),
        INTERRUPTED("Laptop audio interrupted"),
        RECONNECTING("Reconnecting laptop audio"),
        PLAYING("Playing laptop audio"),
    }

    private var posted: Status? = null

    fun update(active: Boolean, state: String?, publish: (String) -> Unit) {
        val next = when {
            !active -> Status.READY
            state == "suspended" -> Status.INTERRUPTED
            state == "reconnecting" -> Status.RECONNECTING
            else -> Status.PLAYING
        }
        if (next == posted) return
        publish(next.title)
        posted = next
    }
}
