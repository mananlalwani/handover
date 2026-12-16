package org.handover.android

import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.RippleDrawable
import android.text.Editable
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Switch
import android.widget.TextView
import java.util.concurrent.CompletableFuture

internal fun MainActivity.openNotificationForwarding() {
    reopenNotifications?.let { it(); return }
    val activity = this
    val settings = NotificationForwarding(this)
    // Overlap package discovery with page construction, only after the user opens it.
    fun scan(previous: List<NotificationForwarding.App>) = CompletableFuture.supplyAsync {
        android.os.Trace.beginSection("Handover.notificationApps")
        try { runCatching { settings.apps(previous) } } finally { android.os.Trace.endSection() }
    }
    val initialScan = scan(emptyList())
    val ink = palette.onSurface
    val muted = palette.onSurfaceVariant
    val search = styledEditText("Search apps").apply {
        setSingleLine(true)
        textSize = 16f
    }
    val summary = TextView(this).apply {
        text = "Loading apps…"
        textSize = 15f
        setTextColor(ink)
        setTypeface(typeface, Typeface.BOLD)
        accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
    }
    val progress = ProgressBar(this, null, android.R.attr.progressBarStyleSmall).apply {
        indeterminateTintList = ColorStateList.valueOf(palette.primary)
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }
    val loadingRow = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(0, dp(12), 0, dp(4))
        addView(progress, LinearLayout.LayoutParams(dp(24), dp(24)).apply { marginEnd = dp(8) })
        addView(summary)
    }
    val matches = TextView(this).apply {
        textSize = 13f
        setTextColor(muted)
        visibility = View.GONE
    }
    val allowAll = secondary(Button(this).apply { text = "Allow all"; isEnabled = false })
    val blockAll = secondary(Button(this).apply { text = "Block all"; isEnabled = false })
    val actions = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        addView(allowAll, LinearLayout.LayoutParams(0, -2, 1f))
        addView(blockAll, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = activity.dp(8) })
    }
    val rows = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    val more = secondary(Button(this).apply { text = "Show more apps"; visibility = View.GONE })
    val access = TextView(this).apply {
        textSize = 14f
        setTextColor(muted)
    }
    val enableAccess = actionButton("Enable notification access", primary = true) {
        openNotificationAccessSettings()
    }
    refreshNotificationAccess = {
        val enabled = HandoverNotificationService.isEnabled(activity)
        access.text = if (enabled) "Notification access is on. Changes are saved automatically."
        else "Notification access is off."
        enableAccess.visibility = if (enabled) View.GONE else View.VISIBLE
    }
    val page = featurePage(
        "Notifications",
        "Choose which apps send notifications to your laptop. Notifications stay on your phone when you block an app here.",
        panel(access, enableAccess),
        actionButton("Phone Focus") { phoneFocusDialog() },
        panel(search, loadingRow, matches, actions, rows, more),
        TextView(this).apply {
            text = "Allow all and Block all apply to every app in this list. New apps are allowed by default.\n\nMissing an app? Let it post a notification, then reopen this page. For chats connected separately on your laptop, use Mute in Messages."
            textSize = 13f
            setTextColor(muted)
        },
    )
    var apps = emptyList<NotificationForwarding.App>()
    var hasLoadedApps = false
    var limit = 100
    // Reuse the switches for overlapping results. Rebinding must never write preferences.
    val cached = android.util.LruCache<String, Pair<LinearLayout, Switch>>(100)
    var binding = false
    var generation = 0
    var complete = false
    var displayed = emptyList<NotificationForwarding.App>()
    val switches = mutableListOf<Switch>()
    fun updateSummary() {
        val blocked = settings.blockedPackages()
        val allowed = apps.count { it.packageName !in blocked }
        summary.text = "$allowed of ${apps.size} apps allowed"
        allowAll.isEnabled = allowed < apps.size
        blockAll.isEnabled = allowed > 0
    }
    fun render() {
        val query = search.text.toString().trim()
        val filtered = apps.filter {
            it.label.contains(query, ignoreCase = true) || it.packageName.contains(query, ignoreCase = true)
        }
        updateSummary()
        matches.visibility = if (query.isEmpty()) View.GONE else View.VISIBLE
        matches.text = if (filtered.size == 1) "1 matching app" else "${filtered.size} matching apps"
        more.visibility = if (filtered.size > limit) View.VISIBLE else View.GONE
        val visible = filtered.take(limit)
        if (complete && visible == displayed) return
        // Keep the common prefix mounted, including all previous rows on Show more.
        var keep = 0
        while (keep < minOf(switches.size, visible.size) && displayed[keep] == visible[keep]) keep++
        val children = (keep * 2 - 1).coerceAtLeast(0) // one divider between rows
        if (rows.childCount > children) rows.removeViews(children, rows.childCount - children)
        switches.subList(keep, switches.size).clear()
        displayed = visible
        if (filtered.isEmpty()) {
            rows.addView(TextView(activity).apply {
                text = "No matching apps."
                setTextColor(muted)
                setPadding(0, activity.dp(20), 0, activity.dp(20))
            })
        }
        complete = false
        val current = ++generation
        val end = visible.size
        fun appendBatch(start: Int) {
            if (current != generation || pageHost.getChildAt(0) !== page) return
            val stop = minOf(start + 8, end)
            android.os.Trace.beginSection("Handover.notificationRows")
            try {
                for (index in start until stop) {
                    val app = visible[index]
                    if (index > 0) rows.addView(View(activity).apply {
                        setBackgroundColor(palette.divider)
                    }, LinearLayout.LayoutParams(-1, activity.dp(1)).apply { marginStart = activity.dp(56) })
                    cached.get(app.packageName)?.let { (row, toggle) ->
                        binding = true
                        try { toggle.isChecked = settings.isAllowed(app.packageName) } finally { binding = false }
                        switches.add(toggle)
                        rows.addView(row)
                    } ?: run {
                        val toggle = Switch(activity).apply {
                            tag = app.packageName
                            contentDescription = "Forward notifications from ${app.label}"
                            isChecked = settings.isAllowed(app.packageName)
                            minHeight = activity.dp(48)
                            minimumWidth = activity.dp(48)
                            setOnCheckedChangeListener { _, allowed ->
                                if (binding) return@setOnCheckedChangeListener
                                settings.setAllowed(app.packageName, allowed)
                                updateSummary()
                            }
                        }
                        val row = LinearLayout(activity).apply {
                            orientation = LinearLayout.HORIZONTAL
                            gravity = Gravity.CENTER_VERTICAL
                            minimumHeight = activity.dp(76)
                            setPadding(0, activity.dp(10), 0, activity.dp(10))
                            background = RippleDrawable(
                                ColorStateList.valueOf(palette.ripple), null, ColorDrawable(Color.WHITE),
                            )
                            addView(ImageView(activity).apply {
                                setImageDrawable(app.icon)
                                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                            }, LinearLayout.LayoutParams(activity.dp(40), activity.dp(40)).apply { marginEnd = activity.dp(16) })
                            addView(LinearLayout(activity).apply {
                                orientation = LinearLayout.VERTICAL
                                addView(TextView(activity).apply {
                                    text = app.label
                                    textSize = 16f
                                    setTextColor(ink)
                                    setTypeface(typeface, Typeface.BOLD)
                                })
                                addView(TextView(activity).apply {
                                    text = app.packageName
                                    textSize = 12f
                                    setTextColor(muted)
                                    setPadding(0, activity.dp(3), 0, 0)
                                    maxLines = 1
                                    ellipsize = android.text.TextUtils.TruncateAt.END
                                })
                            }, LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = activity.dp(12) })
                            addView(toggle, LinearLayout.LayoutParams(-2, -2))
                            // Keep the switch as the single accessibility control for the row.
                            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                            isFocusable = false
                            setOnClickListener { toggle.performClick() }
                        }
                        switches.add(toggle)
                        cached.put(app.packageName, row to toggle)
                        rows.addView(row, LinearLayout.LayoutParams(-1, -2))
                    }
                }
            } finally { android.os.Trace.endSection() }
            if (stop < end) rows.postOnAnimation { appendBatch(stop) } else complete = true
        }
        appendBatch(keep)
    }
    fun setAll(allowed: Boolean) {
        settings.setAllowed(apps.map { it.packageName }, allowed)
        binding = true
        try {
            switches.forEach { it.isChecked = allowed }
        } finally {
            binding = false
        }
        updateSummary()
    }
    allowAll.setOnClickListener { setAll(true) }
    blockAll.setOnClickListener { setAll(false) }
    more.setOnClickListener { limit += 100; render() }
    search.addTextChangedListener(object : TextWatcher {
        override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
        override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
            limit = 100
            if (hasLoadedApps) render()
        }
        override fun afterTextChanged(s: Editable?) = Unit
    })
    var loading = false
    fun open(initial: CompletableFuture<Result<List<NotificationForwarding.App>>>? = null) {
        refreshNotificationAccess?.invoke()
        pagePositions.remove(page)
        showPage(page)
        if (search.text.isNotEmpty()) search.text.clear()
        if (limit != 100 || (!complete && apps.isNotEmpty())) {
            limit = 100
            render()
        }
        if (loading) return
        loading = true
        progress.visibility = View.VISIBLE
        (initial ?: scan(apps)).thenAccept { result ->
            runOnUiThread {
                loading = false
                progress.visibility = View.GONE
                if (isFinishing || isDestroyed || pageHost.getChildAt(0) !== page) return@runOnUiThread
                result.onSuccess { fresh ->
                    hasLoadedApps = true
                    // Always recheck installed apps and senders on reopen, but keep an
                    // unchanged list attached instead of inflating all its views again.
                    if (apps.isNotEmpty() && apps == fresh) {
                        updateSummary()
                    } else {
                        cached.evictAll()
                        apps = fresh
                        render()
                    }
                }.onFailure { summary.text = "Could not load apps. Reopen Notifications to try again." }
            }
        }
    }
    reopenNotifications = { open() }
    open(initialScan)
}
