package org.handover.android

import android.app.Activity
import android.graphics.Color
import android.graphics.Typeface
import android.os.Build
import android.view.View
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
        val back = activity.backButton("‹  Handover", onBack).apply {
            contentDescription = "Back to Handover"
            setPadding(0, activity.dp(8), activity.dp(12), activity.dp(8))
        }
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
    window.statusBarColor = Color.TRANSPARENT
    @Suppress("DEPRECATION")
    window.navigationBarColor = Color.TRANSPARENT
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        window.isNavigationBarContrastEnforced = false
    }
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
    androidx.core.view.ViewCompat.setOnApplyWindowInsetsListener(scroll) { view, insets ->
        val bars = insets.getInsets(androidx.core.view.WindowInsetsCompat.Type.systemBars() or
            androidx.core.view.WindowInsetsCompat.Type.displayCutout())
        val keyboard = insets.getInsets(androidx.core.view.WindowInsetsCompat.Type.ime())
        view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, keyboard.bottom))
        if (keyboard.bottom > 0) {
            (view as? android.widget.ScrollView)?.let { sv ->
                sv.post {
                    sv.findFocus()?.let { focused ->
                        val rect = android.graphics.Rect(0, 0, focused.width, focused.height)
                        focused.requestRectangleOnScreen(rect, true)
                    }
                }
            }
        }
        insets
    }
    setContentView(content)
    return scroll
}
