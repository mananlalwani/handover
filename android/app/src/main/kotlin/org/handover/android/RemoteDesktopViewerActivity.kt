package org.handover.android

import android.app.Activity
import android.os.Bundle
import android.view.MotionEvent
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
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
        super.onCreate(savedInstanceState)
        presentation = intent.getBooleanExtra("presentation", false)
        preview = !presentation
        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(20), dp(16), dp(24))
        }
        content.addView(TextView(this).apply { text = "Remote desktop"; textSize = 24f })
        status = TextView(this).apply { textSize = 16f; setPadding(0, dp(12), 0, dp(12)) }
        content.addView(status)
        content.addView(Button(this).apply { text = "Stop sharing"; setOnClickListener { finish() } })
        modeButton = Button(this).apply {
            setOnClickListener { changeMode(!presentation, if (presentation) true else false) }
        }
        content.addView(modeButton)
        previewButton = Button(this).apply { setOnClickListener { changeMode(presentation, !preview) } }
        content.addView(previewButton)
        egl = EglBase.create()
        renderer = SurfaceViewRenderer(this).apply {
            init(egl!!.eglBaseContext, null)
            setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FIT)
            setEnableHardwareScaler(true)
        }
        content.addView(renderer, LinearLayout.LayoutParams(-1, dp(250)))
        slides = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(row(control("Previous") { presentation("previous") }, control("Next") { presentation("next") }))
            addView(row(control("Start slides") { presentation("start") }, control("Exit slides") { presentation("stop") }))
            addView(row(control("Fullscreen") { presentation("fullscreen") }, control("Blank slide") { presentation("blank") }))
        }
        content.addView(slides)
        content.addView(TextView(this).apply { text = "Touchpad · Drag to move, tap to click, two fingers to scroll"; textSize = 16f })
        var x = 0f
        var y = 0f
        var moved = false
        val pad = View(this).apply {
            setBackgroundColor(android.graphics.Color.rgb(220, 224, 230))
            contentDescription = "Remote touchpad"
            setOnTouchListener { view, event ->
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                        view.parent.requestDisallowInterceptTouchEvent(true)
                        x = event.x; y = event.y
                        moved = event.pointerCount > 1
                    }
                    MotionEvent.ACTION_MOVE -> {
                        val dx = ((event.x - x) / resources.displayMetrics.density).toInt().coerceIn(-2000, 2000)
                        val dy = ((event.y - y) / resources.displayMetrics.density).toInt().coerceIn(-2000, 2000)
                        if (dx != 0 || dy != 0) {
                            moved = true
                            input(if (event.pointerCount > 1) "scroll" else "move", dx, if (event.pointerCount > 1) (dy / 6).coerceIn(-20, 20) else dy)
                            x = event.x; y = event.y
                        }
                    }
                    MotionEvent.ACTION_UP -> {
                        view.parent.requestDisallowInterceptTouchEvent(false)
                        if (!moved) { input("click", button = 1); view.performClick() }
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
        content.addView(pad, LinearLayout.LayoutParams(-1, dp(180)))
        content.addView(row(control("Left click") { input("click", button = 1) }, control("Right click") { input("click", button = 3) }))
        val text = EditText(this).apply { hint = "Type on computer"; maxLines = 4 }
        controls.add(text)
        content.addView(text)
        content.addView(control("Send text") {
            if (input("type", text = text.text.toString())) text.text.clear()
        })
        setContentView(ScrollView(this).apply { addView(content) })
        updateMode()
        enableControl(false)
        transport = HandoverForegroundService.desktopTransport()
        val sink = VideoSink { frame -> synchronized(rendering) { if (!released) renderer?.onFrame(frame) } }
        session = transport?.beginViewer(if (presentation) "presentation" else "desktop", sink) { message, allowed ->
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
        controls.forEach { it.isEnabled = allowed; it.alpha = if (allowed) 1f else .45f }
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
        slides.visibility = if (presentation) View.VISIBLE else View.GONE
    }

    private fun input(action: String, dx: Int = 0, dy: Int = 0, button: Int = 0, text: String? = null): Boolean {
        if (!canControl || (text?.toByteArray(Charsets.UTF_8)?.size ?: 0) > 512) return false
        val id = session ?: return false
        return transport?.viewerInput(id, JSONObject().put("type", "remote_input_control")
            .put("action", action).put("delta_x", dx).put("delta_y", dy).put("button", button)
            .apply { if (text != null) put("text", text) }) == true
    }

    private fun presentation(action: String) {
        if (!canControl) return
        session?.let { transport?.viewerInput(it, JSONObject().put("type", "presentation_control").put("action", action)
            .put("delta_x", 0).put("delta_y", 0)) }
    }

    private fun control(label: String, action: () -> Unit): Button = Button(this).apply {
        text = label
        setOnClickListener { action() }
        controls.add(this)
    }
    private fun row(vararg children: View) = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        children.forEach { addView(it, LinearLayout.LayoutParams(0, -2, 1f)) }
    }
    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()

    override fun onDestroy() {
        session?.let { transport?.endViewer(it) }
        synchronized(rendering) { released = true; renderer?.release(); renderer = null }
        egl?.release()
        egl = null
        super.onDestroy()
    }
}
