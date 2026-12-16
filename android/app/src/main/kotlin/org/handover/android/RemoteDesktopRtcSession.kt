package org.handover.android

import android.content.Context
import android.content.Intent
import android.hardware.display.DisplayManager
import android.media.projection.MediaProjection
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.view.Display
import org.webrtc.DataChannel
import org.webrtc.DefaultVideoDecoderFactory
import org.webrtc.DefaultVideoEncoderFactory
import org.webrtc.EglBase
import org.webrtc.IceCandidate
import org.webrtc.Logging
import org.webrtc.MediaConstraints
import org.webrtc.MediaStream
import org.webrtc.MediaStreamTrack
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpReceiver
import org.webrtc.RtpTransceiver
import org.webrtc.ScreenCapturerAndroid
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import org.webrtc.SurfaceTextureHelper
import org.webrtc.VideoSink
import org.webrtc.VideoSource
import org.webrtc.VideoTrack
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/** Media only. The owner must bind signaling to the paired peer and obtain local consent. */
internal class RemoteDesktopRtcSession private constructor(
    context: Context,
    sessionId: String,
    sender: Boolean,
    consent: Intent?,
    private val sink: VideoSink?,
    sharedEglContext: EglBase.Context?,
    private val onLocalDescription: (String, String) -> Unit,
    private val onState: (String) -> Unit,
    private val onRemoteInput: (ByteArray) -> Unit,
) {
    companion object {
        internal val initExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "handover-rtc-init").apply { isDaemon = true }
        }

        internal fun scaledCaptureSize(width: Int, height: Int): Pair<Int, Int> {
            require(width > 0 && height > 0)
            val longest = maxOf(width, height)
            fun even(edge: Int): Int {
                val scaled = if (longest > 1280) (edge * 1280L / longest).toInt() else edge
                return maxOf(2, scaled / 2 * 2)
            }
            return even(width) to even(height)
        }

        private const val MAX_SDP = 30 * 1024
        private const val MAX_INPUT = 4096
        private var webrtcInitialized = false

        @Synchronized
        private fun ensureWebRtcInitialized(context: Context) {
            if (webrtcInitialized) return
            PeerConnectionFactory.initialize(
                PeerConnectionFactory.InitializationOptions
                    .builder(context.applicationContext)
                    .createInitializationOptions(),
            )
            Logging.enableLogToDebugOutput(Logging.Severity.LS_NONE)
            webrtcInitialized = true
        }

        fun sender(
            context: Context,
            sessionId: String,
            consent: Intent,
            onLocalDescription: (String, String) -> Unit,
            onState: (String) -> Unit,
            onRemoteInput: (ByteArray) -> Unit,
        ) = RemoteDesktopRtcSession(
            context,
            sessionId,
            true,
            consent,
            null,
            null,
            onLocalDescription,
            onState,
            onRemoteInput,
        )

        fun receiver(
            context: Context,
            sessionId: String,
            sink: VideoSink,
            sharedEglContext: EglBase.Context? = null,
            onLocalDescription: (String, String) -> Unit,
            onState: (String) -> Unit,
            onRemoteInput: (ByteArray) -> Unit,
        ) = RemoteDesktopRtcSession(
            context,
            sessionId,
            false,
            null,
            sink,
            sharedEglContext,
            onLocalDescription,
            onState,
            onRemoteInput,
        )

        internal fun validDescription(type: String, sdp: String): Boolean =
            type in setOf("offer", "answer") &&
                sdp.startsWith("v=0") &&
                sdp.length <= MAX_SDP &&
                sdp.all { it == '\r' || it == '\n' || it.code in 32..126 }
    }

    private val closed = AtomicBoolean(false)
    private val lock = Any()
    private val ownedEgl = if (sharedEglContext == null) EglBase.create() else null
    private val eglContext: EglBase.Context = sharedEglContext ?: ownedEgl!!.eglBaseContext
    private val displays = context.getSystemService(DisplayManager::class.java)

    private fun captureSize(): Pair<Int, Int> {
        val metrics = DisplayMetrics()
        @Suppress("DEPRECATION")
        displays.getDisplay(Display.DEFAULT_DISPLAY)?.getRealMetrics(metrics)
        return scaledCaptureSize(metrics.widthPixels, metrics.heightPixels)
    }

    private val main = Handler(Looper.getMainLooper())
    private var appliedSize: Pair<Int, Int>? = null
    private var projectedSize: Pair<Int, Int>? = null
    private val resize = Runnable {
        if (!closed.get()) {
            runCatching {
                val size = projectedSize ?: captureSize()
                val capture = capturer
                if (capture != null && size != appliedSize) {
                    capture.changeCaptureFormat(size.first, size.second, 15)
                    appliedSize = size
                }
            }.onFailure { onState("capture-format-failed") }
        }
    }

    private fun scheduleResize() {
        main.removeCallbacks(resize)
        main.postDelayed(resize, 80)
    }

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(id: Int) = Unit
        override fun onDisplayRemoved(id: Int) = Unit
        override fun onDisplayChanged(id: Int) {
            if (id == Display.DEFAULT_DISPLAY && projectedSize == null) scheduleResize()
        }
    }

    private val factory: PeerConnectionFactory
    private val peer: PeerConnection
    private var capturer: ScreenCapturerAndroid? = null
    private var textureHelper: SurfaceTextureHelper? = null
    private var source: VideoSource? = null
    private var track: VideoTrack? = null
    private var remoteTrack: VideoTrack? = null
    private var channel: DataChannel? = null
    private var localPublished = false

    init {
        require(sessionId.isNotBlank() && sessionId.length <= 128)
        ensureWebRtcInitialized(context)
        factory = PeerConnectionFactory.builder()
            .setVideoEncoderFactory(DefaultVideoEncoderFactory(if (sender) eglContext else null, true, true))
            .setVideoDecoderFactory(
                DefaultVideoDecoderFactory(if (!sender) eglContext else null),
            )
            .createPeerConnectionFactory()
        val config = PeerConnection.RTCConfiguration(emptyList()).apply {
            sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
        }
        peer = requireNotNull(
            factory.createPeerConnection(
                config,
                object : PeerConnection.Observer {
                    override fun onSignalingChange(state: PeerConnection.SignalingState) = Unit

                    override fun onIceConnectionChange(state: PeerConnection.IceConnectionState) {
                        if (!closed.get()) {
                            onState(
                                when (state) {
                                    PeerConnection.IceConnectionState.CONNECTED,
                                    PeerConnection.IceConnectionState.COMPLETED,
                                    -> "connected"
                                    PeerConnection.IceConnectionState.FAILED -> "failed"
                                    PeerConnection.IceConnectionState.DISCONNECTED -> "disconnected"
                                    else -> "connecting"
                                },
                            )
                        }
                    }

                    override fun onIceConnectionReceivingChange(receiving: Boolean) = Unit

                    override fun onIceGatheringChange(state: PeerConnection.IceGatheringState) {
                        if (state == PeerConnection.IceGatheringState.COMPLETE) publishLocal()
                    }

                    override fun onIceCandidate(candidate: IceCandidate) = Unit // Non-trickle SDP includes gathered candidates.
                    override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>) = Unit
                    override fun onAddStream(stream: MediaStream) = Unit
                    override fun onRemoveStream(stream: MediaStream) = Unit
                    override fun onDataChannel(data: DataChannel) = attach(data)
                    override fun onRenegotiationNeeded() = Unit

                    override fun onAddTrack(receiver: RtpReceiver, streams: Array<out MediaStream>) {
                        val video = receiver.track() as? VideoTrack ?: return
                        synchronized(lock) {
                            if (!closed.get() && sink != null) {
                                remoteTrack?.removeSink(sink)
                                remoteTrack = video
                                video.addSink(sink)
                            }
                        }
                    }
                },
            ),
        )
        if (sender) {
            try {
                textureHelper = SurfaceTextureHelper.create("handover-screen", eglContext)
                source = factory.createVideoSource(true)
                capturer = ScreenCapturerAndroid(
                    requireNotNull(consent),
                    object : MediaProjection.Callback() {
                        override fun onCapturedContentResize(width: Int, height: Int) {
                            // A shared app can occupy only part of the display.
                            if (width <= 0 || height <= 0 || closed.get()) return
                            main.post {
                                if (!closed.get()) {
                                    projectedSize = scaledCaptureSize(width, height)
                                    scheduleResize()
                                }
                            }
                        }

                        override fun onStop() {
                            if (!closed.get()) onState("capture-revoked")
                        }
                    },
                ).also { capture ->
                    capture.initialize(
                        requireNotNull(textureHelper),
                        context.applicationContext,
                        source!!.capturerObserver,
                    )
                    val (width, height) = captureSize()
                    capture.startCapture(width, height, 15)
                    appliedSize = width to height
                }
                displays.registerDisplayListener(displayListener, main)
                track = factory.createVideoTrack("screen", source).also { peer.addTrack(it) }
            } catch (error: Exception) {
                stop()
                throw error
            }
        } else {
            peer.addTransceiver(
                MediaStreamTrack.MediaType.MEDIA_TYPE_VIDEO,
                RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
            )
        }
    }

    private fun publishLocal() {
        val description = synchronized(lock) {
            if (closed.get() || localPublished) return
            val description = peer.localDescription ?: return
            if (!validDescription(description.type.canonicalForm(), description.description)) {
                onState("invalid-local-description")
                return
            }
            localPublished = true
            description
        }
        onLocalDescription(description.type.canonicalForm(), description.description)
    }

    private fun attach(data: DataChannel) {
        synchronized(lock) {
            if (closed.get() || channel != null || data.label() != "input") {
                data.close()
                data.dispose()
                return
            }
            channel = data
            data.registerObserver(
                object : DataChannel.Observer {
                    override fun onBufferedAmountChange(previousAmount: Long) = Unit
                    override fun onStateChange() = Unit

                    override fun onMessage(buffer: DataChannel.Buffer) {
                        if (closed.get() || !buffer.binary || buffer.data.remaining() > MAX_INPUT) {
                            return
                        }
                        onRemoteInput(
                            ByteArray(buffer.data.remaining()).also { buffer.data.get(it) },
                        )
                    }
                },
            )
        }
    }

    private open class Observer : SdpObserver {
        override fun onCreateSuccess(description: SessionDescription) = Unit
        override fun onSetSuccess() = Unit
        override fun onCreateFailure(error: String) = Unit
        override fun onSetFailure(error: String) = Unit
    }

    fun createOffer() {
        if (closed.get()) return
        synchronized(lock) {
            if (channel == null) attach(peer.createDataChannel("input", DataChannel.Init()))
        }
        create(true)
    }

    fun createAnswer() = create(false)

    private fun create(offer: Boolean) {
        if (closed.get()) return
        val observer = object : Observer() {
            override fun onCreateSuccess(description: SessionDescription) {
                if (closed.get()) return
                synchronized(lock) { localPublished = false }
                peer.setLocalDescription(
                    object : Observer() {
                        override fun onSetSuccess() {
                            if (peer.iceGatheringState() == PeerConnection.IceGatheringState.COMPLETE) {
                                publishLocal()
                            }
                        }

                        override fun onSetFailure(error: String) {
                            onState("local-description-failed")
                        }
                    },
                    description,
                )
            }

            override fun onCreateFailure(error: String) {
                onState("description-failed")
            }
        }
        if (offer) {
            peer.createOffer(observer, MediaConstraints())
        } else {
            peer.createAnswer(observer, MediaConstraints())
        }
    }

    fun setRemoteDescription(type: String, sdp: String, onApplied: () -> Unit = {}) {
        require(validDescription(type, sdp))
        if (closed.get()) return
        peer.setRemoteDescription(
            object : Observer() {
                override fun onSetSuccess() {
                    if (!closed.get()) onApplied()
                }

                override fun onSetFailure(error: String) {
                    onState("remote-description-failed")
                }
            },
            SessionDescription(SessionDescription.Type.fromCanonicalForm(type), sdp),
        )
    }

    fun setVideoEnabled(enabled: Boolean) {
        if (!closed.get()) track?.setEnabled(enabled)
    }

    fun projection(): MediaProjection? = capturer?.mediaProjection

    fun stop() {
        if (!closed.compareAndSet(false, true)) return
        main.removeCallbacks(resize)
        displays.unregisterDisplayListener(displayListener)
        try {
            capturer?.stopCapture()
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        } catch (_: Exception) {
            /* Projection may already have been revoked by Android. */
        }
        runCatching { capturer?.dispose() }
        synchronized(lock) {
            runCatching { sink?.let { remoteTrack?.removeSink(it) } }
            runCatching { channel?.unregisterObserver() }
            runCatching { channel?.close() }
            runCatching { channel?.dispose() }
            channel = null
        }
        runCatching { peer.close() }
        runCatching { peer.dispose() }
        runCatching { track?.dispose() }
        runCatching { source?.dispose() }
        runCatching { textureHelper?.dispose() }
        runCatching { factory.dispose() }
        runCatching { ownedEgl?.release() }
        onState("closed")
    }
}
