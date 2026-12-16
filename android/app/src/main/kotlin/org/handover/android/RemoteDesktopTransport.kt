package org.handover.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import org.webrtc.EglBase
import org.webrtc.VideoSink
import java.net.Socket
import java.util.UUID
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

/** SDP is private to the current pinned TLS connection, never a broadcast or preference. */
internal class RemoteDesktopTransport(private val transport: NativeTransport, context: Context) {
    private val context = context.applicationContext
    private val main = Handler(Looper.getMainLooper())
    private val manager = this.context.getSystemService(NotificationManager::class.java)
    private val pendingControl = AtomicInteger()
    private val pendingStop = AtomicReference<Pair<Socket, String>?>()

    @Volatile
    private var sessionId: String? = null

    @Volatile
    private var owner: Socket? = null

    private var viewer: RemoteDesktopRtcSession? = null
    private var viewerState: ((String, Boolean) -> Unit)? = null
    private var viewerSink: VideoSink? = null
    private var viewerEglContext: EglBase.Context? = null
    private var viewing = false
    private var permitted = false
    private var inputAllowed = false
    private var connected = false
    private var offered = false

    /** Called by the visible viewer on the main thread. No automatic reconnect or consent reuse. */
    fun beginViewer(
        mode: String,
        sink: VideoSink,
        sharedEglContext: EglBase.Context? = null,
        state: (String, Boolean) -> Unit,
    ): String? {
        check(Looper.myLooper() == Looper.getMainLooper())
        val socket = transport.socket ?: return null
        if (
            !current(socket) ||
            !transport.remoteDesktopHostSupported ||
            sessionId != null ||
            mode !in setOf("desktop", "presentation")
        ) {
            return null
        }
        val id = UUID.randomUUID().toString()
        sessionId = id
        owner = socket
        viewing = true
        viewerSink = sink
        viewerEglContext = sharedEglContext
        viewerState = state
        permitted = false
        inputAllowed = false
        connected = false
        offered = false
        val request = JSONObject()
            .put("type", "remote_desktop_request")
            .put("protocol", 1)
            .put("session_id", id)
            .put("target", "computer")
            .put("mode", mode)
        val output = transport.pairedOutput()
        val queued = output != null && transport.sendTo(output, request) {
            current(socket) && sessionId == id && owner === socket
        }
        if (!queued) {
            endViewer(id, "Could not send request", "transport_failed")
            return null
        }
        state("Approve sharing on your computer, then choose a screen.", false)
        main.postDelayed({
            if (sessionId == id && viewing && !permitted) {
                endViewer(id, "Screen request timed out", "timed_out")
            }
        }, 180_000)
        return id
    }

    private fun viewerSignal(socket: Socket, id: String, signal: JSONObject) {
        when (signal.optString("kind")) {
            "permission" -> {
                if (permitted || offered || signal.opt("screen") != true || signal.opt("input") !is Boolean) {
                    endViewer(id, "Invalid screen permission", "transport_failed")
                    return
                }
                permitted = true
                inputAllowed = signal.optBoolean("input", false)
                viewerState?.invoke("Connecting…", false)
                main.postDelayed({
                    if (sessionId == id && viewing && !connected) {
                        endViewer(id, "Connection timed out", "timed_out")
                    }
                }, 30_000)
            }
            "offer" -> {
                val sdp = signal.optString("sdp")
                if (!permitted || offered || !RemoteDesktopRtcSession.validDescription("offer", sdp)) {
                    endViewer(id, "Invalid screen offer", "transport_failed")
                    return
                }
                offered = true
                val sink = viewerSink ?: run {
                    endViewer(id, "Could not start screen viewer", "transport_failed")
                    return
                }
                val sharedEgl = viewerEglContext
                RemoteDesktopRtcSession.initExecutor.execute {
                    val created = try {
                        RemoteDesktopRtcSession.receiver(
                            context,
                            id,
                            sink,
                            sharedEgl,
                            onLocalDescription = { type, description ->
                                main.post {
                                    if (sessionId == id && owner === socket && viewing && type == "answer") {
                                        send(socket, id, JSONObject().put("kind", "answer").put("sdp", description))
                                    }
                                }
                            },
                            onState = { status ->
                                main.post {
                                    if (sessionId == id && owner === socket && viewing) {
                                        when (status) {
                                            "connecting" -> Unit
                                            "connected" -> {
                                                connected = true
                                                val label = if (inputAllowed) {
                                                    "Connected · Control allowed"
                                                } else {
                                                    "Connected · View only"
                                                }
                                                viewerState?.invoke(label, inputAllowed)
                                            }
                                            else -> endViewer(id, "Screen sharing ended", "transport_failed")
                                        }
                                    }
                                }
                            },
                            onRemoteInput = { /* No input is accepted by a viewer. */ },
                        )
                    } catch (_: Exception) {
                        main.post {
                            if (sessionId == id && owner === socket && viewing) {
                                endViewer(id, "Could not start screen viewer", "transport_failed")
                            }
                        }
                        return@execute
                    }
                    main.post {
                        if (sessionId != id || owner !== socket || !viewing) {
                            RemoteDesktopRtcSession.initExecutor.execute { created.stop() }
                            return@post
                        }
                        viewer = created
                        created.setRemoteDescription("offer", sdp) {
                            main.post {
                                if (sessionId == id && owner === socket && viewing) {
                                    viewer?.createAnswer()
                                }
                            }
                        }
                    }
                }
            }
            "stop" -> {
                val reason = when (signal.optString("failure")) {
                    "permission_denied" -> "Screen sharing was declined"
                    "unsupported" -> "Desktop sharing is unavailable on this computer"
                    "timed_out" -> "Screen sharing timed out"
                    "disconnected" -> "Computer disconnected"
                    else -> "Screen sharing ended"
                }
                endViewer(id, reason, null, notifyPeer = false)
            }
        }
    }

    fun setViewerMode(id: String, presentation: Boolean, preview: Boolean): Boolean {
        val socket = owner ?: return false
        if (sessionId != id || !viewing || !connected || !current(socket)) return false
        send(
            socket,
            id,
            JSONObject()
                .put("kind", "mode")
                .put("mode", if (presentation) "presentation" else "desktop")
                .put("preview", preview),
        )
        return true
    }

    fun viewerInput(id: String, frame: JSONObject): Boolean {
        val socket = owner ?: return false
        if (sessionId != id || !viewing || !connected || !inputAllowed || !current(socket)) return false
        frame.put("protocol", 1).put("session_id", id)
        val output = transport.pairedOutput() ?: return false
        return transport.sendTo(output, frame) {
            sessionId == id && owner === socket && connected && inputAllowed && current(socket)
        }
    }

    fun endViewer(
        id: String,
        reason: String = "Screen sharing ended",
        failure: String? = null,
        notifyPeer: Boolean = true,
        onStopped: (() -> Unit)? = null,
    ) {
        if (sessionId != id || !viewing) {
            onStopped?.invoke()
            return
        }
        owner?.let {
            if (notifyPeer) {
                send(
                    it,
                    id,
                    JSONObject().put("kind", "stop").put("failure", failure ?: JSONObject.NULL),
                )
            }
        }
        sessionId = null
        owner = null
        viewing = false
        connected = false
        inputAllowed = false
        viewerSink = null
        viewerEglContext = null
        val callback = viewerState
        viewerState = null
        val previous = viewer
        viewer = null
        RemoteDesktopRtcSession.initExecutor.execute {
            try {
                previous?.stop()
            } finally {
                onStopped?.let { done -> main.post(done) }
            }
        }
        callback?.invoke(reason, false)
    }

    private fun current(socket: Socket): Boolean = transport.socket === socket &&
        !socket.isClosed &&
        transport.serverFingerprint != null &&
        transport.serverId != null

    private fun send(socket: Socket, id: String, signal: JSONObject) {
        if (!current(socket)) return
        val frame = JSONObject()
            .put("type", "remote_desktop_signal")
            .put("protocol", 1)
            .put("session_id", id)
            .put("signal", signal)
        transport.pairedOutput()?.let { output ->
            transport.sendTo(output, frame) { current(socket) }
        }
    }

    fun request(message: JSONObject) {
        val socket = transport.socket ?: return
        if (!current(socket)) return
        val id = message.optString("session_id")
        if (!RemoteDesktopCapture.validId(id) || !enqueueControl()) return
        main.post {
            try {
            if (!current(socket)) return@post
            if (
                message.optString("target") != "phone" ||
                message.optString("mode") !in setOf("desktop", "presentation")
            ) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", "unsupported"))
                return@post
            }
            if (!manager.areNotificationsEnabled() ||
                context.getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked
            ) {
                send(
                    socket,
                    id,
                    JSONObject().put("kind", "stop").put("failure", "permission_denied"),
                )
                return@post
            }
            if (sessionId != null) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", JSONObject.NULL))
                return@post
            }
            var permissionSent = false
            val request = RemoteDesktopCapture.Request(
                id,
                "Your paired desktop",
                onDescription = { type, sdp ->
                    if (sessionId == id && owner === socket && type == "offer") {
                        send(socket, id, JSONObject().put("kind", "offer").put("sdp", sdp))
                    }
                },
                onState = { state ->
                    if (sessionId == id && owner === socket) {
                        when (state) {
                            "connecting" -> {
                                manager.cancel(1804)
                                if (!permissionSent) {
                                    permissionSent = true
                                    send(
                                        socket,
                                        id,
                                        JSONObject()
                                            .put("kind", "permission")
                                            .put("screen", true)
                                            .put("input", RemoteDesktopCapture.controlApproved(id)),
                                    )
                                }
                            }
                            "connected" -> Unit // The desktop establishes its own media state.
                            else -> {
                                val failure = when (state) {
                                    "permission-denied" -> "permission_denied"
                                    "timed-out" -> "timed_out"
                                    "closed", "capture-revoked" -> null
                                    else -> "transport_failed"
                                }
                                send(
                                    socket,
                                    id,
                                    JSONObject()
                                        .put("kind", "stop")
                                        .put("failure", failure ?: JSONObject.NULL),
                                )
                                manager.cancel(1804)
                                sessionId = null
                                owner = null
                            }
                        }
                    }
                },
                onInput = { bytes -> RemotePhoneInput.receive(id, bytes) },
                preview = message.optString("mode") == "desktop",
                audio = transport.pairedOutput()?.takeIf { it.socket === socket && transport.castAudioSupported && android.os.Build.VERSION.SDK_INT >= 29 && message.optString("mode") == "desktop" }?.let { CastPlayback(transport, it, id) },
            )
            val consent = RemoteDesktopCapture.register(context, request)
            if (consent == null) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", JSONObject.NULL))
                return@post
            }
            sessionId = id
            owner = socket
            manager.createNotificationChannel(
                NotificationChannel(
                    "remote_requests",
                    "Screen sharing requests",
                    NotificationManager.IMPORTANCE_DEFAULT,
                ),
            )
            val decline = PendingIntent.getBroadcast(
                context,
                0,
                Intent(context, RemoteDesktopDeclineReceiver::class.java)
                    .setData(Uri.parse("handover-internal://decline/$id"))
                    .putExtra("session_id", id),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_CANCEL_CURRENT,
            )
            val notification = Notification.Builder(context, "remote_requests")
                .setSmallIcon(R.drawable.ic_handover)
                .setContentTitle("Share your screen?")
                .setContentText(
                    "Your paired desktop is requesting screen sharing. Review the permissions before sharing.",
                )
                .setContentIntent(consent)
                .setDeleteIntent(decline)
                .setTimeoutAfter(60_000)
                .addAction(Notification.Action.Builder(null, "Review", consent).build())
                .addAction(Notification.Action.Builder(null, "Decline", decline).build())
                .build()
            manager.notify(1804, notification)
            } finally {
                pendingControl.decrementAndGet()
            }
        }
    }

    private fun enqueueControl(): Boolean {
        while (true) {
            val current = pendingControl.get()
            if (current >= 8) return false
            if (pendingControl.compareAndSet(current, current + 1)) return true
        }
    }

    fun signal(message: JSONObject): Boolean {
        val socket = transport.socket ?: return false
        val id = message.optString("session_id")
        if (!current(socket) || !RemoteDesktopCapture.validId(id)) return false
        val signal = message.optJSONObject("signal") ?: return false
        val stop = if (signal.optString("kind") == "stop") socket to id else null
        if (stop != null) {
            while (true) {
                val previous = pendingStop.get()
                // One reserved slot keeps stop available when input fills the
                // normal queue. Coalesce duplicates; fail closed on a flood
                // of distinct stops rather than losing a real cancellation.
                if (previous != null) {
                    if (previous.first === socket && previous.second != id) runCatching(socket::close)
                    return false
                }
                if (pendingStop.compareAndSet(null, stop)) break
            }
        } else if (!enqueueControl()) return false
        fun release() {
            if (stop != null) pendingStop.compareAndSet(stop, null)
            else pendingControl.decrementAndGet()
        }
        val posted = main.post {
            try {
            if (!current(socket) || owner !== socket || sessionId != id) return@post
            if (viewing) {
                viewerSignal(socket, id, signal)
                return@post
            }
            when (signal.optString("kind")) {
                "input" -> signal.optJSONObject("command")?.let { command ->
                    RemotePhoneInput.receive(id, command.toString().toByteArray(Charsets.UTF_8))
                }
                "answer" -> RemoteDesktopCapture.receiveAnswer(id, signal.optString("sdp"))
                "stop" -> RemoteDesktopCapture.cancel(id)
                "mode" -> {
                    if (
                        signal.optString("mode") in setOf("desktop", "presentation") &&
                        signal.opt("preview") is Boolean
                    ) {
                        RemoteDesktopCapture.setPreview(id, signal.optBoolean("preview", false))
                    }
                }
            }
            } finally {
                release()
            }
        }
        if (!posted) release()
        return posted
    }

    fun close() {
        // Every session mutation runs on main, in the same order as inbound signals.
        val socket = transport.socket ?: owner
        main.post {
            if (owner !== socket) return@post
            val id = sessionId
            if (viewing && id != null) {
                endViewer(id, "Computer disconnected", notifyPeer = false)
            } else {
                sessionId = null
                owner = null
                manager.cancel(1804)
                if (id != null) RemoteDesktopCapture.cancel(id)
            }
        }
    }
}

class RemoteDesktopDeclineReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val id = intent.getStringExtra("session_id").orEmpty()
        if (RemoteDesktopCapture.validId(id)) RemoteDesktopCapture.cancel(id)
    }
}
