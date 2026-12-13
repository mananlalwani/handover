package org.handover.android

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import android.util.Log
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpTransceiver
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import org.webrtc.MediaConstraints
import org.webrtc.MediaStreamTrack
import org.webrtc.audio.JavaAudioDeviceModule
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.SystemClock
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

/** Receives a one-way laptop audio WebRTC offer. Signaling remains on NativeTransport. */
internal class LaptopRealtimeAudio(
    context: Context,
    private val sendAnswer: (id: String, sdp: String) -> Unit,
    private val playing: (id: String) -> Unit,
    private val stopped: (id: String) -> Unit,
    private val stateChanged: (id: String, state: String) -> Unit,
    private val diagnostics: (id: String, value: JSONObject) -> Unit,
) {
    private val appContext = context.applicationContext
    private var active: Session? = null
    @Volatile private var callActive = false

    private inner class Session(val id: String, val profile: String) {
        val executor = Executors.newSingleThreadExecutor { task ->
            Thread(task, "handover-webrtc-$id").apply { isDaemon = true }
        }
        val observations = Executors.newSingleThreadScheduledExecutor { task ->
            Thread(task, "handover-audio-stats").apply { isDaemon = true }
        }
        val stats = LaptopAudioDiagnostics()
        val statsInFlight = AtomicBoolean(false)
        @Volatile var disconnectedAt = 0L
        @Volatile var outputStoppedAt = 0L
        val closed = AtomicBoolean(false)
        val answered = AtomicBoolean(false)
        val peerConnected = AtomicBoolean(false)
        val audioTrackStarted = AtomicBoolean(false)
        val reportedPlaying = AtomicBoolean(false)
        val reportedStopped = AtomicBoolean(false)
        var audioModule: JavaAudioDeviceModule? = null
        var factory: PeerConnectionFactory? = null
        var peer: PeerConnection? = null
        var wifiLock: WifiManager.WifiLock? = null
        var focusRequest: AudioFocusRequest? = null
        @Volatile var focusHeld = false
        @Volatile var standby = false
        val callPolicy = LaptopCallAudioPolicy().apply { setCallActive(callActive) }
        fun playoutAllowed() = callPolicy.mayPlay(focusHeld)

        fun current(): Boolean = !closed.get() && synchronized(this@LaptopRealtimeAudio) { active === this }

        fun finish() {
            if (!closed.compareAndSet(false, true)) return
            synchronized(this@LaptopRealtimeAudio) {
                if (active === this) active = null
            }
            observations.shutdownNow()
            val cleanup = Runnable { dispose() }
            try {
                executor.execute(cleanup)
                executor.shutdown()
            } catch (_: Exception) {
                cleanup.run()
            }
            reportStopped()
        }

        fun reportStopped() {
            if (reportedStopped.compareAndSet(false, true)) runCatching { stopped(id) }
        }

        fun dispose() {
            runCatching { peer?.close() }
            runCatching { peer?.dispose() }
            peer = null
            runCatching { factory?.dispose() }
            factory = null
            runCatching { audioModule?.release() }
            audioModule = null
            val manager = appContext.getSystemService(AudioManager::class.java)
            runCatching { focusRequest?.let(manager::abandonAudioFocusRequest) }
            focusHeld = false
            runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
            wifiLock = null
        }

        fun start(offerSdp: String) {
            if (!current()) return
            if (offerSdp.isBlank() || offerSdp.length > MAX_SDP_CHARS) return finish()
            try {
                if (!acquireResources()) {
                    stateChanged(id, "focus_unavailable")
                    return finish()
                }
                check(current())
                synchronized(factoryLock) {
                    if (!factoryInitialized) {
                        PeerConnectionFactory.initialize(
                            PeerConnectionFactory.InitializationOptions.builder(appContext)
                                .createInitializationOptions(),
                        )
                        org.webrtc.Logging.enableLogToDebugOutput(org.webrtc.Logging.Severity.LS_NONE)
                        factoryInitialized = true
                    }
                }
                val module = JavaAudioDeviceModule.builder(appContext)
                    .setAudioAttributes(MEDIA_ATTRIBUTES)
                    .setUseStereoOutput(true)
                    .setUseLowLatency(true)
                    .setEnableVolumeLogger(false)
                    .setAudioTrackErrorCallback(object : JavaAudioDeviceModule.AudioTrackErrorCallback {
                        override fun onWebRtcAudioTrackInitError(error: String) = fail("audio output initialization failed")
                        override fun onWebRtcAudioTrackStartError(code: JavaAudioDeviceModule.AudioTrackStartErrorCode, error: String) = fail("audio output start failed")
                        override fun onWebRtcAudioTrackError(error: String) = fail("audio output failed")
                    })
                    .setAudioTrackStateCallback(object : JavaAudioDeviceModule.AudioTrackStateCallback {
                        override fun onWebRtcAudioTrackStart() {
                            audioTrackStarted.set(true)
                            outputStoppedAt = 0L
                            maybeReportPlaying()
                        }

                        override fun onWebRtcAudioTrackStop() {
                            audioTrackStarted.set(false)
                            reportedPlaying.set(false)
                            if (current() && playoutAllowed() && !standby) {
                                if (outputStoppedAt == 0L) outputStoppedAt = SystemClock.elapsedRealtime()
                                stateChanged(id, "output_suspended")
                            }
                        }
                    })
                    .createAudioDeviceModule()
                audioModule = module
                check(current())
                val lowDelay = profile == "low_delay"
                val builder = PeerConnectionFactory.builder().setAudioDeviceModule(module)
                if (lowDelay) {
                    // Sample arrival delays in 100 ms windows so NetEq can leave its
                    // startup buffer sooner. Keep adaptive playout and loss recovery.
                    builder.setFieldTrials("WebRTC-Audio-NetEqDelayManagerConfig/resample_interval_ms:100/")
                }
                val createdFactory = builder.createPeerConnectionFactory()
                factory = createdFactory
                val observer = object : PeerConnection.Observer {
                    override fun onSignalingChange(state: PeerConnection.SignalingState) = Unit
                    override fun onIceConnectionChange(state: PeerConnection.IceConnectionState) {
                        if (state == PeerConnection.IceConnectionState.FAILED) fail("connection failed")
                    }
                    override fun onIceConnectionReceivingChange(receiving: Boolean) = Unit
                    override fun onIceGatheringChange(state: PeerConnection.IceGatheringState) {
                        if (state == PeerConnection.IceGatheringState.COMPLETE) sendCompleteAnswer()
                    }
                    override fun onIceCandidate(candidate: org.webrtc.IceCandidate) = Unit
                    override fun onIceCandidatesRemoved(candidates: Array<out org.webrtc.IceCandidate>) = Unit
                    override fun onAddStream(stream: org.webrtc.MediaStream) = Unit
                    override fun onRemoveStream(stream: org.webrtc.MediaStream) = Unit
                    override fun onDataChannel(channel: org.webrtc.DataChannel) = Unit
                    override fun onRenegotiationNeeded() = Unit
                    override fun onAddTrack(receiver: org.webrtc.RtpReceiver, streams: Array<out org.webrtc.MediaStream>) = Unit
                    override fun onTrack(transceiver: RtpTransceiver) = Unit
                    override fun onConnectionChange(state: PeerConnection.PeerConnectionState) {
                        if (state == PeerConnection.PeerConnectionState.CONNECTED) {
                            peerConnected.set(true)
                            disconnectedAt = 0L
                            maybeReportPlaying()
                        } else if (state == PeerConnection.PeerConnectionState.DISCONNECTED) {
                            peerConnected.set(false)
                            reportedPlaying.set(false)
                            if (disconnectedAt == 0L) disconnectedAt = SystemClock.elapsedRealtime()
                            if (current()) stateChanged(id, "reconnecting")
                        }
                        if (state == PeerConnection.PeerConnectionState.FAILED) fail("connection failed")
                    }
                    override fun onSelectedCandidatePairChanged(event: org.webrtc.CandidatePairChangeEvent) = Unit
                }
                val rtcConfig = PeerConnection.RTCConfiguration(emptyList()).apply {
                    audioJitterBufferFastAccelerate = lowDelay
                }
                val createdPeer = createdFactory.createPeerConnection(rtcConfig, observer)
                    ?: error("PeerConnection unavailable")
                peer = createdPeer
                createdPeer.setAudioPlayout(playoutAllowed())
                observations.scheduleWithFixedDelay({ observe() }, 2, 2, TimeUnit.SECONDS)
                createdPeer.setRemoteDescription(object : SdpObserver {
                    override fun onCreateSuccess(description: SessionDescription) = Unit
                    override fun onSetSuccess() {
                        if (!current()) return
                        // No local audio source/track is created. Force every negotiated audio
                        // transceiver to receive-only before constructing the answer.
                        createdPeer.transceivers.forEach { transceiver ->
                            if (transceiver.mediaType == MediaStreamTrack.MediaType.MEDIA_TYPE_AUDIO) {
                                transceiver.setDirection(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY)
                            }
                        }
                        createdPeer.createAnswer(object : SdpObserver {
                            override fun onCreateSuccess(description: SessionDescription) {
                                if (!current()) return
                                if (!answerIsAudioReceiveOnly(description.description)) {
                                    fail("answer would transmit audio")
                                    return
                                }
                                createdPeer.setLocalDescription(this, description)
                            }
                            override fun onSetSuccess() = Unit
                            override fun onCreateFailure(error: String) = fail("create answer failed")
                            override fun onSetFailure(error: String) = fail("set local description failed")
                        }, MediaConstraints())
                    }
                    override fun onCreateFailure(error: String) = Unit
                    override fun onSetFailure(error: String) = fail("set remote description failed")
                }, SessionDescription(SessionDescription.Type.OFFER, offerSdp))
            } catch (error: Exception) {
                Log.w(TAG, "WebRTC audio setup failed: ${error.javaClass.simpleName}")
                if (current()) stateChanged(id, "failed")
                finish()
            }
        }

        private fun acquireResources(): Boolean {
            val wifi = appContext.getSystemService(WifiManager::class.java)
            wifiLock = runCatching {
                val mode = if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                    else WifiManager.WIFI_MODE_FULL_HIGH_PERF
                wifi.createWifiLock(mode, "Handover:realtime-audio").apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }.getOrNull()
            val manager = appContext.getSystemService(AudioManager::class.java)
            val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(MEDIA_ATTRIBUTES)
                .setAcceptsDelayedFocusGain(true)
                .setWillPauseWhenDucked(true)
                .setOnAudioFocusChangeListener { change ->
                    runCatching {
                        executor.execute {
                            if (!current() || standby) return@execute
                            focusHeld = change == AudioManager.AUDIOFOCUS_GAIN
                            runCatching { peer?.setAudioPlayout(playoutAllowed() && !standby) }
                            if (playoutAllowed()) maybeReportPlaying() else {
                                reportedPlaying.set(false)
                                stateChanged(id, "suspended")
                            }
                        }
                    }
                }
                .build()
            focusRequest = request
            val result = manager.requestAudioFocus(request)
            focusHeld = result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
            if (!focusHeld) stateChanged(id, "suspended")
            return result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED || result == AudioManager.AUDIOFOCUS_REQUEST_DELAYED
        }

        fun changeStandby(value: Boolean) {
            if (!current() || standby == value) return
            standby = value
            reportedPlaying.set(false)
            outputStoppedAt = 0L
            if (value) {
                audioTrackStarted.set(false)
                peer?.setAudioPlayout(false)
                val manager = appContext.getSystemService(AudioManager::class.java)
                focusRequest?.let(manager::abandonAudioFocusRequest)
                focusHeld = false
                runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
                wifiLock = null
                stateChanged(id, "standby")
            } else {
                if (!acquireResources()) { stateChanged(id, "focus_unavailable"); finish(); return }
                peer?.setAudioPlayout(playoutAllowed())
                maybeReportPlaying()
            }
        }

        private fun sendCompleteAnswer() {
            if (!current() || !answered.compareAndSet(false, true)) return
            val sdp = peer?.localDescription?.description ?: return fail("missing local SDP")
            runCatching { sendAnswer(id, sdp) }.onFailure { fail("answer signaling failed") }
        }

        private fun maybeReportPlaying() {
            if (current() && !standby && playoutAllowed() && peerConnected.get() && audioTrackStarted.get() &&
                reportedPlaying.compareAndSet(false, true)) {
                runCatching { playing(id) }
            }
        }

        fun applyCallPolicy() {
            if (!current() || standby) return
            reportedPlaying.set(false)
            outputStoppedAt = 0L
            runCatching { peer?.setAudioPlayout(playoutAllowed()) }
            if (playoutAllowed()) maybeReportPlaying() else stateChanged(id, "suspended")
        }

        fun resumeAfterCall() {
            if (!current() || standby || focusHeld) return
            val request = focusRequest ?: return
            val manager = appContext.getSystemService(AudioManager::class.java)
            val result = manager.requestAudioFocus(request)
            if (!current()) return
            focusHeld = result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
            runCatching { peer?.setAudioPlayout(playoutAllowed() && !standby) }
            if (focusHeld) maybeReportPlaying()
        }

        private fun observe() {
            if (!current()) return
            if (disconnectedAt != 0L && SystemClock.elapsedRealtime() - disconnectedAt >= 6_000) {
                fail("connection recovery timed out")
                return
            }
            if (!standby && outputStoppedAt != 0L && playoutAllowed() && SystemClock.elapsedRealtime() - outputStoppedAt >= 6_000) {
                fail("audio output recovery timed out")
                return
            }
            if (!peerConnected.get() || !statsInFlight.compareAndSet(false, true)) return
            val connection = peer ?: run { statsInFlight.set(false); return }
            runCatching {
                connection.getStats { report ->
                    try {
                        if (!current()) return@getStats
                        val connectivity = appContext.getSystemService(ConnectivityManager::class.java)
                        val vpn = connectivity.allNetworks.filter { network ->
                            connectivity.getNetworkCapabilities(network)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
                        }.flatMap { connectivity.getLinkProperties(it)?.linkAddresses.orEmpty() }
                            .mapNotNull { it.address.hostAddress?.lowercase() }.toSet()
                        val values = report.statsMap.mapValues { (_, value) -> LaptopAudioDiagnostics.Stat(value.type, value.members) }
                        diagnostics(id, stats.sample(values, report.timestampUs, vpn))
                    } catch (_: Exception) {
                        // A missing observation must not end audio playback.
                    } finally { statsInFlight.set(false) }
                }
            }.onFailure { statsInFlight.set(false) }
        }

        private fun fail(reason: String) {
            Log.w(TAG, "WebRTC audio ended: $reason")
            if (current()) stateChanged(id, "failed")
            finish()
        }
    }

    @Synchronized fun acceptOffer(id: String, sdp: String, profile: String = "balanced") {
        if (!NativeTransport.isTransferId(id)) return
        active?.finish()
        val session = Session(id, profile)
        active = session
        session.executor.execute { session.start(sdp) }
    }

    fun setStandby(id: String, standby: Boolean) {
        val session = synchronized(this) { active } ?: return
        if (session.id != id) return
        runCatching { session.executor.execute { if (session.current()) session.changeStandby(standby) } }
    }

    fun setCallActive(value: Boolean) {
        if (callActive == value) return
        callActive = value
        val session = synchronized(this) { active } ?: return
        session.callPolicy.setCallActive(value)
        runCatching { session.executor.execute { session.applyCallPolicy() } }
    }

    fun listenDuringCall(enabled: Boolean): Boolean {
        val session = synchronized(this) { active } ?: return false
        if (!session.current() || !session.callPolicy.setOverride(enabled)) return false
        return runCatching {
            session.executor.execute { session.applyCallPolicy() }
            true
        }.getOrDefault(false)
    }

    fun resumeAfterCall() {
        val session = synchronized(this) { active } ?: return
        runCatching { session.executor.execute { session.resumeAfterCall() } }
    }

    @Synchronized fun stop(id: String? = null) {
        val session = active ?: return
        if (id != null && session.id != id) return
        session.finish()
    }

    /** Require an explicit receive-only/inactive direction on each audio m-line. */
    private fun answerIsAudioReceiveOnly(sdp: String): Boolean {
        var inAudio = false
        var sawAudio = false
        var direction: String? = null
        fun allowed(): Boolean = !inAudio || direction == "recvonly" || direction == "inactive"
        for (line in sdp.lineSequence()) {
            if (line.startsWith("m=")) {
                if (!allowed()) return false
                inAudio = line.startsWith("m=audio ")
                if (inAudio) {
                    sawAudio = true
                    direction = null
                }
            } else if (inAudio && line.startsWith("a=")) {
                when (line) {
                    "a=sendrecv" -> direction = "sendrecv"
                    "a=sendonly" -> direction = "sendonly"
                    "a=recvonly" -> direction = "recvonly"
                    "a=inactive" -> direction = "inactive"
                }
            }
        }
        return allowed() && sawAudio
    }

    companion object {
        private const val MAX_SDP_CHARS = 32 * 1024
        private const val TAG = "HandoverRealtimeAudio"
        private val MEDIA_ATTRIBUTES = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
            .build()
        @Volatile private var factoryInitialized = false
        private val factoryLock = Any()
    }
}
