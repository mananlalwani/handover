package org.handover.android

import android.app.Activity
import android.graphics.Typeface
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

internal fun MainActivity.featurePage(
    title: String,
    description: String,
    vararg sections: View,
): LinearLayout {
    return pageContent(title, description, *sections) { homePage?.let(::showPage) }
        .also { registerPage("feature:$title", it) }
}

internal fun Activity.showTool(title: String, description: String, vararg sections: View) {
    val page = pageContent(title, description, *sections) { finish() }
    page.setPadding(dp(20), dp(20), dp(20), dp(32))
    installPage(page)
}

private fun Activity.pageContent(
    title: String,
    description: String,
    vararg sections: View,
    onBack: () -> Unit,
): LinearLayout {
    val activity = this
    return LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        val back = activity.secondary(Button(activity).apply {
            text = "‹  Handover"
            contentDescription = "Back to Handover"
            setOnClickListener { onBack() }
        })
        back.background = null
        back.gravity = android.view.Gravity.START or android.view.Gravity.CENTER_VERTICAL
        back.setPadding(0, activity.dp(8), activity.dp(12), activity.dp(8))
        addView(back, LinearLayout.LayoutParams(-2, -2))
        addView(TextView(activity).apply {
            text = title
            textSize = 28f
            setTextColor(activity.palette.onSurface)
            setTypeface(typeface, Typeface.BOLD)
            androidx.core.view.ViewCompat.setAccessibilityHeading(this, true)
            setPadding(0, activity.dp(10), 0, activity.dp(4))
        })
        addView(TextView(activity).apply {
            text = description
            textSize = 15f
            setTextColor(activity.palette.onSurfaceVariant)
            setPadding(0, 0, 0, activity.dp(10))
        })
        sections.forEach { section ->
            addView(section, LinearLayout.LayoutParams(-1, -2).apply { topMargin = activity.dp(12) })
        }
    }
}

internal fun Activity.installPage(page: View): android.widget.ScrollView {
    val p = palette
    @Suppress("DEPRECATION")
    window.statusBarColor = p.surface
    @Suppress("DEPRECATION")
    window.navigationBarColor = p.surface
    androidx.core.view.WindowCompat.setDecorFitsSystemWindows(window, false)
    androidx.core.view.WindowCompat.getInsetsController(window, window.decorView).apply {
        isAppearanceLightStatusBars = !p.isDark
        isAppearanceLightNavigationBars = !p.isDark
    }
    val scroll = android.widget.ScrollView(this).apply {
        clipToPadding = false
        setBackgroundColor(p.surface)
        addView(page)
    }
    val content = android.widget.FrameLayout(this).apply {
        setBackgroundColor(p.surface)
        addView(scroll, android.widget.FrameLayout.LayoutParams(-1, -1))
    }
    androidx.core.view.ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
        val bars = insets.getInsets(androidx.core.view.WindowInsetsCompat.Type.systemBars() or
            androidx.core.view.WindowInsetsCompat.Type.displayCutout())
        val keyboard = insets.getInsets(androidx.core.view.WindowInsetsCompat.Type.ime())
        view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, keyboard.bottom))
        insets
    }
    setContentView(content)
    return scroll
}
