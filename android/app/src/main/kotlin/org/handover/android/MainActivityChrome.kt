package org.handover.android

import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.Switch
import android.widget.TextView

internal fun android.app.Activity.dp(value: Int) = (value * resources.displayMetrics.density).toInt()

internal fun android.app.Activity.description(value: String) = TextView(this).apply {
    text = value
    textSize = 15f
    setTextColor(palette.onSurfaceVariant)
    setLineSpacing(dp(3).toFloat(), 1f)
}

internal fun android.app.Activity.cardBackground() = GradientDrawable().apply {
    val p = palette
    setColor(p.surfaceCard)
    cornerRadius = dp(18).toFloat()
    setStroke(dp(1), p.outline)
}

internal fun android.app.Activity.panel(vararg children: View) = LinearLayout(this).apply {
    val p = palette
    orientation = LinearLayout.VERTICAL
    setPadding(dp(16), dp(16), dp(16), dp(16))
    background = cardBackground()
    children.forEachIndexed { index, child ->
        if (child is Switch) {
            child.minHeight = dp(48)
            child.setTextColor(p.onSurface)
            child.textSize = 15f
        }
        addView(child, LinearLayout.LayoutParams(-1, -2).apply {
            if (index > 0) topMargin = dp(8)
        })
    }
}

internal fun android.app.Activity.sectionTitle(text: String) = TextView(this).apply {
    this.text = text
    textSize = 17f
    setTextColor(palette.onSurface)
    setTypeface(typeface, Typeface.BOLD)
    androidx.core.view.ViewCompat.setAccessibilityHeading(this, true)
}

private fun android.app.Activity.actionButton(button: Button, prominent: Boolean) = button.apply {
    val p = palette
    isAllCaps = false
    textSize = 15f
    setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL))
    gravity = Gravity.CENTER
    minHeight = dp(48)
    minimumHeight = dp(48)
    minWidth = 0
    minimumWidth = 0
    setPadding(dp(12), dp(10), dp(12), dp(10))
    stateListAnimator = null
    elevation = 0f
    backgroundTintList = null
    background = RippleDrawable(ColorStateList.valueOf(p.ripple), GradientDrawable().apply {
        setColor(if (prominent) p.primary else p.secondaryContainer)
        cornerRadius = dp(14).toFloat()
    }, null)
    setTextColor(ColorStateList(
        arrayOf(intArrayOf(-android.R.attr.state_enabled), intArrayOf()),
        intArrayOf(p.disabledText, if (prominent) p.onPrimary else p.onSecondaryContainer),
    ))
}

internal fun android.app.Activity.primary(button: Button) = actionButton(button, true)

internal fun android.app.Activity.secondary(button: Button) = actionButton(button, false)

internal fun MainActivity.refreshPermissionButtons() {
    val p = palette
    permissionButtons.forEach { (button, granted) ->
        val enabled = granted()
        val label = (button.tag as? String) ?: button.text.toString().also { button.tag = it }
        val (name, allowed, denied) = when (label) {
            "Enable notification access" -> Triple("Notification access", "Allowed", "Off")
            "Enable app notifications" -> Triple("App notifications", "Allowed", "Off")
            "Enable call controls" -> Triple("Call controls", "Allowed", "Off")
            "Enable remote lock" -> Triple("Remote lock", "Allowed", "Off")
            "Enable local network" -> Triple("Local network", "Available", "Off")
            "Review battery optimization" -> Triple("Battery usage", "Unrestricted", "Optimized")
            else -> Triple(label, "Allowed", "Off")
        }
        button.text = "$name: ${if (enabled) allowed else denied}"
        button.backgroundTintList = ColorStateList.valueOf(
            if (enabled) p.successContainer else p.secondaryContainer,
        )
        button.setTextColor(if (enabled) p.onSuccessContainer else p.onSecondaryContainer)
    }
}

internal fun MainActivity.startHandoverConnection() {
    if (android.os.Build.VERSION.SDK_INT >= 37 && checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") != android.content.pm.PackageManager.PERMISSION_GRANTED) {
        requestPermissions(arrayOf("android.permission.ACCESS_LOCAL_NETWORK"), MainActivity.LOCAL_NETWORK_REQUEST)
        return
    }
    val service = Intent(this, HandoverForegroundService::class.java)
    startForegroundService(service)
    AppUpdater.clearReconnectNeeded(this)
    refreshStatus()
}

internal fun MainActivity.menuButton(title: String, description: String, action: () -> Unit): LinearLayout {
    val activity = this
    val p = palette
    return LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(activity.dp(16), activity.dp(14), activity.dp(16), activity.dp(14))
        minimumHeight = activity.dp(64)
        tag = "$title $description"
        isClickable = true
        isFocusable = true
        foreground = RippleDrawable(ColorStateList.valueOf(p.ripple), null, null)
        addView(TextView(activity).apply {
            text = title
            textSize = 16f
            setTextColor(p.onSurface)
            setTypeface(typeface, Typeface.BOLD)
            val chevron = activity.getDrawable(R.drawable.ic_chevron_right)?.mutate()?.apply {
                setTint(p.onSurfaceVariant)
            }
            setCompoundDrawablesRelativeWithIntrinsicBounds(null, null, chevron, null)
        })
        addView(TextView(activity).apply {
            text = description
            textSize = 13f
            setTextColor(p.onSurfaceVariant)
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = activity.dp(3) })
        setOnClickListener { action() }
    }
}

internal fun MainActivity.navigationGroup(title: String, vararg rows: View) = LinearLayout(this).apply {
    val p = palette
    orientation = LinearLayout.VERTICAL
    addView(sectionTitle(title).apply {
        textSize = 14f
        setTextColor(p.onSurfaceVariant)
        setPadding(dp(4), dp(20), 0, dp(8))
    })
    addView(LinearLayout(this@navigationGroup).apply {
        orientation = LinearLayout.VERTICAL
        background = cardBackground()
        clipToOutline = true
        rows.forEachIndexed { index, row ->
            if (index > 0) addView(View(this@navigationGroup).apply {
                setBackgroundColor(p.divider)
            }, LinearLayout.LayoutParams(-1, dp(1)).apply { marginStart = dp(16) })
            addView(row, LinearLayout.LayoutParams(-1, -2))
        }
    }, LinearLayout.LayoutParams(-1, -2))
}

internal fun LinearLayout.filterTools(query: String) {
    val rows = getChildAt(1) as LinearLayout
    var visible = false
    for (index in 0 until rows.childCount step 2) {
        val row = rows.getChildAt(index)
        val matches = row.tag.toString().contains(query, ignoreCase = true)
        row.visibility = if (matches) View.VISIBLE else View.GONE
        if (index > 0) rows.getChildAt(index - 1).visibility =
            if (visible && matches) View.VISIBLE else View.GONE
        visible = visible || matches
    }
    visibility = if (visible) View.VISIBLE else View.GONE
}

internal fun MainActivity.showPage(page: View) {
    val previous = if (pageHost.childCount > 0) pageHost.getChildAt(0) else null
    if (previous === page) return
    pageScroll?.let { scroll -> previous?.let { pagePositions[it] = scroll.scrollY } }
    currentFocus?.let { focused ->
        if (focused.onCheckIsTextEditor()) {
            (getSystemService(android.content.Context.INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager)
                .hideSoftInputFromWindow(focused.windowToken, 0)
        }
        focused.clearFocus()
    }
    pageHost.removeAllViews()
    (page.parent as? android.view.ViewGroup)?.removeView(page)
    pageHost.addView(page, LinearLayout.LayoutParams(-1, -2))
    pageHost.requestFocus()
    pageScroll?.let { scroll ->
        scroll.addOnLayoutChangeListener(object : View.OnLayoutChangeListener {
            override fun onLayoutChange(view: View, left: Int, top: Int, right: Int, bottom: Int,
                oldLeft: Int, oldTop: Int, oldRight: Int, oldBottom: Int) {
                view.removeOnLayoutChangeListener(this)
                if (pageHost.getChildAt(0) === page) scroll.scrollTo(0, pagePositions[page] ?: 0)
            }
        })
    }
}
