package org.handover.android

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.os.Bundle
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.TextClock
import android.widget.TextView
import android.widget.Toast

class DeskModeActivity : Activity() {
    private lateinit var statusText: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        applyHandoverTheme()
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        val p = palette
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(if (p.isDark) Color.rgb(10, 12, 16) else p.surface)
            setPadding(dp(28), dp(20), dp(28), dp(24))
            gravity = Gravity.CENTER_VERTICAL
        }

        val topRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        statusText = TextView(this).apply {
            textSize = 14f
            setTextColor(p.onSurfaceVariant)
        }
        topRow.addView(statusText, LinearLayout.LayoutParams(0, -2, 1f))
        val close = backButton("Close") { finish() }
        topRow.addView(close, LinearLayout.LayoutParams(-2, -2))
        root.addView(topRow, LinearLayout.LayoutParams(-1, -2))

        val body = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        val clockColumn = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, 0, dp(24), 0)
        }
        val clock = TextClock(this).apply {
            format12Hour = "h:mm"
            format24Hour = "HH:mm"
            textSize = 72f
            setTextColor(p.onSurface)
            setTypeface(Typeface.create("sans-serif-light", Typeface.NORMAL))
        }
        val date = TextClock(this).apply {
            format12Hour = "EEEE, MMM d"
            format24Hour = "EEEE, MMM d"
            textSize = 16f
            setTextColor(p.onSurfaceVariant)
        }
        clockColumn.addView(clock)
        clockColumn.addView(date)
        body.addView(clockColumn, LinearLayout.LayoutParams(0, -2, 1f))

        val controls = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        controls.addView(
            buttonRow(
                deskAction("Send clipboard", primary = true) {
                    HandoverForegroundService.sendClipboard()
                    Toast.makeText(this, "Clipboard sent", Toast.LENGTH_SHORT).show()
                },
                deskAction("Remote desktop") {
                    startActivity(Intent(this, RemoteDesktopViewerActivity::class.java))
                },
            ),
            LinearLayout.LayoutParams(-1, -2),
        )
        controls.addView(
            buttonRow(
                deskAction("Laptop audio") {
                    startActivity(
                        Intent(this, MainActivity::class.java)
                            .putExtra(MainActivity.EXTRA_OPEN_FEATURE, "Laptop audio"),
                    )
                },
                deskAction("Presentation") {
                    startActivity(
                        Intent(this, RemoteDesktopViewerActivity::class.java)
                            .putExtra("presentation", true),
                    )
                },
            ),
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(10) },
        )
        body.addView(controls, LinearLayout.LayoutParams(0, -2, 1.15f))

        root.addView(body, LinearLayout.LayoutParams(-1, 0, 1f))
        setContentView(root)
        refreshDeskStatus()
    }

    override fun onResume() {
        super.onResume()
        refreshDeskStatus()
    }

    private fun refreshDeskStatus() {
        val state = HandoverForegroundService.connectionState().replaceFirstChar { it.uppercase() }
        statusText.text = "Handover Desk · $state"
    }

    private fun deskAction(label: String, primary: Boolean = false, onClick: () -> Unit): View {
        val btn = android.widget.Button(this).apply {
            text = label
            minHeight = dp(64)
            minimumHeight = dp(64)
            setOnClickListener {
                it.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                onClick()
            }
        }
        return if (primary) primary(btn) else secondary(btn)
    }
}
