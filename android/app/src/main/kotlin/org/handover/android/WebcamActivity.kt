@file:Suppress("DEPRECATION")
package org.handover.android

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.hardware.Camera
import android.os.Bundle
import android.os.SystemClock
import android.util.Base64
import android.view.SurfaceView
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

class WebcamActivity : Activity() {
    private lateinit var preview: SurfaceView
    private lateinit var status: TextView
    private lateinit var toggle: Button
    private var camera: Camera? = null
    private var stopSending: (() -> Unit)? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        preview = SurfaceView(this)
        status = TextView(this).apply { text = "Share the rear camera while this screen is open." }
        toggle = Button(this).apply {
            text = "Start webcam"
            setOnClickListener { if (camera == null) start() else stop("Webcam stopped") }
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(preview, LinearLayout.LayoutParams(-1, 0, 1f))
            addView(status)
            addView(toggle)
        })
    }

    override fun onPause() {
        stop("Webcam stopped")
        super.onPause()
    }

    private fun stop(reason: String) {
        stopSending?.invoke()
        stopSending = null
        camera?.release()
        camera = null
        preview.keepScreenOn = false
        toggle.text = "Start webcam"
        status.text = reason
    }

    private fun start() {
        val transport = HandoverForegroundService.webcamTransport()
        val session = transport?.pairedOutput()
        if (transport == null || session == null) {
            status.text = "Connect to a desktop with webcam support enabled."
            return
        }
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            status.text = "Allow camera access and tap Start again."
            requestPermissions(arrayOf(Manifest.permission.CAMERA), 1)
            return
        }
        val live = AtomicBoolean(true)
        val pending = AtomicBoolean()
        var next = 0L
        fun packet(part: Int) = JSONObject().put("type", "webcam").put("protocol", 1).put("part", part)
        try {
            val device = Camera.open()
            camera = device
            device.parameters = device.parameters.apply {
                setPreviewSize(320, 240)
                previewFormat = ImageFormat.NV21
            }
            device.setPreviewDisplay(preview.holder)
            device.setErrorCallback { _, source -> if (camera === source) stop("Camera unavailable") }
            stopSending = {
                live.set(false)
                transport.sendTo(session, packet(0))
            }
            device.setPreviewCallback { bytes, source ->
                if (camera !== source) return@setPreviewCallback
                if (!transport.ownsOutput(session) || bytes?.size != 115200) {
                    stop("Connection lost or incompatible camera format")
                    return@setPreviewCallback
                }
                val now = SystemClock.elapsedRealtime()
                if (now < next || !pending.compareAndSet(false, true)) return@setPreviewCallback
                next = now + 100
                val frame = bytes.copyOf()
                val accepted = transport.enqueue {
                    try {
                        transport.withPairedOutput(session) { output ->
                            for (part in 0..2) {
                                if (!live.get()) break
                                val data = Base64.encodeToString(frame, part * 38400, 38400, Base64.NO_WRAP)
                                transport.write(output, packet(part).put("data", data))
                            }
                        }
                    } catch (_: Exception) {
                        runOnUiThread { if (live.get()) stop("Connection lost") }
                    } finally {
                        pending.set(false)
                    }
                }
                if (!accepted) stop("Connection unavailable")
            }
            device.startPreview()
            preview.keepScreenOn = true
            toggle.text = "Stop webcam"
            status.text = "Sharing camera. Select Handover-Webcam on Linux."
        } catch (_: Exception) {
            stop("Could not start a 320 × 240 rear camera preview.")
        }
    }
}
