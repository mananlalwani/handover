package org.handover.android

import android.content.Context
import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.Switch
import android.widget.TextView

internal fun Context.dp(value: Int) = (value * resources.displayMetrics.density).toInt()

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

private fun Context.actionButton(button: Button, fillColor: Int, textColor: Int) = button.apply {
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
    val fill = GradientDrawable().apply { cornerRadius = dp(14).toFloat() }
    val mask = GradientDrawable().apply {
        cornerRadius = dp(14).toFloat()
        setColor(Color.WHITE)
    }
    background = RippleDrawable(ColorStateList.valueOf(palette.ripple), fill, mask)
    setHandoverStyle(fillColor, textColor)
}

internal fun Button.setHandoverStyle(fillColor: Int, textColor: Int) {
    val fill = (background as? RippleDrawable)?.getDrawable(0) as? GradientDrawable
    fill?.setColor(fillColor)
    setTextColor(ColorStateList(
        arrayOf(intArrayOf(-android.R.attr.state_enabled), intArrayOf()),
        intArrayOf(context.palette.disabledText, textColor),
    ))
}

internal fun android.app.Activity.primary(button: Button) =
    palette.let { actionButton(button, it.primary, it.onPrimary) }

internal fun android.app.Activity.secondary(button: Button) =
    palette.let { actionButton(button, it.secondaryContainer, it.onSecondaryContainer) }

internal fun Context.buttonRow(vararg buttons: View): LinearLayout = LinearLayout(this).apply {
    orientation = LinearLayout.HORIZONTAL
    buttons.forEachIndexed { index, button ->
        addView(button, LinearLayout.LayoutParams(0, -2, 1f).apply {
            if (index > 0) marginStart = dp(8)
        })
    }
}

internal fun Context.styledEditText(hintText: String = ""): EditText = EditText(this).apply {
    val p = palette
    hint = hintText
    setTextColor(p.onSurface)
    setHintTextColor(p.onSurfaceVariant)
    backgroundTintList = null
    background = GradientDrawable().apply {
        setColor(p.surface)
        setStroke(dp(1), p.outline)
        cornerRadius = dp(14).toFloat()
    }
    minHeight = dp(48)
    setPadding(dp(12), dp(10), dp(12), dp(10))
}

internal fun Context.backButton(label: String = "‹ Back", onBack: () -> Unit): Button =
    actionButton(Button(this), Color.TRANSPARENT, palette.onSecondaryContainer).apply {
        text = label
        gravity = Gravity.START or Gravity.CENTER_VERTICAL
        setOnClickListener { onBack() }
    }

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
        button.setHandoverStyle(
            if (enabled) p.successContainer else p.secondaryContainer,
            if (enabled) p.onSuccessContainer else p.onSecondaryContainer,
        )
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
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(activity.dp(16), activity.dp(14), activity.dp(16), activity.dp(14))
        minimumHeight = activity.dp(64)
        tag = "$title $description"
        isClickable = true
        isFocusable = true
        foreground = RippleDrawable(ColorStateList.valueOf(p.ripple), null, null)
        addView(LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            addView(TextView(activity).apply {
                text = title
                textSize = 16f
                setTextColor(p.onSurface)
                setTypeface(typeface, Typeface.BOLD)
            })
            addView(TextView(activity).apply {
                text = description
                textSize = 13f
                setTextColor(p.onSurfaceVariant)
            }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = activity.dp(3) })
        }, LinearLayout.LayoutParams(0, -2, 1f))
        addView(ImageView(activity).apply {
            setImageResource(R.drawable.ic_chevron_right)
            imageTintList = ColorStateList.valueOf(p.onSurfaceVariant)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(-2, -2).apply { marginStart = activity.dp(8) })
        setOnClickListener {
            it.performHapticFeedback(android.view.HapticFeedbackConstants.KEYBOARD_TAP)
            action()
        }
    }
}

internal fun MainActivity.quickTile(
    title: String,
    subtitle: String,
    primary: Boolean = false,
    action: () -> Unit,
): LinearLayout {
    val activity = this
    val p = palette
    val bgColor = if (primary) p.primary else p.surfaceCard
    val titleColor = if (primary) p.onPrimary else p.onSurface
    val subColor = if (primary) Color.argb(205, Color.red(p.onPrimary), Color.green(p.onPrimary), Color.blue(p.onPrimary)) else p.onSurfaceVariant
    val fill = GradientDrawable().apply {
        setColor(bgColor)
        cornerRadius = activity.dp(18).toFloat()
        if (!primary) setStroke(activity.dp(1), p.outline)
    }
    val mask = GradientDrawable().apply {
        cornerRadius = activity.dp(18).toFloat()
        setColor(Color.WHITE)
    }
    return LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(activity.dp(16), activity.dp(14), activity.dp(16), activity.dp(14))
        minimumHeight = activity.dp(82)
        background = RippleDrawable(ColorStateList.valueOf(p.ripple), fill, mask)
        isClickable = true
        isFocusable = true
        contentDescription = "$title. $subtitle"
        addView(TextView(activity).apply {
            text = title
            textSize = 15f
            setTextColor(titleColor)
            setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
            maxLines = 1
        })
        addView(TextView(activity).apply {
            text = subtitle
            textSize = 12.5f
            setTextColor(subColor)
            maxLines = 1
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = activity.dp(3) })
        setOnClickListener {
            it.performHapticFeedback(android.view.HapticFeedbackConstants.KEYBOARD_TAP)
            action()
        }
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
