package org.handover.android

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.service.notification.StatusBarNotification
import java.util.UUID

/** The desktop receives only an opaque reference. Android owns the original intent. */
internal object NotificationOpens {
    const val TAG = "handover-open-request"
    private const val TTL = 60_000L
    private data class Entry(val id: String, val posted: Long, val target: PendingIntent)
    private data class Offer(val id: String, val key: String, val peer: String, val expires: Long)
    private val entries = LinkedHashMap<String, Entry>()
    private var pending: Offer? = null

    @Synchronized fun clear() { entries.clear(); pending = null }
    @Synchronized fun remove(key: String) {
        entries.remove(key)
        if (pending?.key == key) pending = null
    }

    private fun eligible(sbn: StatusBarNotification): PendingIntent? {
        if (Build.VERSION.SDK_INT < 31 || sbn.notification.visibility == Notification.VISIBILITY_SECRET) return null
        return sbn.notification.contentIntent?.takeIf {
            it.isActivity && it.creatorPackage == sbn.packageName && it.creatorUid == sbn.uid
        }
    }

    @Synchronized fun action(sbn: StatusBarNotification): WireNotificationAction? {
        val target = eligible(sbn) ?: return null
        val entry = entries[sbn.key]?.takeIf { it.posted == sbn.postTime && it.target == target }
            ?: Entry("open-" + UUID.randomUUID(), sbn.postTime, target).also {
                entries[sbn.key] = it
                if (entries.size > 512) entries.remove(entries.keys.first())
            }
        return WireNotificationAction(entry.id, "Review on phone")
    }

    @Synchronized fun resolve(sbn: StatusBarNotification, id: String): PendingIntent? =
        entries[sbn.key]?.takeIf { it.id == id && it.posted == sbn.postTime && it.target == eligible(sbn) }?.target

    @Synchronized fun offer(context: Context, sbn: StatusBarNotification, id: String): Boolean {
        if (resolve(sbn, id) == null) return false
        val peer = NativeTransport.trustedPeerFingerprint(context) ?: return false
        val manager = context.getSystemService(NotificationManager::class.java)
        if (!manager.areNotificationsEnabled()) return false
        val channel = NativeTransport.SHARE_CHANNEL
        return runCatching {
            manager.createNotificationChannel(NotificationChannel(channel, "Received shares", NotificationManager.IMPORTANCE_DEFAULT))
            val tap = PendingIntent.getActivity(context, 0, Intent(context, OpenNotificationActivity::class.java)
                .setAction(id), PendingIntent.FLAG_IMMUTABLE)
            pending = Offer(id, sbn.key, peer, SystemClock.elapsedRealtime() + TTL)
            manager.notify(TAG, 1, Notification.Builder(context, channel)
                .setSmallIcon(android.R.drawable.ic_menu_view)
                .setContentTitle("Open notification on this phone?")
                .setContentText(sbn.packageName)
                .setContentIntent(tap).setTimeoutAfter(TTL).setAutoCancel(true).build())
            true
        }.getOrDefault(false)
    }

    @Synchronized fun consume(context: Context, id: String): String? {
        val offer = pending?.takeIf { it.id == id } ?: return null
        pending = null
        return offer.key.takeIf { SystemClock.elapsedRealtime() < offer.expires &&
            offer.peer == NativeTransport.trustedPeerFingerprint(context) }
    }
}

class OpenNotificationActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        intent.action?.let(HandoverNotificationService::openConfirmed)
        finish()
    }
}
