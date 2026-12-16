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
                    val title: String, val expires: Long, val draft: String? = null,
                    val launch: AppRequest? = null) {
        // Only strip the leading page selector emitted by handoverctl. Preserve
        // escaping, query parameters and any other reader-specific options.
        fun withoutPageNumber(): String? {
            val raw = url.substringAfter('#', "")
            val page = raw.substringBefore('&').removePrefix("page=").toUIntOrNull() ?: return null
            if (!raw.startsWith("page=") || page == 0u ||
                title != "PDF · page $page") return null
            val other = raw.substringAfter('&', "")
            return url.substringBefore('#') + if (other.isEmpty()) "" else "#$other"
        }
    }

    class AppRequest(val packageName: String, val connected: () -> Boolean)

    private val launcherId = Regex("[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z][a-zA-Z0-9_]*)+")

    internal fun launcherApps(context: Context): Sequence<Pair<String, String>> {
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val manager = context.packageManager
        return manager.queryIntentActivities(intent, 0).asSequence()
            .filter { it.activityInfo.exported && it.activityInfo.enabled }
            .distinctBy { it.activityInfo.packageName }
            .mapNotNull { result ->
                val id = result.activityInfo.packageName
                if (id.length > 255 || !launcherId.matches(id)) return@mapNotNull null
                val label = result.loadLabel(manager).toString().filterNot { it.isISOControl() }.trim()
                id to (label.takeIf { it.isNotEmpty() && it.toByteArray().size <= 256 } ?: id)
            }
    }

    internal fun launcherAppName(context: Context, appId: String): String {
        if (appId.length > 255 || !launcherId.matches(appId)) return appId
        val manager = context.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER).setPackage(appId)
        val resolved = manager.queryIntentActivities(intent, 0)
            .firstOrNull { it.activityInfo.packageName == appId && it.activityInfo.exported && it.activityInfo.enabled }
            ?: return appId
        val label = resolved.loadLabel(manager).toString().filterNot { it.isISOControl() }.trim()
        return label.takeIf { it.isNotEmpty() && it.toByteArray().size <= 256 } ?: appId
    }

    internal fun launcherIntent(context: Context, appId: String): Intent? {
        if (appId.length > 255 || !launcherId.matches(appId)) return null
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER).setPackage(appId)
        val info = context.packageManager.queryIntentActivities(intent, 0)
            .firstOrNull { it.activityInfo.packageName == appId && it.activityInfo.exported && it.activityInfo.enabled }
            ?.activityInfo ?: return null
        return intent.setClassName(appId, info.name)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED)
    }

    @Synchronized fun receiveApp(context: Context, session: NativeTransport.OutputSession, appId: String,
                                 connected: () -> Boolean) {
        if (!connected() || appId.length > 255 || !launcherId.matches(appId)) return
        val app = AppRequest(appId, connected)
        offer(context, Page(UUID.randomUUID().toString(), session.fingerprint, "", "Open phone app",
            launcherAppName(context, appId), SystemClock.elapsedRealtime() + TIMEOUT, launch = app))
    }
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
        val intent = if (page.launch != null || page.withoutPageNumber() != null) {
            Intent(context, MainActivity::class.java).setAction(page.id)
        } else Intent(context, ContinuePageActivity::class.java).setAction(page.id)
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
            page.launch?.connected?.invoke() != false && SystemClock.elapsedRealtime() < page.expires) return page
        clear(context)
        return null
    }

    @Synchronized fun clearApp(context: Context) {
        if (pending?.launch != null) clear(context)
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

    @Synchronized fun open(activity: Activity, id: String?, normalDocument: Boolean = false) {
        val page = current(activity)?.takeIf { it.id == id } ?: return
        val fallback = page.withoutPageNumber()
        val url = if (normalDocument) fallback ?: return else page.url
        try {
            val target = if (page.launch != null) {
                if (activity.getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked) return
                launcherIntent(activity, page.launch.packageName) ?: throw android.content.ActivityNotFoundException()
            } else if (page.draft != null) {
                Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:"))
                    .putExtra(Intent.EXTRA_SUBJECT, page.title)
                    .putExtra(Intent.EXTRA_TEXT, page.draft)
            } else Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)
            activity.startActivity(target)
            // Android cannot tell us whether a reader honored the fragment.
            if (normalDocument || fallback == null) dismiss(activity, page.id)
        } catch (_: SecurityException) {
            android.widget.Toast.makeText(activity, "Android blocked this launch", android.widget.Toast.LENGTH_SHORT).show()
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
