package org.handover.android

import android.content.Context
import android.widget.Switch
import org.json.JSONArray
import org.json.JSONObject

internal fun MainActivity.buildPhoneAppsPage(): android.view.View {
    val prefs = getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
    val toggle = Switch(this).apply {
        text = "Share app list with paired desktop"
        fun refresh() {
            val peer = prefs.getString(NativeTransport.PIN_KEY, null)
            isEnabled = peer != null
            isChecked = peer != null && prefs.getString(NativeTransport.APP_LIST_PEER, null) == peer
        }
        refresh()
        setOnClickListener {
            val peer = prefs.getString(NativeTransport.PIN_KEY, null)
            prefs.edit().putString(NativeTransport.APP_LIST_PEER, peer.takeIf { isChecked }).apply()
            refresh()
        }
        addOnAttachStateChangeListener(object : android.view.View.OnAttachStateChangeListener {
            override fun onViewAttachedToWindow(view: android.view.View) = refresh()
            override fun onViewDetachedFromWindow(view: android.view.View) = Unit
        })
    }
    return featurePage(
        "Phone apps", "Find an app on Linux and open it on your phone.",
        panel(sectionTitle("App picker"), toggle,
            description("When you browse apps in Handover Control, your paired desktop can read launcher names and package IDs. You still approve each launch on this phone.")),
    )
}

internal fun NativeTransport.sendLauncherApps(requestId: String) {
    val session = pairedOutput() ?: return
    if (!NativeTransport.isTransferId(requestId)) return
    fun allowed() = preferences.getString(NativeTransport.APP_LIST_PEER, null) == session.fingerprint
    val result = JSONObject().put("type", "app_list").put("protocol", 1).put("request_id", requestId)
    val apps = JSONArray()
    result.put("apps", apps).put("truncated", false)
    if (!allowed()) {
        sendTo(session, result.put("enabled", false))
        return
    }
    // Package manager queries must not block the transport reader or the UI.
    try {
        fileRequestWorkers.execute {
            if (!ownsOutput(session) || !allowed()) return@execute
            var remaining = 60 * 1024
            for ((id, name) in ContinuePage.launcherApps(context)) {
                val app = JSONObject().put("id", id).put("name", name)
                remaining -= app.toString().toByteArray().size + 1
                if (remaining < 0 || apps.length() == 512) {
                    result.put("truncated", true)
                    break
                }
                apps.put(app)
            }
            sendTo(session, result.put("enabled", true), ::allowed)
        }
    } catch (_: java.util.concurrent.RejectedExecutionException) {
        // A full worker queue leaves the bounded desktop request to time out.
    }
}
