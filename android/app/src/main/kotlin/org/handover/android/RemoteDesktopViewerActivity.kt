package org.handover.android

import android.app.Activity
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.view.MotionEvent
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONObject
import org.webrtc.EglBase
import org.webrtc.RendererCommon
import org.webrtc.SurfaceViewRenderer
import org.webrtc.VideoSink

/** A visible owner for one session. Closing this screen ends sharing and control. */
class RemoteDesktopViewerActivity : Activity() {
    private var transport: RemoteDesktopTransport? = null
    private var session: String? = null
    private var renderer: SurfaceViewRenderer? = null
    private var egl: EglBase? = null
    private val rendering = Any()
    private var released = false
    private var presentation = false
    private var preview = true
    private var canControl = false
    private val controls = mutableListOf<View>()
    private lateinit var status: TextView
    private lateinit var modeButton: Button
    private lateinit var previewButton: Button
    private lateinit var slides: LinearLayout

    override fun onCreate(savedInstanceState: Bundle?) {
        applyHandoverTheme()
        super.onCreate(savedInstanceState)
        val p = palette
        presentation = intent.getBooleanExtra("presentation", false)
        preview = !presentation
        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(20), dp(16), dp(24))
            setBackgroundColor(p.surface)
        }
        fun section(child: View) {
            content.addView(child, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
        }
        content.addView(
            backButton("‹ Handover") { finish() }.apply {
                contentDescription = "Back to Handover"
            },
            LinearLayout.LayoutParams(-2, -2),
        )
        content.addView(
            TextView(this).apply {
                text = if (presentation) "Presentation remote" else "Remote desktop"
                textSize = 28f
                setTextColor(p.onSurface)
                setTypeface(typeface, Typeface.BOLD)
                setPadding(0, dp(10), 0, dp(16))
                ViewCompat.setAccessibilityHeading(this, true)
            },
        )
        status = description("").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        modeButton = secondary(
            Button(this).apply {
                setOnClickListener { changeMode(!presentation, presentation) }
            },
        )
        previewButton = secondary(
            Button(this).apply {
                setOnClickListener { changeMode(presentation, !preview) }
            },
        )
        section(
            panel(
                sectionTitle("Session"),
                status,
                modeButton,
                previewButton,
                secondary(
                    Button(this).apply {
                        text = "Stop sharing"
                        setOnClickListener { finish() }
                    },
                ),
            ),
        )
        egl = EglBase.create()
        renderer = SurfaceViewRenderer(this).apply {
            init(egl!!.eglBaseContext, null)
            setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FIT)
            setEnableHardwareScaler(true)
            setBackgroundColor(p.surfaceCard)
            contentDescription = "Remote desktop preview"
        }
        content.addView(
            renderer,
            LinearLayout.LayoutParams(-1, dp(250)).apply { topMargin = dp(16) },
        )
        slides = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(row(control("Previous") { presentation("previous") }, control("Next") { presentation("next") }))
            addView(
                row(control("Start slides") { presentation("start") }, control("Exit slides") { presentation("stop") }),
                LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) },
            )
            addView(
                row(control("Fullscreen") { presentation("fullscreen") }, control("Blank slide") { presentation("blank") }),
                LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) },
            )
        }
        val slideCard = panel(sectionTitle("Slides"), slides)
        slideCard.tag = "slide-controls"
        section(slideCard)
        var x = 0f
        var y = 0f
        var moved = false
        val pad = View(this).apply {
            background = GradientDrawable().apply {
                setColor(p.surface)
                cornerRadius = dp(12).toFloat()
                setStroke(dp(1), p.outline)
            }
            minimumHeight = dp(180)
            contentDescription = "Remote touchpad"
            setOnTouchListener { view, event ->
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                        view.parent.requestDisallowInterceptTouchEvent(true)
                        x = event.x
                        y = event.y
                        moved = event.pointerCount > 1
                    }
                    MotionEvent.ACTION_MOVE -> {
                        val dx = ((event.x - x) / resources.displayMetrics.density)
                            .toInt()
                            .coerceIn(-2000, 2000)
                        val dy = ((event.y - y) / resources.displayMetrics.density)
                            .toInt()
                            .coerceIn(-2000, 2000)
                        if (dx != 0 || dy != 0) {
                            moved = true
                            val action = if (event.pointerCount > 1) "scroll" else "move"
                            val scaledDy = if (event.pointerCount > 1) (dy / 6).coerceIn(-20, 20) else dy
                            input(action, dx, scaledDy)
                            x = event.x
                            y = event.y
                        }
                    }
                    MotionEvent.ACTION_UP -> {
                        view.parent.requestDisallowInterceptTouchEvent(false)
                        if (!moved) {
                            input("click", button = 1)
                            view.performClick()
                        }
                    }
                    MotionEvent.ACTION_CANCEL -> {
                        view.parent.requestDisallowInterceptTouchEvent(false)
                        moved = true
                    }
                }
                true
            }
        }
        controls.add(pad)
        section(
            panel(
                sectionTitle("Touchpad"),
                description("Drag to move, tap to click. Use two fingers to scroll."),
                pad,
                row(
                    control("Left click") { input("click", button = 1) },
                    control("Right click") { input("click", button = 3) },
                ),
            ),
        )
        val text = styledEditText("Type on computer").apply {
            maxLines = 4
        }
        controls.add(text)
        section(
            panel(
                sectionTitle("Keyboard"),
                text,
                control("Send text") {
                    if (input("type", text = text.text.toString())) text.text.clear()
                },
            ),
        )
        val scroll = ScrollView(this).apply {
            setBackgroundColor(p.surface)
            addView(content)
        }
        WindowCompat.setDecorFitsSystemWindows(window, false)
        ViewCompat.setOnApplyWindowInsetsListener(scroll) { view, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
            )
            val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime())
            view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, keyboard.bottom))
            insets
        }
        setContentView(scroll)
        WindowInsetsControllerCompat(window, scroll).apply {
            isAppearanceLightStatusBars = !p.isDark
            isAppearanceLightNavigationBars = !p.isDark
        }
        updateMode()
        enableControl(false)
        transport = HandoverForegroundService.desktopTransport()
        val sink = VideoSink { frame ->
            synchronized(rendering) {
                if (!released) renderer?.onFrame(frame)
            }
        }
        session = transport?.beginViewer(
            if (presentation) "presentation" else "desktop",
            sink,
            egl!!.eglBaseContext,
        ) { message, allowed ->
            status.text = message
            enableControl(allowed)
        }
        if (session == null) {
            status.text = "Connect to a computer with desktop sharing support, then try again."
            modeButton.isEnabled = false
            previewButton.isEnabled = false
        }
    }

    private fun enableControl(allowed: Boolean) {
        canControl = allowed
        controls.forEach {
            it.isEnabled = allowed
            it.alpha = if (allowed) 1f else 0.45f
        }
    }

    private fun changeMode(presenting: Boolean, showPreview: Boolean) {
        val id = session ?: return
        if (transport?.setViewerMode(id, presenting, showPreview) != true) return
        presentation = presenting
        preview = showPreview
        updateMode()
    }

    private fun updateMode() {
        modeButton.text = if (presentation) "Switch to desktop" else "Switch to presentation"
        previewButton.text = if (preview) "Hide screen preview" else "Show screen preview"
        renderer?.visibility = if (preview) View.VISIBLE else View.GONE
        (slides.parent as View).visibility = if (presentation) View.VISIBLE else View.GONE
    }

    private fun input(
        action: String,
        dx: Int = 0,
        dy: Int = 0,
        button: Int = 0,
        text: String? = null,
    ): Boolean {
        if (!canControl || (text?.toByteArray(Charsets.UTF_8)?.size ?: 0) > 512) return false
        val id = session ?: return false
        return transport?.viewerInput(
            id,
            JSONObject()
                .put("type", "remote_input_control")
                .put("action", action)
                .put("delta_x", dx)
                .put("delta_y", dy)
                .put("button", button)
                .apply { if (text != null) put("text", text) },
        ) == true
    }

    private fun presentation(action: String) {
        if (!canControl) return
        session?.let {
            transport?.viewerInput(
                it,
                JSONObject()
                    .put("type", "presentation_control")
                    .put("action", action)
                    .put("delta_x", 0)
                    .put("delta_y", 0),
            )
        }
    }

    private fun control(label: String, action: () -> Unit): Button = secondary(
        Button(this).apply {
            text = label
            setOnClickListener { action() }
            controls.add(this)
        },
    )

    private fun row(vararg children: View) = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        children.forEachIndexed { index, child ->
            addView(
                child,
                LinearLayout.LayoutParams(0, -2, 1f).apply {
                    if (index > 0) marginStart = dp(8)
                },
            )
        }
    }

    override fun onDestroy() {
        val eglToRelease = egl
        egl = null
        synchronized(rendering) {
            released = true
            renderer?.release()
            renderer = null
        }
        val activeSession = session
        session = null
        val activeTransport = transport
        if (activeSession != null && activeTransport != null) {
            activeTransport.endViewer(activeSession) {
                eglToRelease?.release()
            }
        } else {
            eglToRelease?.release()
        }
        super.onDestroy()
    }
}
