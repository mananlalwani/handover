package org.handover.android

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.webrtc.*
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

@RunWith(AndroidJUnit4::class)
class RemoteDesktopViewerInstrumentedTest {
    @Test fun stop_has_one_reserved_slot_and_duplicate_floods_do_not_fill_the_main_queue() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val transport = NativeTransport(context)
        val socket = SSLSocketFactory.getDefault().createSocket() as SSLSocket
        transport.attachOutput(socket, BufferedOutputStream(ByteArrayOutputStream()), "test-pinned-peer")
        transport.serverFingerprint = "test-pinned-peer"
        transport.serverId = "test-pinned-peer"
        transport.remoteDesktopHostSupported = true
        var stoppedId = ""
        try {
            instrumentation.runOnMainSync {
                val id = transport.remoteDesktop.beginViewer("desktop", VideoSink {}) { _, _ -> }!!
                stoppedId = id
                val control = JSONObject().put("session_id", id).put("signal", JSONObject().put("kind", "noop"))
                repeat(8) { assertTrue(transport.remoteDesktop.signal(control)) }
                assertFalse(transport.remoteDesktop.signal(control))
                val stop = JSONObject().put("session_id", id).put("signal", JSONObject().put("kind", "stop"))
                assertTrue(transport.remoteDesktop.signal(stop))
                repeat(10_000) { assertFalse(transport.remoteDesktop.signal(stop)) }
                assertFalse(socket.isClosed)
            }
            instrumentation.waitForIdleSync()
            val duplicate = JSONObject().put("session_id", stoppedId).put("signal", JSONObject().put("kind", "stop"))
            repeat(10_000) { transport.remoteDesktop.signal(duplicate) }
            instrumentation.waitForIdleSync()
            assertFalse("Concurrent draining of duplicate stops must not close the connection", socket.isClosed)
            instrumentation.runOnMainSync {
                val replacement = transport.remoteDesktop.beginViewer("desktop", VideoSink {}) { _, _ -> }
                assertNotNull("The reserved stop must end the viewer despite the full input queue", replacement)
                transport.remoteDesktop.endViewer(replacement!!)
            }
        } finally { transport.stop(); socket.close(); instrumentation.waitForIdleSync() }
    }

    @Test fun distinct_stop_flood_disconnects_without_growing_the_main_queue() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val transport = NativeTransport(context)
        val socket = SSLSocketFactory.getDefault().createSocket() as SSLSocket
        transport.attachOutput(socket, BufferedOutputStream(ByteArrayOutputStream()), "test-pinned-peer")
        transport.serverFingerprint = "test-pinned-peer"
        transport.serverId = "test-pinned-peer"
        try {
            instrumentation.runOnMainSync {
                fun stop(id: String) = JSONObject().put("session_id", id).put("signal", JSONObject().put("kind", "stop"))
                assertTrue(transport.remoteDesktop.signal(stop("stale-one")))
                assertFalse(transport.remoteDesktop.signal(stop("stale-two")))
                assertTrue(socket.isClosed)
                repeat(10_000) { assertFalse(transport.remoteDesktop.signal(stop("stale-$it"))) }
            }
        } finally { transport.stop(); socket.close(); instrumentation.waitForIdleSync() }
    }

    @Test fun permissionAloneCannotEnableInputAndStaleStopCannotCloseReplacement() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val transport = NativeTransport(context)
        val socket = SSLSocketFactory.getDefault().createSocket() as SSLSocket
        transport.attachOutput(socket, BufferedOutputStream(ByteArrayOutputStream()), "test-pinned-peer")
        transport.serverFingerprint = "test-pinned-peer"
        transport.serverId = "test-pinned-peer"
        transport.remoteDesktopHostSupported = true
        var first: String? = null
        var second: String? = null
        try {
            instrumentation.runOnMainSync {
                first = transport.remoteDesktop.beginViewer("desktop", VideoSink {}) { _, _ -> }
                assertNotNull(first)
                assertNull(transport.remoteDesktop.beginViewer("desktop", VideoSink {}) { _, _ -> })
                assertFalse(transport.remoteDesktop.viewerInput(first!!, JSONObject().put("type", "remote_input_control")))
            }
            transport.remoteDesktop.signal(JSONObject().put("session_id", first).put("signal", JSONObject()
                .put("kind", "permission").put("screen", true).put("input", true)))
            instrumentation.waitForIdleSync()
            instrumentation.runOnMainSync {
                assertFalse(transport.remoteDesktop.viewerInput(first!!, JSONObject().put("type", "remote_input_control")))
                transport.remoteDesktop.endViewer(first!!)
                second = transport.remoteDesktop.beginViewer("presentation", VideoSink {}) { _, _ -> }
                assertNotNull(second)
                transport.remoteDesktop.endViewer(first!!)
            }
            transport.remoteDesktop.signal(JSONObject().put("session_id", first).put("signal", JSONObject().put("kind", "stop")))
            instrumentation.waitForIdleSync()
            instrumentation.runOnMainSync {
                assertNull(transport.remoteDesktop.beginViewer("desktop", VideoSink {}) { _, _ -> })
                transport.remoteDesktop.endViewer(second!!)
            }
        } finally { transport.stop(); socket.close(); instrumentation.waitForIdleSync() }
    }

    /** Real WebRTC codecs and video sink, using generated pixels rather than screen capture. */
    @Test fun receiverDecodesSyntheticVideoAndCanStopTwice() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        PeerConnectionFactory.initialize(PeerConnectionFactory.InitializationOptions.builder(context).createInitializationOptions())
        val factory = PeerConnectionFactory.builder().setVideoEncoderFactory(SoftwareVideoEncoderFactory())
            .setVideoDecoderFactory(SoftwareVideoDecoderFactory()).createPeerConnectionFactory()
        val failure = AtomicReference<String?>(null)
        val answered = CountDownLatch(1)
        val received = CountDownLatch(1)
        val published = AtomicBoolean(false)
        val sender = AtomicReference<PeerConnection>()
        val receiver = AtomicReference<RemoteDesktopRtcSession>()
        fun fail(reason: String) { failure.compareAndSet(null, reason); answered.countDown(); received.countDown() }
        val viewer = RemoteDesktopRtcSession.receiver(context, "synthetic-video", VideoSink { video ->
            if (video.rotatedWidth == 160 && video.rotatedHeight == 96) received.countDown()
        }, onLocalDescription = { type, sdp ->
            if (type != "answer") fail("unexpected local description")
            else sender.get().setRemoteDescription(object : SdpObserverAdapter() {
                override fun onSetSuccess() { answered.countDown() }
                override fun onSetFailure(error: String) { fail("answer rejected") }
            }, SessionDescription(SessionDescription.Type.ANSWER, sdp))
        }, onState = { state -> if (state in setOf("failed", "remote-description-failed", "description-failed")) fail(state) }, onRemoteInput = {})
        receiver.set(viewer)
        val peer = requireNotNull(factory.createPeerConnection(PeerConnection.RTCConfiguration(emptyList()), object : PeerConnection.Observer {
            override fun onSignalingChange(state: PeerConnection.SignalingState) = Unit
            override fun onIceConnectionChange(state: PeerConnection.IceConnectionState) = Unit
            override fun onIceConnectionReceivingChange(receiving: Boolean) = Unit
            override fun onIceGatheringChange(state: PeerConnection.IceGatheringState) {
                if (state == PeerConnection.IceGatheringState.COMPLETE && published.compareAndSet(false, true)) {
                    receiver.get().setRemoteDescription("offer", sender.get().localDescription.description) { receiver.get().createAnswer() }
                }
            }
            override fun onIceCandidate(candidate: IceCandidate) = Unit
            override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>) = Unit
            override fun onAddStream(stream: MediaStream) = Unit
            override fun onRemoveStream(stream: MediaStream) = Unit
            override fun onDataChannel(channel: DataChannel) = Unit
            override fun onRenegotiationNeeded() = Unit
            override fun onAddTrack(receiver: RtpReceiver, streams: Array<out MediaStream>) = Unit
        }))
        sender.set(peer)
        val source = factory.createVideoSource(false)
        val track = factory.createVideoTrack("generated", source)
        try {
            peer.addTrack(track)
            peer.createOffer(object : SdpObserverAdapter() {
                override fun onCreateSuccess(description: SessionDescription) {
                    peer.setLocalDescription(object : SdpObserverAdapter() {
                        override fun onSetFailure(error: String) { fail("offer rejected") }
                    }, description)
                }
                override fun onCreateFailure(error: String) { fail("offer creation failed") }
            }, MediaConstraints())
            assertTrue("answer did not arrive", answered.await(15, TimeUnit.SECONDS))
            assertNull(failure.get())
            source.capturerObserver.onCapturerStarted(true)
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(12)
            while (received.count > 0 && System.nanoTime() < deadline) {
                val pixels = JavaI420Buffer.allocate(160, 96)
                for (buffer in listOf(pixels.dataY, pixels.dataU, pixels.dataV)) {
                    while (buffer.hasRemaining()) buffer.put(96.toByte())
                    buffer.rewind()
                }
                val frame = VideoFrame(pixels, 0, System.nanoTime())
                source.capturerObserver.onFrameCaptured(frame)
                frame.release()
                received.await(67, TimeUnit.MILLISECONDS)
            }
            assertNull(failure.get())
            assertEquals("receiver never decoded generated video", 0L, received.count)
        } finally {
            viewer.stop(); viewer.stop()
            peer.close(); peer.dispose()
            track.dispose(); source.dispose(); factory.dispose()
        }
    }

    private open class SdpObserverAdapter : SdpObserver {
        override fun onCreateSuccess(description: SessionDescription) = Unit
        override fun onSetSuccess() = Unit
        override fun onCreateFailure(error: String) = Unit
        override fun onSetFailure(error: String) = Unit
    }
}
