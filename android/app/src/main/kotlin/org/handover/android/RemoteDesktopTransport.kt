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
import java.net.Socket

/** SDP is private to the current pinned TLS connection, never a broadcast or preference. */
internal class RemoteDesktopTransport(private val transport: NativeTransport, context: Context) {
    private val context = context.applicationContext
    private val main = Handler(Looper.getMainLooper())
    private val manager = this.context.getSystemService(NotificationManager::class.java)
    @Volatile private var sessionId: String? = null
    @Volatile private var owner: Socket? = null

    private fun current(socket: Socket): Boolean = transport.socket === socket && !socket.isClosed &&
        transport.serverFingerprint != null && transport.serverId != null

    private fun send(socket: Socket, id: String, signal: JSONObject) {
        if (!current(socket)) return
        val frame = JSONObject().put("type", "remote_desktop_signal").put("protocol", 1)
            .put("session_id", id).put("signal", signal)
        transport.enqueue { if (current(socket)) transport.writeNow(frame) }
    }

    fun request(message: JSONObject) {
        val socket = transport.socket ?: return
        if (!current(socket)) return
        val id = message.optString("session_id")
        if (!RemoteDesktopCapture.validId(id)) return
        main.post {
            if (!current(socket)) return@post
            if (message.optString("target") != "phone" || message.optString("mode") !in setOf("desktop", "presentation")) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", "unsupported"))
                return@post
            }
            if (!manager.areNotificationsEnabled()) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", "permission_denied"))
                return@post
            }
            if (sessionId != null) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", JSONObject.NULL))
                return@post
            }
            var permissionSent = false
            val request = RemoteDesktopCapture.Request(id, "Your paired desktop",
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
                                    send(socket, id, JSONObject().put("kind", "permission").put("screen", true).put("input", false))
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
                                send(socket, id, JSONObject().put("kind", "stop").put("failure", failure ?: JSONObject.NULL))
                                manager.cancel(1804)
                                sessionId = null
                                owner = null
                            }
                        }
                    }
                },
                onInput = { /* The advertised input permission is false. */ },
                preview = message.optString("mode") == "desktop")
            val consent = RemoteDesktopCapture.register(context, request)
            if (consent == null) {
                send(socket, id, JSONObject().put("kind", "stop").put("failure", JSONObject.NULL))
                return@post
            }
            sessionId = id
            owner = socket
            manager.createNotificationChannel(NotificationChannel("remote_requests", "Screen sharing requests", NotificationManager.IMPORTANCE_DEFAULT))
            val decline = PendingIntent.getBroadcast(context, 0,
                Intent(context, RemoteDesktopDeclineReceiver::class.java)
                    .setData(Uri.parse("handover-internal://decline/$id")).putExtra("session_id", id),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_CANCEL_CURRENT)
            val notification = Notification.Builder(context, "remote_requests")
                .setSmallIcon(R.drawable.ic_handover).setContentTitle("Share your screen?")
                .setContentText("Your paired desktop is requesting a read-only screen view.")
                .setContentIntent(consent).setDeleteIntent(decline).setTimeoutAfter(60_000)
                .addAction(Notification.Action.Builder(null, "Review", consent).build())
                .addAction(Notification.Action.Builder(null, "Decline", decline).build()).build()
            manager.notify(1804, notification)
        }
    }

    fun signal(message: JSONObject) {
        val socket = transport.socket ?: return
        val id = message.optString("session_id")
        if (!current(socket)) return
        main.post {
            if (!current(socket) || owner !== socket || sessionId != id) return@post
            val signal = message.optJSONObject("signal") ?: return@post
            when (signal.optString("kind")) {
                "answer" -> RemoteDesktopCapture.receiveAnswer(id, signal.optString("sdp"))
                "stop" -> RemoteDesktopCapture.cancel(id)
                "mode" -> {
                    if (signal.optString("mode") in setOf("desktop", "presentation") && signal.opt("preview") is Boolean) {
                        RemoteDesktopCapture.setPreview(id, signal.optBoolean("preview", false))
                    }
                }
            }
        }
    }

    fun close() {
        val id = sessionId
        sessionId = null
        owner = null
        main.post {
            manager.cancel(1804)
            if (id != null) RemoteDesktopCapture.cancel(id)
        }
    }
}

class RemoteDesktopDeclineReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val id = intent.getStringExtra("session_id").orEmpty()
        if (RemoteDesktopCapture.validId(id)) RemoteDesktopCapture.cancel(id)
    }
}
