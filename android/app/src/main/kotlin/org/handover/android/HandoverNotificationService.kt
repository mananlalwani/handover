package org.handover.android

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.RemoteInput
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Log
import android.util.LruCache
import org.json.JSONObject

/** Phone-side notification state for the native backend.
 *
 * Posted/removed events come from the platform [NotificationListenerService];
 * dismissal, action, and reply requests arrive over the native transport after
 * the desktop is paired. Normal clients never see which backend produced a
 * notification: the daemon normalizes these into the shared Handover model.
 */
data class WireNotificationAction(val id: String, val label: String)

data class WireNotification(
    val key: String,
    val app: String,
    val title: String,
    val body: String,
    val clearable: Boolean,
    val actions: List<WireNotificationAction>,
    val replySupported: Boolean,
    val progress: Map<String, Any>? = null,
)

class HandoverNotificationService : NotificationListenerService() {
    override fun onListenerConnected() {
        instance = this
        Log.i(TAG, "Notification listener connected")
        pushSync()
    }

    override fun onListenerDisconnected() {
        if (instance === this) {
            instance = null
            NotificationOpens.clear()
            appLabelCache.evictAll()
        }
        Log.i(TAG, "Notification listener disconnected")
        // Keep daemon state on transient disconnects; a reconnect resyncs.
        // When the permission itself was revoked, report disabled so the
        // daemon clears stale entries instead of showing ghosts.
        if (!isEnabled(this)) transport?.syncNotifications(false, emptyList())
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        NotificationOpens.remove(sbn.key)
        snapshot(this, sbn)?.let { transport?.publishNotification(it) }
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        val key = sbn.key ?: return
        NotificationOpens.remove(key)
        if (isValidKey(key) && NotificationForwarding(this).isAllowed(sbn.packageName)) {
            transport?.retractNotification(key)
        }
    }

    /** Push the full current list; called on connect and on transport request. */
    fun pushSync() {
        val (enabled, list) = snapshotFor(this)
        transport?.syncNotifications(enabled, list)
    }

    /** Show a desktop-originated notification locally. The daemon only reports
     * acceptance of the transport command; Android owns actual presentation. */
    fun postRemote(requestId: String, app: String, title: String, body: String): Boolean {
        if (requestId.isEmpty() || app.isEmpty() || title.isEmpty()) return false
        val safeApp = app.take(MAX_APP)
        val safeTitle = title.take(MAX_TITLE)
        val safeBody = body.take(MAX_BODY)
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(REMOTE_CHANNEL, "Desktop notifications", NotificationManager.IMPORTANCE_DEFAULT),
        )
        val notification = Notification.Builder(this, REMOTE_CHANNEL)
            .setSmallIcon(android.R.drawable.stat_notify_chat)
            .setContentTitle(safeTitle)
            .setContentText(safeBody)
            .setSubText(safeApp)
            .setAutoCancel(true)
            .build()
        manager.notify(requestId.hashCode(), notification)
        return true
    }

    companion object {
        private const val TAG = "HandoverNotifications"
        private const val REMOTE_CHANNEL = "handover_desktop_notifications"
        // Same-process service ownership: the foreground service sets this on
        // create and clears it on destroy. Suppressed because the transport
        // holds the application context, not an activity.
        @SuppressLint("StaticFieldLeak")
        @Volatile var transport: NativeTransport? = null
        @Volatile private var instance: HandoverNotificationService? = null
        private val appLabelCache = LruCache<String, String>(128)

        const val MAX_KEY = 256
        const val MAX_APP = 128
        const val MAX_TITLE = 512
        const val MAX_BODY = 4096
        const val MAX_ACTIONS = 8
        const val MAX_ACTION_ID = 64
        const val MAX_ACTION_LABEL = 128
        const val MAX_REPLY_TEXT = 1024

        /** Whether the user granted notification-listener access to this app. */
        fun isEnabled(context: Context): Boolean {
            val flat = Settings.Secure.getString(
                context.contentResolver, "enabled_notification_listeners",
            ) ?: return false
            val me = ComponentName(context, HandoverNotificationService::class.java)
            return flat.split(':').any {
                runCatching {
                    ComponentName.unflattenFromString(it) == me
                }.getOrDefault(false)
            }
        }

        fun isValidKey(key: String): Boolean =
            key.isNotEmpty() && key.length <= MAX_KEY && key.none { it.isISOControl() }

        fun truncateTo(value: String, max: Int): String =
            if (value.length <= max) value else value.substring(0, max)

        /** Serialize refreshes with listener callbacks so an old snapshot cannot undo a choice. */
        fun requestSync(context: Context) {
            val app = context.applicationContext
            val sync = Runnable {
                val (enabled, list) = snapshotFor(app)
                transport?.syncNotifications(enabled, list)
            }
            if (Looper.myLooper() == Looper.getMainLooper()) sync.run()
            else Handler(Looper.getMainLooper()).post(sync)
        }

        internal fun activePackages(): Set<String> =
            runCatching { instance?.activeNotifications?.map { it.packageName }?.toSet() }
                .getOrNull().orEmpty()

        /** Current permission state plus the active notification list. */
        fun snapshotFor(context: Context): Pair<Boolean, List<WireNotification>> {
            if (!isEnabled(context)) return false to emptyList()
            val svc = instance ?: return true to emptyList()
            val list = runCatching { svc.activeNotifications }.getOrNull()
                ?.mapNotNull { snapshot(svc, it) } ?: emptyList()
            // Never log titles or bodies; counts only.
            Log.i(TAG, "Notification sync: ${list.size} active")
            return true to list
        }

        fun postRemote(requestId: String, app: String, title: String, body: String): Boolean =
            instance?.postRemote(requestId, app, title, body) == true

        internal fun progress(current: Int, max: Int, indeterminate: Boolean): Map<String, Any>? = when {
            indeterminate -> mapOf("kind" to "indeterminate")
            max > 0 && current in 0..max -> mapOf("kind" to "measured", "current" to current, "total" to max)
            else -> null
        }

        /** Map one platform notification into the wire model. Null when unusable. */
        fun snapshot(context: Context, sbn: StatusBarNotification): WireNotification? {
            val key = sbn.key ?: return null
            if (!isValidKey(key)) return null
            if (sbn.packageName == context.packageName && sbn.tag == NotificationOpens.TAG) return null
            val settings = NotificationForwarding(context)
            settings.remember(sbn.packageName)
            if (!settings.isAllowed(sbn.packageName)) return null
            val app = truncateTo(appName(context, sbn), MAX_APP)
            val extras = sbn.notification.extras
            val title = truncateTo(
                extras.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty(), MAX_TITLE,
            )
            val body = truncateTo(
                extras.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString()
                    ?: extras.getCharSequence(Notification.EXTRA_TEXT)?.toString().orEmpty(),
                MAX_BODY,
            )
            val platformActions = remoteActions(sbn.notification)
            val actions = NotificationOpens.actionIds(sbn, platformActions)
            val open = if (actions.size < MAX_ACTIONS) NotificationOpens.action(sbn) else null
            val replySupported = platformActions.any { (_, action) -> hasFreeFormReply(action) }
            return WireNotification(
                key = key,
                app = app,
                title = title,
                body = body,
                clearable = sbn.isClearable,
                actions = actions + listOfNotNull(open),
                replySupported = replySupported,
                progress = progress(extras.getInt(Notification.EXTRA_PROGRESS, -1),
                    extras.getInt(Notification.EXTRA_PROGRESS_MAX),
                    extras.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE)),
            )
        }

        private fun appName(context: Context, sbn: StatusBarNotification): String {
            val pkg = sbn.packageName
            appLabelCache.get(pkg)?.let { return it }
            return runCatching {
                val pm = context.packageManager
                val info = pm.getApplicationInfo(pkg, 0)
                pm.getApplicationLabel(info).toString().ifEmpty { pkg }.also { label ->
                    appLabelCache.put(pkg, label)
                }
            }.getOrDefault(pkg)
        }

        private fun activeForwarded(svc: HandoverNotificationService, key: String): StatusBarNotification? =
            runCatching { svc.activeNotifications }.getOrNull()
                ?.firstOrNull { it.key == key && NotificationForwarding(svc).isAllowed(it.packageName) }

        // Use the same policy at advertisement and execution. Calling a
        // PendingIntent directly does not run SystemUI's unlock check.
        private fun remoteActions(notification: Notification): List<IndexedValue<Notification.Action>> =
            notification.actions.orEmpty().take(MAX_ACTIONS).withIndex().filter { (_, action) ->
                action.actionIntent != null && !action.title.isNullOrBlank() &&
                    (Build.VERSION.SDK_INT < 31 || !action.isAuthenticationRequired)
            }

        private fun hasFreeFormReply(action: Notification.Action): Boolean =
            action.remoteInputs?.any { it.allowFreeFormInput } == true

        fun dismiss(key: String): Boolean {
            if (!isValidKey(key)) return false
            val svc = instance ?: return false
            if (activeForwarded(svc, key) == null) return false
            return runCatching {
                svc.cancelNotification(key)
                true
            }.getOrDefault(false)
        }

        fun invokeAction(key: String, actionId: String): Boolean {
            if (!isValidKey(key) || actionId.isEmpty() || actionId.length > MAX_ACTION_ID) {
                return false
            }
            val svc = instance ?: return false
            // SystemUI normally applies this gate; direct PendingIntent sends
            // must not bypass it, even when an app omitted the action flag.
            if (svc.getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked) return false
            val sbn = activeForwarded(svc, key) ?: return false
            if (actionId.startsWith("open-")) return NotificationOpens.offer(svc, sbn, actionId)
            val target = NotificationOpens.resolveAction(sbn, actionId) ?: return false
            return runCatching {
                target.send()
                true
            }.getOrDefault(false)
        }

        internal fun openConfirmed(id: String) {
            val svc = instance ?: return
            if (svc.getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked) return
            val key = NotificationOpens.consume(svc, id) ?: return
            val current = activeForwarded(svc, key) ?: return
            NotificationOpens.resolve(current, id)?.let { runCatching { it.send() } }
        }

        fun reply(key: String, text: String): Boolean {
            if (!isValidKey(key) || text.isBlank() || text.length > MAX_REPLY_TEXT) return false
            val svc = instance ?: return false
            if (svc.getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked) return false
            val sbn = activeForwarded(svc, key) ?: return false
            val action = remoteActions(sbn.notification).firstOrNull { (_, candidate) ->
                hasFreeFormReply(candidate)
            }?.value ?: return false
            val inputs = action.remoteInputs ?: return false
            return runCatching {
                val intent = Intent()
                val bundle = Bundle()
                for (remoteInput in inputs) {
                    if (remoteInput.allowFreeFormInput) {
                        bundle.putCharSequence(remoteInput.resultKey, text)
                    }
                }
                RemoteInput.addResultsToIntent(inputs, intent, bundle)
                action.actionIntent.send(svc, 0, intent)
                true
            }.getOrDefault(false)
        }

        fun postJson(notification: WireNotification): JSONObject =
            JSONObject(postMap(notification))

        /** Pure map form of [postJson] for unit tests (android.jar stubs out
         * org.json under local unit tests, so assertions target the map). */
        fun postMap(notification: WireNotification): Map<String, Any?> = mapOf(
            "type" to "notification_post",
            "protocol" to 1,
            "key" to notification.key,
            "app" to notification.app,
            "title" to notification.title,
            "body" to notification.body,
            "clearable" to notification.clearable,
            "actions" to notification.actions.map { mapOf("id" to it.id, "label" to it.label) },
            "reply_supported" to notification.replySupported,
            "progress" to notification.progress,
        )

        fun syncJson(enabled: Boolean, notifications: List<WireNotification>): JSONObject =
            JSONObject(syncMap(enabled, notifications))

        /** Pure map form of [syncJson] for unit tests. */
        fun syncMap(enabled: Boolean, notifications: List<WireNotification>): Map<String, Any?> =
            mapOf(
                "type" to "notifications_sync",
                "protocol" to 1,
                "enabled" to enabled,
                "notifications" to notifications.map {
                    mapOf(
                        "key" to it.key,
                        "app" to it.app,
                        "title" to it.title,
                        "body" to it.body,
                        "clearable" to it.clearable,
                        "actions" to it.actions.map { action ->
                            mapOf("id" to action.id, "label" to action.label)
                        },
                        "reply_supported" to it.replySupported,
                        "progress" to it.progress,
                    )
                },
            )
    }
}
