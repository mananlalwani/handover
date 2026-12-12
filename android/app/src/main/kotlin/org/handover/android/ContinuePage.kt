package org.handover.android

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.SystemClock
import java.net.URI
import java.util.UUID

/** Only the live paired session owns the page. Pending intents carry an opaque key. */
internal object ContinuePage {
    private const val TIMEOUT = 15 * 60 * 1000L
    private const val NOTICE = 7312
    data class Page(val id: String, val peer: String, val url: String, val origin: String,
                    val title: String, val expires: Long, val draft: String? = null)
    private var pending: Page? = null
    private val handler by lazy { android.os.Handler(android.os.Looper.getMainLooper()) }
    private var expiry: Runnable? = null

    fun isWebPage(url: String): Boolean = NativeTransport.isValidShareUrl(url) &&
        URI(url).let { it.host != null && it.rawUserInfo == null }

    @Synchronized fun receive(context: Context, peer: String, url: String, title: String) {
        require(peer == NativeTransport.trustedPeerFingerprint(context) && isWebPage(url))
        val uri = URI(url)
        val page = Page(UUID.randomUUID().toString(), peer, url, "${uri.scheme}://${uri.rawAuthority}",
            title.take(240).filterNot { it.isISOControl() }, SystemClock.elapsedRealtime() + TIMEOUT)
        offer(context, page)
    }

    @Synchronized fun receiveDraft(context: Context, peer: String, subject: String, body: String) {
        if (peer != NativeTransport.trustedPeerFingerprint(context)) return
        offer(context, Page(UUID.randomUUID().toString(), peer, "", "Email draft", subject,
            SystemClock.elapsedRealtime() + TIMEOUT, body))
    }

    private fun offer(context: Context, page: Page) {
        expiry?.let(handler::removeCallbacks)
        pending = page
        val app = context.applicationContext
        val key = page.id
        expiry = Runnable { dismiss(app, key) }.also { handler.postDelayed(it, TIMEOUT) }
        val intent = Intent(context, ContinuePageActivity::class.java).setAction(page.id)
        val tap = PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_IMMUTABLE)
        val manager = context.getSystemService(NotificationManager::class.java)
        val channel = NativeTransport.SHARE_CHANNEL
        manager.createNotificationChannel(NotificationChannel(channel, "Received shares", NotificationManager.IMPORTANCE_DEFAULT))
        val notice = Notification.Builder(context, channel)
            .setSmallIcon(android.R.drawable.ic_menu_view)
            .setContentTitle("Continue from Linux · ${page.peer.take(8)}")
            .setContentText(page.origin)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setContentIntent(tap).setTimeoutAfter(TIMEOUT).setAutoCancel(true).build()
        manager.notify(NOTICE, notice)
    }

    @Synchronized fun current(context: Context): Page? {
        val page = pending ?: return null
        if (page.peer == NativeTransport.trustedPeerFingerprint(context) &&
            SystemClock.elapsedRealtime() < page.expires) return page
        clear(context)
        return null
    }

    @Synchronized fun clear(context: Context) {
        expiry?.let(handler::removeCallbacks)
        expiry = null
        pending = null
        context.getSystemService(NotificationManager::class.java).cancel(NOTICE)
    }

    @Synchronized fun dismiss(context: Context, id: String) {
        if (pending?.id == id) clear(context)
    }

    @Synchronized fun open(activity: Activity, id: String?) {
        val page = current(activity)?.takeIf { it.id == id } ?: return
        try {
            val target = if (page.draft != null) {
                Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:"))
                    .putExtra(Intent.EXTRA_SUBJECT, page.title)
                    .putExtra(Intent.EXTRA_TEXT, page.draft)
            } else Intent(Intent.ACTION_VIEW, Uri.parse(page.url)).addCategory(Intent.CATEGORY_BROWSABLE)
            activity.startActivity(target)
            dismiss(activity, page.id)
        } catch (_: android.content.ActivityNotFoundException) {
            android.widget.Toast.makeText(activity, "No compatible app available", android.widget.Toast.LENGTH_SHORT).show()
        }
    }
}

class ContinuePageActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        ContinuePage.open(this, intent.action)
        finish()
    }
}
