package org.handover.android

import android.graphics.Color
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
    val activity = this
    return LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        val back = activity.secondary(Button(activity).apply {
            text = "‹  Handover"
            contentDescription = "Back to Handover"
            setOnClickListener { activity.homePage?.let(activity::showPage) }
        })
        back.background = null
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
    }.also { activity.registerPage("feature:$title", it) }
}
