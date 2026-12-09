package org.handover.android

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.ComponentName
import android.content.ContentResolver
import android.content.ContentValues
import android.net.Uri
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.media.RingtoneManager
import android.net.nsd.NsdManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.Handler
import android.os.Looper
import android.os.Environment
import android.provider.MediaStore
import android.provider.ContactsContract
import android.util.Log
import android.util.Base64
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import java.io.ByteArrayOutputStream
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.EOFException
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.InetAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.SecureRandom
import java.security.MessageDigest
import java.security.cert.X509Certificate
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.ConcurrentHashMap
import java.util.UUID
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager
import org.handover.android.DeviceIdentityStore.Companion.fingerprint

/** Native Handover transport. Frames are 4-byte big-endian length + UTF-8 JSON, max 64 KiB. */
class NativeTransport(internal val context: Context) {
    internal val callObserver = CallObserver(context) { frame ->
        handleAudioCallPhase(frame.optString("phase"))
        if (serverFingerprint != null) send(frame)
    }
    private var previousAudioCallPhase = "unknown"
    private fun handleAudioCallPhase(phase: String) {
        val callEnded = phase == "idle" && previousAudioCallPhase in listOf("ringing", "off_hook")
        previousAudioCallPhase = phase
        realtimeAudio.setCallActive(phase in listOf("ringing", "off_hook"))
        if (callEnded) realtimeAudio.resumeAfterCall()
    }
    @Volatile internal var managedAudioServer = false
    @Volatile internal var audioControlsServer = false
    @Volatile internal var confirmedAudioStatus: JSONObject? = null
    @Volatile internal var confirmedAudioControls: JSONObject? = null
    @Volatile internal var audioControlsSessionRequested = false
    @Volatile internal var lastAudioRequestId: String? = null
    @Volatile internal var audioRequestNotice = ""
    @Volatile internal var remoteDesktopHostSupported = false
    @Volatile internal var devUpdateRequestId: String? = null
    @Volatile internal var devUpdateNotice = ""
    internal fun requestDevUpdate(): Boolean {
        if (BuildConfig.BUILD_TYPE != "dev" || serverFingerprint == null || devUpdateRequestId != null) return false
        val expected = pairedOutput() ?: return false
        @Suppress("DEPRECATION")
        val installed = context.packageManager.getPackageInfo(context.packageName, 0)
        val code = if (android.os.Build.VERSION.SDK_INT >= 28) installed.longVersionCode else installed.versionCode.toLong()
        val id = java.util.UUID.randomUUID().toString().replace("-", "")
        devUpdateRequestId = id
        devUpdateNotice = "Requesting the latest Dev build from your laptop…"
        val queued = sendTo(expected, JSONObject().put("type", "dev_update_request").put("protocol", 1)
            .put("request_id", id).put("installed_version", code))
        if (!queued) { devUpdateRequestId = null; return false }
        android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
            if (devUpdateRequestId == id) {
                devUpdateRequestId = null
                devUpdateNotice = "No Dev build response. Check the laptop connection."
                broadcast(ACTION_DEV_UPDATE, JSONObject())
            }
        }, 30_000)
        return true
    }
    internal val remoteDesktop = RemoteDesktopTransport(this, context)
    internal val laptopAudio = LaptopAudioReceiver(this)
    internal val realtimeAudio = LaptopRealtimeAudio(context,
        sendAnswer = { id, sdp -> send(JSONObject().put("type", "audio_rtc_answer")
            .put("protocol", 1).put("stream_id", id).put("sdp", sdp)) },
        playing = { id ->
            HandoverForegroundService.audioStarted(id)
            send(JSONObject().put("type", "audio_playing").put("protocol", 1).put("stream_id", id))
        },
        stopped = { id ->
            HandoverForegroundService.audioStopped(id)
            if (!managedAudioServer) send(JSONObject().put("type", "audio_stop").put("protocol", 1).put("stream_id", id))
        },
        stateChanged = { id, state ->
            if (managedAudioServer) send(JSONObject().put("type", "audio_receiver_state").put("protocol", 1)
                .put("stream_id", id).put("state", state))
        },
        diagnostics = { id, value ->
            if (managedAudioServer) send(JSONObject().put("type", "audio_diagnostics").put("protocol", 1)
                .put("stream_id", id).put("diagnostics", value))
        })
    internal fun setLaptopAudioStreaming(enabled: Boolean): Boolean {
        if (!enabled) {
            // One durable pending stop, including when the control link is down.
            val request = UUID.randomUUID().toString().replace("-", "")
            lastAudioRequestId = request
            audioRequestNotice = "Stop requested; waiting for laptop confirmation."
            preferences.edit().putString("audio_pause_request", request).commit()
            stopLaptopAudio()
            if (connectionState() == "connected" && serverFingerprint != null) {
                send(JSONObject().put("type", "audio_stream_set").put("protocol", 1).put("enabled", false).put("request_id", request))
            }
            return true
        }
        if (connectionState() != "connected" || serverFingerprint == null) return false
        preferences.edit().remove("audio_pause_request").apply()
        val request = UUID.randomUUID().toString().replace("-", "")
        lastAudioRequestId = request
        audioRequestNotice = "Start requested; waiting for laptop confirmation."
        return send(JSONObject().put("type", "audio_stream_set")
            .put("protocol", 1).put("enabled", true).put("request_id", request))
    }
    internal fun setLaptopAudioProfile(profile: String): Boolean {
        if (!managedAudioServer || connectionState() != "connected" || profile !in listOf("balanced", "music", "low_delay")) return false
        val request = UUID.randomUUID().toString().replace("-", "")
        lastAudioRequestId = request
        audioRequestNotice = "Preset requested; waiting for laptop confirmation."
        return send(JSONObject().put("type", "audio_profile_set").put("protocol", 1).put("profile", profile).put("request_id", request))
    }
    internal fun laptopAudioStatus(): JSONObject? = confirmedAudioStatus?.let { JSONObject(it.toString()).put("request_notice", audioRequestNotice) }

    internal fun laptopAudioControls(): JSONObject? = confirmedAudioControls?.let { JSONObject(it.toString()) }

    internal fun requestLaptopAudioControls(change: JSONObject? = null): Boolean {
        if (connectionState() != "connected" || serverFingerprint == null || !audioControlsServer) return false
        val requestId = UUID.randomUUID().toString().replace("-", "")
        val message = JSONObject().put("type", "audio_controls_request").put("protocol", 1)
            .put("request_id", requestId)
        change?.let { message.put("change", JSONObject(it.toString())) }
        return send(message)
    }

    internal fun toggleLaptopPlayback(id: String): Boolean {
        if (connectionState() != "connected" || serverFingerprint == null || !isTransferId(id)) return false
        return send(JSONObject().put("type", "audio_playback_toggle")
            .put("protocol", 1).put("stream_id", id))
    }
    internal fun listenDuringCall(enabled: Boolean): Boolean = realtimeAudio.listenDuringCall(enabled)

    internal fun stopLaptopAudio(id: String? = null) {
        laptopAudio.stop(id)
        realtimeAudio.stop(id)
    }
    internal val identity = DeviceIdentityStore(context)
    internal val nsd = context.getSystemService(NsdManager::class.java)
    internal val multicastLock = context.getSystemService(WifiManager::class.java)
        .createMulticastLock("handover-discovery").apply { setReferenceCounted(false) }
    internal val executor: ExecutorService = Executors.newSingleThreadExecutor()
    internal val writerExecutor = ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS,
        ArrayBlockingQueue(32), ThreadPoolExecutor.AbortPolicy())
    internal val fileTransfers by lazy { PhoneFileTransfers(this) }
    internal val receivedDownloadQuota = ReceivedDownloadQuota(context)
    @Volatile internal var volumeControlServer = false
    internal val fileRequestWorkers = ThreadPoolExecutor(2, 2, 0, TimeUnit.MILLISECONDS,
        ArrayBlockingQueue(8), { r -> Thread(r, "handover-file-request").apply { isDaemon = true } }, ThreadPoolExecutor.AbortPolicy())
    internal val fileRequestAborts = java.util.concurrent.ConcurrentHashMap.newKeySet<java.io.Closeable>()
    internal val fileRequestTemps = java.util.concurrent.ConcurrentHashMap.newKeySet<java.io.File>()
    internal val fileRequestSlots = java.util.concurrent.Semaphore(8)
    internal val fileRequestTimeout = java.util.concurrent.Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "handover-file-timeout").apply { isDaemon = true } }
    private val connectionTimeout = java.util.concurrent.ScheduledThreadPoolExecutor(1) { r ->
        Thread(r, "handover-connection-timeout").apply { isDaemon = true }
    }.apply { removeOnCancelPolicy = true }
    internal val transferExpiry = Executors.newSingleThreadScheduledExecutor()
    internal val pendingTransfers = ConcurrentHashMap<String, PendingTransfer>()
    internal val preferences = context.getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
    @Volatile internal var socket: SSLSocket? = null
    @Volatile internal var output: BufferedOutputStream? = null
    internal val outputLock = Any()
    internal class OutputSession(
        val socket: SSLSocket,
        val stream: BufferedOutputStream,
        val fingerprint: String,
        val generation: Long,
    ) {
        val closing = AtomicBoolean()
    }
    @Volatile private var outputSession: OutputSession? = null
    internal val contactsBatchQueued = AtomicBoolean(false)
    @Volatile internal var serverId: String? = null
    @Volatile internal var serverFingerprint: String? = null
    @Volatile internal var pendingCode: String? = null
    @Volatile internal var approvalGranted = false
    @Volatile internal var contactsChunkedSupported = false
    @Volatile internal var ownNonce: String? = null
    @Volatile internal var serverCommit: String? = null
    internal val pairingLock = Any()
    private val connectionGeneration = java.util.concurrent.atomic.AtomicLong()
    internal val nearby = NearbyDesktops(this)
    @Volatile internal var qrFingerprint: String? = null
    private val targets = ConnectionTargets<android.net.Network>()
    private val reconnectSignal = Object()
    private var networkRevision = 0L
    @Volatile private var attemptSocket: Socket? = null
    @Volatile private var connectionNetwork: android.net.Network? = null
    @Volatile private var activeTarget: ConnectionTargets.Target<android.net.Network>? = null
    @Volatile internal var endpoint: Pair<InetAddress, Int>? = null
    @Volatile internal var workerStarted = false
    @Volatile internal var remoteClipboardHash: String? = null
    @Volatile internal var connectionStatus = "offline"
    @Volatile internal var running = false
    internal var clipboardListener: android.content.ClipboardManager.OnPrimaryClipChangedListener? = null
    @Volatile internal var clipboardLogProcess: Process? = null
    internal val clipboardLogLock = Any()
    internal var clipboardLogGeneration = 0L
    internal var wakeLock: android.os.PowerManager.WakeLock? = null
    internal var connectionWakeLock: android.os.PowerManager.WakeLock? = null

    /** Reconnects to a stored endpoint after a restart when already paired. */
    fun connectToSavedEndpoint() = synchronized(pairingLock) {
        if (serverFingerprint == null || trustedPeerFingerprint(context) != serverFingerprint) return@synchronized
        preferences.getStringSet("saved_endpoints", emptySet()).orEmpty().sorted().forEach { raw ->
            parseEndpoint(raw)?.let { targets.add(ConnectionTargets.Target(it)) }
        }
        preferences.getString("qr_endpoints", null)?.let { raw ->
            PairingInvitation.parse(raw, if (BuildConfig.BUILD_TYPE == "dev") "dev" else "stable")?.let { invitation ->
                if (invitation.fingerprint == serverFingerprint) {
                    invitation.endpoints.forEach { address ->
                        parseEndpoint(address)?.let { targets.add(ConnectionTargets.Target(it)) }
                    }
                }
            }
        }
        val manual = preferences.getString(MANUAL_ENDPOINT_KEY, null)
        val last = preferences.getString(LAST_ENDPOINT_KEY, null)
        manual?.let { parseEndpoint(it) }?.let { targets.add(ConnectionTargets.Target(it), prefer = true) }
        last?.let { parseEndpoint(it) }?.let { targets.add(ConnectionTargets.Target(it), prefer = true) }
        wakeReconnect()
    }

    fun start() {
        transferExpiry.scheduleWithFixedDelay({ expireTransfers() }, TRANSFER_SWEEP_MS,
            TRANSFER_SWEEP_MS, TimeUnit.MILLISECONDS)
        serverFingerprint = preferences.getString(PIN_KEY, null)
        configureClipboardSync(preferences.getBoolean(CLIPBOARD_SYNC_KEY, false))
        running = true
        nearby.start()
        if (serverFingerprint != null) holdConnectionWakeLock()
        connectToSavedEndpoint()
        startWorker()
    }

    fun refreshCalls() = callObserver.refresh()

    fun stop() {
        remoteDesktop.close()
        RemoteDesktopCapture.currentId()?.let(RemoteDesktopCapture::cancel)
        stopLaptopAudio()
        running = false
        contactsChunkedSupported = false
        releaseWakeLock()
        releaseConnectionWakeLock()
        synchronized(clipboardLogLock) {
            clipboardLogGeneration++
            clipboardLogProcess?.destroy()
            clipboardLogProcess = null
        }
        clipboardListener?.let {
            context.getSystemService(android.content.ClipboardManager::class.java)
                .removePrimaryClipChangedListener(it)
        }
        clipboardListener = null
        callObserver.stop()
        nearby.stop()
        if (multicastLock.isHeld) multicastLock.release()
        endpoint = null
        targets.clear()
        wakeReconnect()
        val pendingAttempt = attemptSocket
        val activeSocket = socket
        socket = null
        output = null
        outputSession = null
        closeSocketQuietly(pendingAttempt, activeSocket)
        executor.shutdownNow()
        val aborts = fileRequestAborts.toList()
        fileRequestAborts.clear()
        val temps = fileRequestTemps.toList()
        fileRequestTemps.clear()
        Thread {
            fileTransfers.close()
            aborts.forEach { runCatching { it.close() } }
            temps.forEach { it.delete() }
        }.apply { name = "handover-file-cleanup"; isDaemon = true; start() }
        fileRequestWorkers.shutdownNow()
        fileRequestTimeout.shutdownNow()
        connectionTimeout.shutdownNow()
        writerExecutor.shutdownNow()
        failPendingTransfers(TRANSFER_DISCONNECTED)
        transferExpiry.shutdownNow()
    }

    fun connectionState(): String = connectionStatus

    /** Hold or release the phone screen at the desktop's request. True
     * means the wake lock changed as asked, never a battery guarantee. The
     * lock is best-effort, dim-level, and times out after ten minutes; the
     * desktop re-requests for longer sessions. */
    @Suppress("DEPRECATION")
    fun setPhoneAwake(inhibit: Boolean): Boolean = runCatching {
        if (inhibit) {
            if (wakeLock?.isHeld != true) {
                wakeLock = context.getSystemService(android.os.PowerManager::class.java)
                    .newWakeLock(android.os.PowerManager.SCREEN_DIM_WAKE_LOCK, "Handover:keep-awake")
                    .apply {
                        setReferenceCounted(false)
                        acquire(10 * 60 * 1000L)
                    }
            }
        } else {
            releaseWakeLock()
        }
        true
    }.getOrDefault(false)

    fun phoneAwakeHeld(): Boolean = wakeLock?.isHeld == true

    internal fun releaseWakeLock() {
        runCatching { if (wakeLock?.isHeld == true) wakeLock?.release() }
        wakeLock = null
    }

    /** Ask the paired desktop to hold (or release) its idle inhibitor. The
     * daemon reports the outcome to desktop clients; the phone switch only
     * records the requested state. */
    fun requestDesktopAwake(inhibit: Boolean) {
        preferences.edit().putBoolean(DESKTOP_AWAKE_KEY, inhibit).apply()
        if (serverFingerprint == null) return
        send(JSONObject().put("type", "screensaver_control").put("protocol", 1)
            .put("request_id", java.util.UUID.randomUUID().toString().replace("-", ""))
            .put("inhibit", inhibit))
    }

    fun desktopAwakeRequested(): Boolean = preferences.getBoolean(DESKTOP_AWAKE_KEY, false)




    internal fun selectNearby(key: String, reconnect: Boolean = true): Boolean {
        val selected = nearby.snapshot().firstOrNull { it.key == key } ?: return false
        synchronized(pairingLock) {
            if (!reconnect && serverFingerprint == null) return false
            if (reconnect) cancelConnectionAttempt()
            if (reconnect && serverFingerprint == null) {
                targets.clear()
                qrFingerprint = null
                preferences.edit().remove(MANUAL_ENDPOINT_KEY).remove("qr_endpoints").apply()
            }
            val address = ConnectionAddress(selected.host.hostAddress ?: return false, selected.port)
            targets.add(ConnectionTargets.Target(address, selected.network), prefer = reconnect)
            if (serverFingerprint != null) persistEndpoints()
        }
        if (reconnect) closeSocketQuietly(socket)
        wakeReconnect()
        startWorker()
        return true
    }

    internal fun connectQr(raw: String): Boolean {
        val invitation = PairingInvitation.parse(raw, if (BuildConfig.BUILD_TYPE == "dev") "dev" else "stable") ?: return false
        synchronized(pairingLock) {
            if (serverFingerprint != null && serverFingerprint != invitation.fingerprint) return false
            cancelConnectionAttempt()
            if (serverFingerprint == null) {
                targets.clear()
                preferences.edit().remove(MANUAL_ENDPOINT_KEY).apply()
            }
            invitation.endpoints.reversed().forEach { address ->
                targets.add(ConnectionTargets.Target(requireNotNull(parseEndpoint(address))), prefer = true)
            }
            qrFingerprint = invitation.fingerprint
            preferences.edit().putString("qr_endpoints", raw).apply()
        }
        closeSocketQuietly(socket)
        wakeReconnect()
        startWorker()
        return true
    }

    fun connectTo(rawAddress: String): Boolean {
        val address = parseEndpoint(rawAddress) ?: return false
        synchronized(pairingLock) {
            cancelConnectionAttempt()
            if (serverFingerprint == null) {
                targets.clear()
                qrFingerprint = null
                preferences.edit().remove("qr_endpoints").apply()
            }
            targets.add(ConnectionTargets.Target(address), prefer = true)
            preferences.edit().putString(MANUAL_ENDPOINT_KEY, address.toString()).apply()
            if (serverFingerprint != null) persistEndpoints()
        }
        closeSocketQuietly(socket)
        wakeReconnect()
        startWorker()
        return true
    }

    private fun parseEndpoint(raw: String): ConnectionAddress? =
        ConnectionAddress.parse(raw, if (BuildConfig.BUILD_TYPE == "dev") 24838 else 24837)

    internal fun persistEndpoints() {
        preferences.edit().putStringSet("saved_endpoints", targets.addresses().toSet()).apply()
    }

    private fun cancelConnectionAttempt() {
        connectionGeneration.incrementAndGet()
        closeSocketQuietly(attemptSocket)
    }

    internal fun closeSocketQuietly(vararg sockets: Socket?) {
        val toClose = sockets.filterNotNull()
        if (toClose.isEmpty()) return
        val onMain = runCatching { Looper.myLooper() == Looper.getMainLooper() }.getOrDefault(false)
        if (onMain) {
            Thread({ toClose.forEach { runCatching(it::close) } }, "handover-socket-close")
                .apply { isDaemon = true }.start()
        } else {
            toClose.forEach { runCatching(it::close) }
        }
    }

    private fun wakeReconnect() = synchronized(reconnectSignal) {
        networkRevision++
        reconnectSignal.notifyAll()
    }

    internal fun networkChanged(lost: android.net.Network? = null) {
        if (lost != null) {
            targets.removeNetwork(lost)
            if (connectionNetwork == lost) {
                closeSocketQuietly(attemptSocket, socket)
            }
        }
        wakeReconnect()
    }

    private fun awaitReconnect(revision: Long) = synchronized(reconnectSignal) {
        if (running && networkRevision == revision) reconnectSignal.wait(RECONNECT_DELAY_MS)
    }

    @Synchronized internal fun startWorker() {
        if (!workerStarted) {
            workerStarted = true
            executor.execute { connectionLoop() }
        }
    }

    fun approvePair(code: String) {
        synchronized(pairingLock) {
            if (code != pendingCode || serverId == null) return
            approvalGranted = true
        }
        sendPairing(JSONObject().put("type", "pair_confirm").put("protocol", 1).put("code", code))
    }

    fun revoke() = clearPairing(notifyPeer = true)

    internal fun clearPairing(notifyPeer: Boolean = false) {
        val previous = synchronized(pairingLock) {
            val paired = pairedOutput()
            val oldSocket = socket
            cancelConnectionAttempt()
            preferences.edit().remove(PIN_KEY).remove(LAST_ENDPOINT_KEY).remove(MANUAL_ENDPOINT_KEY)
                .remove("qr_endpoints").remove("saved_endpoints").remove(PENDING_CODE_KEY).apply()
            serverFingerprint = null
            qrFingerprint = null
            targets.clear()
            endpoint = null
            pendingCode = null
            approvalGranted = false
            serverId = null
            serverCommit = null
            ownNonce = null
            contactsChunkedSupported = false
            oldSocket to paired
        }
        stopLaptopAudio()
        remoteDesktop.close()
        RemoteDesktopCapture.currentId()?.let(RemoteDesktopCapture::cancel)
        releaseWakeLock()
        releaseConnectionWakeLock()
        if (running) nearby.start()
        val (oldSocket, oldSession) = previous
        val queued = notifyPeer && oldSession != null && enqueue {
            try {
                synchronized(outputLock) {
                    write(oldSession.stream, JSONObject().put("type", "revoke").put("protocol", 1))
                }
            } catch (_: IOException) {
                // The peer may already be offline. The local pin is gone.
            } finally {
                runCatching { oldSocket?.close() }
            }
        }
        if (!queued) closeSocketQuietly(oldSocket)
        broadcast(ACTION_REVOKED, JSONObject())
    }

    fun publishBattery(reading: BatteryReading) {
        if (serverFingerprint == null) return
        send(JSONObject().put("type", "battery").put("protocol", 1)
            .put("percentage", reading.percentage).put("charging", reading.charging))
    }

    fun publishConnectivity() {
        if (serverFingerprint == null) return
        val manager = context.getSystemService(ConnectivityManager::class.java)
        val network = manager.activeNetwork
        val capabilities = network?.let(manager::getNetworkCapabilities)
        val transport = when {
            capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
            capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
            capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
            capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_BLUETOOTH) == true -> "bluetooth"
            capabilities != null -> "other"
            else -> "none"
        }
        send(JSONObject().put("type", "connectivity").put("protocol", 1)
            .put("transport", transport)
            .put("validated", capabilities?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true)
            .put("metered", capabilities?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) != true))
    }

    fun presentationControl(action: String, deltaX: Int = 0, deltaY: Int = 0): Boolean {
        if (serverFingerprint == null || action !in setOf(
                "previous", "next", "start", "stop", "fullscreen", "blank", "pointer_move", "pointer_click",
            )) return false
        send(JSONObject().put("type", "presentation_control").put("protocol", 1)
            .put("action", action).put("delta_x", deltaX).put("delta_y", deltaY))
        return true
    }

    fun volumeControl(action: String): Boolean {
        if (serverFingerprint == null || action !in setOf("up", "down", "toggle_mute")) return false
        send(JSONObject().put("type", "volume_control").put("protocol", 1).put("action", action))
        return true
    }

    fun remoteInput(action: String, deltaX: Int = 0, deltaY: Int = 0,
                    button: Int = 0, text: String? = null): Boolean {
        if (serverFingerprint == null || action !in setOf("move", "click", "scroll", "type")) return false
        if (!isWithinRemoteInputBounds(deltaX, deltaY) ||
            button !in 0..5 || (text?.toByteArray(Charsets.UTF_8)?.size ?: 0) > 512) return false
        send(JSONObject().put("type", "remote_input_control").put("protocol", 1)
            .put("action", action).put("delta_x", deltaX).put("delta_y", deltaY)
            .put("button", button).apply { if (text != null) put("text", text) })
        return true
    }








    /** Never send notification content before the peer is authenticated. */
    fun publishNotification(notification: WireNotification) {
        if (serverFingerprint == null) return
        if (!HandoverNotificationService.isValidKey(notification.key)) return
        send(HandoverNotificationService.postJson(notification))
    }

    fun retractNotification(key: String) {
        if (serverFingerprint == null) return
        if (!HandoverNotificationService.isValidKey(key)) return
        send(JSONObject().put("type", "notification_removed").put("protocol", 1).put("key", key))
    }

    fun syncNotifications(enabled: Boolean, notifications: List<WireNotification>) {
        if (serverFingerprint == null) return
        if (!enabled && notifications.isNotEmpty()) return
        send(HandoverNotificationService.syncJson(enabled, notifications.take(64)))
    }

    /** Never send media state before the peer is authenticated. */
    fun publishMedia(session: WireMediaSession) {
        if (serverFingerprint == null) return
        if (!MediaObserver.isValidPlayer(session.player)) return
        send(MediaObserver.postJson(session))
    }

    fun retractMedia(player: String) {
        if (serverFingerprint == null) return
        if (!MediaObserver.isValidPlayer(player)) return
        send(JSONObject().put("type", "media_removed").put("protocol", 1).put("player", player))
    }

    fun syncMedia(sessions: List<WireMediaSession>) {
        if (serverFingerprint == null) return
        send(MediaObserver.syncJson(sessions.take(16)))
    }






    internal fun connectionLoop() {
        broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "reconnecting"))
        while (running) {
            contactsChunkedSupported = false
            val revision = synchronized(reconnectSignal) { networkRevision }
            val generation = connectionGeneration.get()
            val target = targets.next()
            var connectingSocket: Socket? = null
            var setupDeadline: ConnectionSetupDeadline? = null
            try {
                if (target == null) {
                    if (serverFingerprint == null) releaseConnectionWakeLock()
                    awaitReconnect(revision)
                    continue
                }
                holdConnectionWakeLock()
                pendingCode = null
                preferences.edit().remove(PENDING_CODE_KEY).apply()
                approvalGranted = false
                serverId = null
                ownNonce = generatePairingNonce()
                serverCommit = null
                runCatching { socket?.close() }
                connectionNetwork = target.network ?: context.getSystemService(ConnectivityManager::class.java).activeNetwork
                val connected = connectEndpoint(target.address,
                    resolve = { host -> target.network?.getAllByName(host) ?: InetAddress.getAllByName(host) },
                    createSocket = { target.network?.socketFactory?.createSocket() ?: Socket() },
                    checkActive = { check(running && generation == connectionGeneration.get()) { "Connection cancelled" } },
                    trackSocket = { attemptSocket = it },
                )
                connectingSocket = connected
                setupDeadline = ConnectionSetupDeadline(connected, connectionTimeout, if (serverFingerprint != null) 15_000 else PAIRING_TIMEOUT_MS)
                val ssl = sslContext().socketFactory.createSocket(connected, target.address.host, target.address.port, true) as SSLSocket
                connectingSocket = ssl
                ssl.enabledProtocols = arrayOf("TLSv1.3")
                ssl.tcpNoDelay = true
                ssl.soTimeout = SOCKET_READ_TIMEOUT_MS.toInt()
                ssl.startHandshake()
                val certificate = ssl.session.peerCertificates.firstOrNull() as? X509Certificate
                    ?: throw IOException("Missing peer identity")
                val stream = BufferedOutputStream(ssl.outputStream)
                check(generation == connectionGeneration.get()) { "Connection cancelled" }
                write(stream, hello())
                val session = synchronized(pairingLock) {
                    check(generation == connectionGeneration.get()) { "Connection cancelled" }
                    val attached = attachOutput(ssl, stream, certificate.fingerprint())
                    attemptSocket = null
                    endpoint = connected.inetAddress to target.address.port
                    activeTarget = target
                    attached
                }
                broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "connected"))
                if (serverFingerprint != null) nearby.stop()
                val input = BufferedInputStream(ssl.inputStream)
                var missedPongs = 0
                while (!ssl.isClosed) {
                    val message = try { read(input) } catch (_: SocketTimeoutException) {
                        if (++missedPongs > 1) break
                        sendPairing(JSONObject().put("type", "ping").put("protocol", 1))
                        continue
                    } ?: break
                    missedPongs = 0
                    val type = message.optString("type")
                    if (!ownsOutput(session, requirePaired = false)) break
                    if (type in setOf("hello", "pair_open", "paired")) {
                        synchronized(pairingLock) {
                            if (ownsOutput(session, requirePaired = false)) {
                                if (type == "paired" && message.optInt("protocol", -1) == 1 &&
                                    (approvalGranted || serverFingerprint != null)
                                ) setupDeadline.complete()
                                handle(message, input)
                            }
                        }
                    } else if (type in setOf("ping", "pong") || ownsOutput(session)) {
                        handle(message, input)
                    }
                    if (generation != connectionGeneration.get()) break
                }
            } catch (error: Exception) {
                Log.w(TAG, "LAN connection failed: ${error.javaClass.simpleName}")
                synchronized(pairingLock) {
                    if (generation == connectionGeneration.get()) {
                        broadcast(ACTION_DISCOVERY, JSONObject().put("state", "unreachable"))
                    }
                }
            } finally {
                setupDeadline?.close()
                runCatching { connectingSocket?.close() }
                attemptSocket = null
                activeTarget = null
                connectionNetwork = null
                devUpdateRequestId = null
                remoteDesktop.close()
                RemoteDesktopCapture.currentId()?.let(RemoteDesktopCapture::cancel)
                fileTransfers.closeSession(socket)
                volumeControlServer = false
                stopLaptopAudio()
                contactsChunkedSupported = false
                broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "offline"))
                failPendingTransfers(TRANSFER_DISCONNECTED)
                outputSession = null
                output = null
                runCatching { socket?.close() }
                socket = null
                pendingCode = null
                preferences.edit().remove(PENDING_CODE_KEY).apply()
                approvalGranted = false
                serverId = null
                ownNonce = null
                serverCommit = null
                if (running) nearby.start()
                if (serverFingerprint == null) releaseConnectionWakeLock()
            }
            if (running) try { awaitReconnect(revision) } catch (_: InterruptedException) { return }
        }
    }

    internal fun rememberConnectedEndpoint() {
        activeTarget?.let { target ->
            targets.succeeded(target)
            preferences.edit().putString(LAST_ENDPOINT_KEY, target.address.toString()).apply()
            persistEndpoints()
        }
    }

    @Synchronized
    internal fun holdConnectionWakeLock() {
        if (connectionWakeLock?.isHeld == true) return
        connectionWakeLock = context.getSystemService(android.os.PowerManager::class.java)
            .newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "Handover:connection")
            .apply {
                setReferenceCounted(false)
                acquire()
            }
    }

    @Synchronized
    internal fun releaseConnectionWakeLock() {
        runCatching { if (connectionWakeLock?.isHeld == true) connectionWakeLock?.release() }
        connectionWakeLock = null
    }

    internal fun handle(message: JSONObject, input: BufferedInputStream) {
        handleInbound(message, input)
    }


    internal fun sendDeviceCommandResult(
        requestId: String,
        action: String,
        accepted: Boolean,
        failure: String?,
    ) {
        send(deviceCommandResultJson(requestId, action, accepted, failure))
    }









    internal fun hello() = JSONObject().put("type", "hello").put("protocol", 1).put("file_downloads", true).put("files_v2", true).put("volume_control", true).put("screen_capture", true)
        .put("id", identity.deviceId).put("name", Build.MODEL ?: "Android device")
        .apply {
            serverFingerprint?.let { put("trusted_server_id", it) }
            ownNonce?.let { put("pair_commit", pairingCommitment(it)) }
        }

    internal fun sendBattery() {
        val intent = context.registerReceiver(null, android.content.IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val reading = intent?.let(BatteryObserver::reading) ?: return
        send(JSONObject().put("type", "battery").put("protocol", 1)
            .put("percentage", reading.percentage).put("charging", reading.charging))
    }

    internal fun attachOutput(ssl: SSLSocket, stream: BufferedOutputStream, fingerprint: String): OutputSession =
        synchronized(outputLock) {
            val session = OutputSession(ssl, stream, fingerprint, connectionGeneration.get())
            socket = ssl
            output = stream
            outputSession = session
            session
        }

    internal fun ownsOutput(session: OutputSession, requirePaired: Boolean = true): Boolean =
        outputSession === session && socket === session.socket && output === session.stream &&
            !session.socket.isClosed && connectionGeneration.get() == session.generation &&
            (!requirePaired || serverFingerprint == session.fingerprint)

    internal fun pairedOutput(): OutputSession? = outputSession?.takeIf { ownsOutput(it) }

    internal fun <T> withPairedOutput(session: OutputSession, operation: (BufferedOutputStream) -> T): T =
        synchronized(outputLock) {
            if (!ownsOutput(session)) throw IOException("Connection changed")
            operation(session.stream)
        }

    internal fun sendTo(session: OutputSession, message: JSONObject, allowed: () -> Boolean = { true }): Boolean =
        queueFrame(session, message, requirePaired = true, allowed)

    private fun queueFrame(session: OutputSession, message: JSONObject, requirePaired: Boolean,
                           allowed: () -> Boolean): Boolean {
        if (!ownsOutput(session, requirePaired)) return false
        return enqueue {
            synchronized(outputLock) {
                if (ownsOutput(session, requirePaired) && allowed()) {
                    runCatching { write(session.stream, message) }
                        .onFailure { runCatching(session.socket::close) }
                }
            }
        }
    }

    internal fun sendPairing(message: JSONObject): Boolean {
        require(message.optString("type") in setOf("pair_open", "pair_confirm", "ping", "pong"))
        return outputSession?.let { queueFrame(it, message, requirePaired = false) { true } } ?: false
    }









    internal data class PendingTransfer(
        val deadline: Long,
        val kind: String,
        val name: String,
        val uri: Uri?,
    ) {
        fun result(id: String, status: String) = JSONObject()
            .put("transfer_id", id).put("status", status).put("kind", kind).put("name", name)
            .apply { uri?.let { put("uri", it.toString()) } }
    }

    internal fun send(message: JSONObject): Boolean = pairedOutput()?.let { sendTo(it, message) } ?: false

    internal fun queueContactsBatch(
        frames: List<JSONObject>,
        expectedSocket: SSLSocket,
        expectedOutput: BufferedOutputStream,
    ): Boolean {
        if (!contactsBatchQueued.compareAndSet(false, true)) return false
        if (socket !== expectedSocket || output !== expectedOutput) {
            contactsBatchQueued.set(false)
            return false
        }
        val accepted = enqueue {
            try {
                synchronized(outputLock) {
                    if (socket === expectedSocket && output === expectedOutput) {
                        try {
                            frames.forEach { write(expectedOutput, it) }
                        } catch (_: Exception) {
                            runCatching { expectedSocket.close() }
                        }
                    }
                }
            } finally {
                contactsBatchQueued.set(false)
            }
        }
        if (!accepted) contactsBatchQueued.set(false)
        return accepted
    }

    internal fun queueContactsError(
        message: JSONObject,
        expectedSocket: SSLSocket,
        expectedOutput: BufferedOutputStream,
    ) {
        enqueue {
            synchronized(outputLock) {
                if (socket === expectedSocket && output === expectedOutput) {
                    runCatching { write(expectedOutput, message) }
                        .onFailure { runCatching { expectedSocket.close() } }
                }
            }
        }
    }

    internal fun enqueue(operation: () -> Unit): Boolean {
        val submittingSession = outputSession
        return try {
            if (writerExecutor.isShutdown) false else { writerExecutor.execute(operation); true }
        } catch (_: java.util.concurrent.RejectedExecutionException) {
            if (submittingSession != null && submittingSession.closing.compareAndSet(false, true)) {
                Thread({ runCatching(submittingSession.socket::close) }, "handover-writer-overload").start()
            }
            false
        }
    }

    internal fun sslContext(pin: String? = synchronized(pairingLock) { serverFingerprint ?: qrFingerprint }): SSLContext {
        val keyManagers = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply {
            init(identity.keyStore(), null)
        }.keyManagers
        val trust = pinnedTrustManager(pin)
        return SSLContext.getInstance("TLSv1.3").apply { init(keyManagers, arrayOf(trust), SecureRandom()) }
    }

    internal fun pinnedTrustManager(pin: String?): X509TrustManager =
        // This is deliberately custom: the first pairing handshake has no CA
        // trust anchor. It accepts only a non-empty, currently valid leaf for
        // the user-visible pairing ceremony; every subsequent handshake is
        // restricted to the stored certificate fingerprint. It never accepts
        // an empty chain and never disables TLS verification for a paired peer.
        PinnedIdentityTrustManager(pin)

    internal fun peerFingerprint(): String? = (socket?.session?.peerCertificates?.firstOrNull() as? X509Certificate)?.fingerprint()

    internal fun write(output: BufferedOutputStream, message: JSONObject) {
        val bytes = message.toString().toByteArray(Charsets.UTF_8)
        require(bytes.size <= MAX_FRAME)
        output.write(ByteBuffer.allocate(4).putInt(bytes.size).array())
        output.write(bytes)
        output.flush()
    }

    internal fun read(input: BufferedInputStream): JSONObject? {
        val data = DataInputStream(input)
        val header = ByteArray(4)
        val first = input.read()
        if (first < 0) return null
        header[0] = first.toByte()
        try { data.readFully(header, 1, 3) } catch (_: EOFException) { return null }
        val size = ByteBuffer.wrap(header).int
        if (size !in 1..MAX_FRAME) return null
        val payload = ByteArray(size)
        try { data.readFully(payload) } catch (_: EOFException) { return null }
        if (!jsonNestingWithin(payload)) return null
        return runCatching { JSONObject(String(payload, Charsets.UTF_8)) }.getOrNull()
    }

    internal fun broadcast(action: String, payload: JSONObject) {
        if (action == ACTION_CONNECTION_STATE) {
            connectionStatus = payload.optString("state", "offline")
            if (connectionStatus != "connected") {
                managedAudioServer = false
                audioControlsServer = false
                confirmedAudioStatus = null
                confirmedAudioControls = null
                audioControlsSessionRequested = false
            }
        }
        context.sendBroadcast(Intent(action).putExtra(EXTRA_JSON, payload.toString()).setPackage(context.packageName))
    }

    companion object {
        private val JSON_NUMBER = Regex("-?(0|[1-9][0-9]*)(\\.[0-9]+)?([eE][+-]?[0-9]+)?")

        /** Scan strict JSON tokens so platform extensions cannot hide nesting. */
        internal fun jsonNestingWithin(payload: ByteArray, maxDepth: Int = 64): Boolean {
            if (maxDepth < 1) return false
            val containers = ByteArray(minOf(maxDepth, payload.size))
            var depth = 0
            var index = 0
            while (index < payload.size) {
                when (val byte = payload[index].toInt()) {
                    9, 10, 13, 32, ','.code, ':'.code -> index++
                    '"'.code -> {
                        index++
                        var closed = false
                        while (index < payload.size) {
                            val character = payload[index++].toInt() and 0xff
                            if (character == '"'.code) { closed = true; break }
                            if (character < 32) return false
                            if (character == '\\'.code) {
                                if (index >= payload.size) return false
                                when (payload[index++].toInt()) {
                                    '"'.code, '\\'.code, '/'.code, 'b'.code, 'f'.code, 'n'.code, 'r'.code, 't'.code -> Unit
                                    'u'.code -> {
                                        if (payload.size - index < 4) return false
                                        repeat(4) {
                                            val hex = payload[index++].toInt()
                                            if (hex !in '0'.code..'9'.code && hex !in 'a'.code..'f'.code && hex !in 'A'.code..'F'.code) return false
                                        }
                                    }
                                    else -> return false
                                }
                            }
                        }
                        if (!closed) return false
                    }
                    '{'.code, '['.code -> {
                        if (depth >= containers.size) return false
                        containers[depth++] = payload[index++]
                    }
                    '}'.code, ']'.code -> {
                        val opening = if (byte == '}'.code) '{'.code else '['.code
                        if (depth == 0 || containers[--depth].toInt() != opening) return false
                        index++
                    }
                    else -> {
                        val start = index
                        while (index < payload.size) {
                            when (payload[index].toInt()) {
                                9, 10, 13, 32, ','.code, ':'.code, '{'.code, '['.code, '}'.code, ']'.code -> break
                                else -> index++
                            }
                        }
                        val token = String(payload, start, index - start, Charsets.UTF_8)
                        if (token != "true" && token != "false" && token != "null" && !JSON_NUMBER.matches(token)) return false
                    }
                }
            }
            return depth == 0
        }

        internal fun isWithinRemoteInputBounds(deltaX: Int, deltaY: Int): Boolean =
            deltaX in -2000..2000 && deltaY in -2000..2000

        internal fun shouldAssistBackgroundRead(
            syncEnabled: Boolean,
            assistEnabled: Boolean,
            overlayGranted: Boolean,
            clipWasNull: Boolean,
        ): Boolean = syncEnabled && assistEnabled && overlayGranted && clipWasNull

        internal fun deviceCommandResultJson(
            requestId: String,
            action: String,
            accepted: Boolean,
            failure: String?,
        ): JSONObject = JSONObject(deviceCommandResultFields(requestId, action, accepted, failure))

        internal fun deviceCommandResultFields(
            requestId: String,
            action: String,
            accepted: Boolean,
            failure: String?,
        ): Map<String, Any> = buildMap {
            put("type", "device_command_result")
            put("protocol", 1)
            put("request_id", requestId)
            put("action", action)
            put("accepted", accepted)
            failure?.let { put("failure", it) }
        }

        const val ACTION_DISCOVERY = "org.handover.android.DISCOVERY"
        const val ACTION_DEV_UPDATE = "org.handover.android.DEV_UPDATE"
        const val ACTION_PAIR_REQUEST = "org.handover.android.PAIR_REQUEST"
        const val ACTION_PAIRED = "org.handover.android.PAIRED"
        const val ACTION_REVOKED = "org.handover.android.REVOKED"
        const val ACTION_AUDIO_STATUS = "org.handover.android.AUDIO_STATUS"
        const val ACTION_AUDIO_CONTROLS = "org.handover.android.AUDIO_CONTROLS"
        const val ACTION_CONNECTION_STATE = "org.handover.android.CONNECTION_STATE"
        const val EXTRA_JSON = "json"
        internal const val TAG = "HandoverNative"
        internal const val PIN_KEY = "server_cert_sha256"
        internal const val PENDING_CODE_KEY = "pending_pair_code"
        private const val MANUAL_ENDPOINT_KEY = "manual_endpoint"
        private const val LAST_ENDPOINT_KEY = "last_endpoint"



        fun shouldAutoStartService(pairedFingerprint: String?): Boolean =
            !pairedFingerprint.isNullOrEmpty()
        private const val MAX_FRAME = 64 * 1024
        // Bounded snapshot contract: the whole contacts list must fit
        // one frame with envelope headroom. Per-field caps keep one
        // pathological record from eating the budget.
        internal const val CONTACTS_BUDGET_BYTES = 56 * 1024
        internal const val MAX_CHUNKED_CONTACTS = 4096
        internal const val MAX_CHUNKED_CONTACT_BYTES = 8 * 1024 * 1024
        internal const val MAX_CHUNKED_CONTACT_CHUNKS = 256
        internal const val MAX_CONTACT_VALUES = 16
        internal const val MAX_CONTACT_FIELD_CHARS = 256
        internal const val CLIPBOARD_SYNC_KEY = "clipboard_sync_enabled"
        internal const val OVERLAY_ASSIST_KEY = "clipboard_overlay_assist"
        private const val DESKTOP_AWAKE_KEY = "desktop_awake_requested"
        internal const val MAX_FILE_BYTES = 100L * 1024 * 1024
        internal const val MAX_CLIPBOARD_FILE_BYTES = 10L * 1024 * 1024
        private const val MAX_URL_BYTES = 8 * 1024
        private const val MAX_NAME_BYTES = 255
        internal const val STREAM_BUFFER_BYTES = 32 * 1024
        internal const val SHARE_CHANNEL = "handover_received_shares"
        const val ACTION_REMOTE_RESULT = "org.handover.android.REMOTE_RESULT"
        private const val RECONNECT_DELAY_MS = 2_000L

        const val ACTION_SHARE_RECEIVED = "org.handover.android.SHARE_RECEIVED"
        const val ACTION_TRANSFER_RESULT = "org.handover.android.TRANSFER_RESULT"
        internal const val MAX_PENDING_TRANSFERS = 32
        internal const val TRANSFER_TIMEOUT_MS = 120_000L
        internal const val INBOUND_TRANSFER_TIMEOUT_MS = 120_000L
        internal const val SOCKET_READ_TIMEOUT_MS = 30_000L
        internal const val PAIRING_TIMEOUT_MS = 120_000L
        private const val TRANSFER_SWEEP_MS = 5_000L
        internal const val TRANSFER_INVALID_RESOURCE = "invalid_resource"
        internal const val TRANSFER_SIZE_LIMIT = "size_limit"
        internal const val TRANSFER_STORAGE = "storage"
        internal const val TRANSFER_INTERRUPTED = "interrupted"
        internal const val TRANSFER_TIMED_OUT = "timed_out"
        internal const val TRANSFER_DISCONNECTED = "disconnected"
        internal val TRANSFER_REASONS = setOf("invalid_resource", "size_limit", "storage",
            "interrupted", "rejected", "timed_out", "disconnected", "transport")

        internal fun transferDeadlineExpired(deadlineNanos: Long, nowNanos: Long = System.nanoTime()): Boolean =
            nowNanos >= deadlineNanos

        internal fun remainingTransferTimeoutMillis(
            deadlineNanos: Long,
            nowNanos: Long = System.nanoTime(),
        ): Long {
            val remainingNanos = (deadlineNanos - nowNanos).coerceAtLeast(1L)
            val millis = (remainingNanos + 999_999L) / 1_000_000L
            return millis.coerceIn(1L, SOCKET_READ_TIMEOUT_MS)
        }

        fun trustedPeerFingerprint(context: Context): String? =
            context.getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE).getString(PIN_KEY, null)
        fun pendingPairingCode(context: Context): String? =
            context.getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE).getString(PENDING_CODE_KEY, null)

        internal fun shareDisplayName(resolver: ContentResolver, uri: Uri): String? {
            val name = resolver.query(uri, arrayOf("_display_name"), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            } ?: uri.lastPathSegment?.substringAfterLast('/') ?: "shared-file"
            return safeFileName(name)
        }

        internal fun fileMetadata(
            resolver: ContentResolver, uri: Uri, requestedName: String?,
            rejected: (String) -> Unit = {},
        ): Pair<String, Long>? {
            val safe = (if (requestedName != null) safeFileName(requestedName) else shareDisplayName(resolver, uri))
                ?: return null.also { rejected("invalid_resource") }
            val queriedSize = resolver.query(uri, arrayOf("_size"), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst() && !cursor.isNull(0)) cursor.getLong(0) else -1L
            } ?: -1L
            val size = if (queriedSize >= 0) queriedSize else
                resolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: -1L
            if (size < 0) return null.also { rejected("unreadable") }
            if (size > MAX_FILE_BYTES) return null.also { rejected("size_limit") }
            return safe to size
        }

        internal fun safeFileName(raw: String): String? {
            val basename = raw.replace('\\', '/').substringAfterLast('/').trim()
            if (basename.isEmpty() || basename == "." || basename == ".." || basename.any { it.code < 0x20 || it == '\u0000' }) return null
            val bytes = basename.toByteArray(Charsets.UTF_8)
            if (bytes.size <= MAX_NAME_BYTES) return basename
            var end = MAX_NAME_BYTES
            while (end > 0 && (bytes[end].toInt() and 0xc0) == 0x80) end--
            return String(bytes, 0, end, Charsets.UTF_8).ifEmpty { null }
        }

        internal fun isValidShareUrl(value: String): Boolean {
            if (value.isEmpty() || value.toByteArray(Charsets.UTF_8).size > MAX_URL_BYTES ||
                value.trim() != value || value.any { it.isISOControl() || it.isWhitespace() }) return false
            val parsed = runCatching { java.net.URI(value) }.getOrNull() ?: return false
            return parsed.scheme?.lowercase() in setOf("http", "https")
        }

        internal fun isValidInboundClipboard(text: String, html: String?, uri: String?): Boolean {
            val textBytes = text.toByteArray(Charsets.UTF_8).size
            val htmlBytes = html?.toByteArray(Charsets.UTF_8)?.size ?: 0
            val uriBytes = uri?.toByteArray(Charsets.UTF_8)?.size ?: 0
            if (textBytes > 32 * 1024 || htmlBytes > 32 * 1024 || uriBytes > 32 * 1024 ||
                textBytes + htmlBytes + uriBytes > 48 * 1024) return false
            if (uri != null && !isValidShareUrl(uri)) return false
            return true
        }

        internal fun isSafeBrowsePath(value: String): Boolean {
            if (value == ".") return true
            return value.length in 1..512 && !value.startsWith('/') && !value.contains('\u0000') &&
                value.split('/').all { part ->
                    part.isNotEmpty() && part != "." && part != ".." && !part.contains('\\')
                }
        }

        internal fun isSafeCommandName(value: String): Boolean =
            value.length in 1..64 && value.all { it in 'a'..'z' || it in '0'..'9' || it == '-' || it == '_' }

        internal fun isTransferId(value: String): Boolean =
            value.length == 32 && value.all { it in '0'..'9' || it in 'a'..'f' }

        internal fun uniqueDestination(root: File, name: String): File {
            var candidate = File(root, name)
            var suffix = 1
            while (candidate.exists()) {
                val dot = name.lastIndexOf('.')
                val stem = if (dot > 0) name.substring(0, dot) else name
                val extension = if (dot > 0) name.substring(dot) else ""
                candidate = File(root, "$stem ($suffix)$extension")
                suffix++
            }
            return candidate
        }

        fun pairingCode(ownFingerprint: String, ownNonce: String, peerFingerprint: String, peerNonce: String): String {
            // Each nonce stays bound to its fingerprint owner, so both sides
            // derive the same code without roles while a middlebox cannot
            // swap openings. Must match handover-native's comparison_code.
            val (lowFp, lowNonce, highFp, highNonce) = if (ownFingerprint <= peerFingerprint)
                Quad(ownFingerprint, ownNonce, peerFingerprint, peerNonce)
            else Quad(peerFingerprint, peerNonce, ownFingerprint, ownNonce)
            val data = "handover-pair-v2:$lowFp:$highFp:$lowNonce:$highNonce".toByteArray(Charsets.UTF_8)
            val digest = java.security.MessageDigest.getInstance("SHA-256").digest(data)
            val value = ByteBuffer.wrap(digest.copyOfRange(0, 4)).int.toLong() and 0xffffffffL
            return "%08d".format(value % 100000000L)
        }

        fun generatePairingNonce(): String {
            val bytes = ByteArray(16)
            SecureRandom().nextBytes(bytes)
            return bytes.joinToString("") { "%02x".format(it) }
        }

        fun pairingCommitment(nonceHex: String): String {
            val digest = java.security.MessageDigest.getInstance("SHA-256").digest(nonceHex.hexBytes())
            return digest.joinToString("") { "%02x".format(it) }
        }

        private data class Quad(val first: String, val second: String, val third: String, val fourth: String)

        internal fun String.hexBytes(): ByteArray {
            require(length % 2 == 0 && all { it in '0'..'9' || it in 'a'..'f' }) {
                "Expected canonical lowercase hex"
            }
            return ByteArray(length / 2) { i -> substring(i * 2, i * 2 + 2).toInt(16).toByte() }
        }

        internal fun isSha256Hex(value: String) =
            value.length == 64 && value.all { it in '0'..'9' || it in 'a'..'f' }

        internal fun isPairingNonce(value: String) =
            value.length == 32 && value.all { it in '0'..'9' || it in 'a'..'f' }
    }
}
