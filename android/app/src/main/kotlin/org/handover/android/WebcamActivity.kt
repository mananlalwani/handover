@file:Suppress("DEPRECATION")
package org.handover.android

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.Rect
import android.graphics.YuvImage
import android.hardware.Camera
import java.io.ByteArrayOutputStream
import java.util.concurrent.Executors
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Base64
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

private const val CAMERA_PERMISSION_REQUEST = 1

class WebcamActivity : Activity() {
    private lateinit var microphone: MicrophoneControls
    private lateinit var preview: SurfaceView
    private lateinit var status: TextView
    private lateinit var toggle: Button
    private lateinit var cameraThread: HandlerThread
    private lateinit var cameraHandler: Handler
    @Volatile private var camera: Camera? = null
    @Volatile private var active = false
    private val cameraGeneration = AtomicLong()
    private var stopSending: (() -> Unit)? = null

    override fun onCreate(state: Bundle?) {
        applyHandoverTheme()
        super.onCreate(state)
        cameraThread = HandlerThread("handover-camera").apply { start() }
        cameraHandler = Handler(cameraThread.looper)
        microphone = MicrophoneControls(this)
        preview = SurfaceView(this).apply { visibility = View.GONE }
        preview.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) {
                if (preview.visibility == View.VISIBLE && !active) start()
            }

            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
            override fun surfaceDestroyed(holder: SurfaceHolder) {
                if (active || camera != null) stop("Webcam stopped")
            }
        })
        status = description("Leaving this screen stops video sharing.").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        toggle = Button(this).apply {
            text = "Start webcam"
            setOnClickListener { if (!active) start() else stop("Webcam stopped") }
        }
        val video = panel(sectionTitle("Rear camera"), status, primary(toggle))
        video.addView(preview, LinearLayout.LayoutParams(-1, dp(160)))
        val controls = LinearLayout(this).apply {
            if (resources.configuration.screenWidthDp >= 600) {
                addView(video, LinearLayout.LayoutParams(0, -2, 1f))
                addView(microphone.panel, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = dp(12) })
            } else {
                orientation = LinearLayout.VERTICAL
                addView(video)
                addView(microphone.panel, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
            }
        }
        showTool("Phone webcam", "Use the rear camera on Linux, with or without microphone audio.", controls)
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        if (code == CAMERA_PERMISSION_REQUEST) {
            if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) start()
            else status.text = "Camera permission denied."
        } else {
            microphone.onRequestPermissionsResult(code, results)
        }
    }

    override fun onPause() {
        microphone.stopCapture()
        if (active || preview.visibility == View.VISIBLE) stop("Webcam stopped")
        super.onPause()
    }

    override fun onDestroy() {
        if (active || camera != null) stop("Webcam stopped")
        cameraThread.quitSafely()
        super.onDestroy()
    }

    private fun releaseCameraOnThread(device: Camera) {
        // Camera's event handler can re-arm a queued preview callback before
        // entering our listener. Detach it while the device is still valid.
        runCatching { device.setPreviewCallbackWithBuffer(null) }
        runCatching { device.setErrorCallback(null) }
        runCatching { device.stopPreview() }
        runCatching { device.release() }
    }

    private fun stop(reason: String) {
        cameraGeneration.incrementAndGet()
        active = false
        stopSending?.invoke()
        stopSending = null
        val device = camera
        camera = null
        if (device != null) {
            cameraHandler.post { releaseCameraOnThread(device) }
        }
        preview.visibility = View.GONE
        toggle.isEnabled = true
        preview.keepScreenOn = false
        toggle.text = "Start webcam"
        status.text = reason
    }

    private fun start() {
        val transport = HandoverForegroundService.webcamTransport()
        val session = transport?.pairedOutput()
        if (transport == null || session == null) {
            stop("Connect to a desktop with webcam support enabled.")
            return
        }
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            stop("Allow camera access to start sharing.")
            requestPermissions(arrayOf(Manifest.permission.CAMERA), CAMERA_PERMISSION_REQUEST)
            return
        }
        if (!preview.holder.surface.isValid) {
            toggle.isEnabled = false
            preview.visibility = View.VISIBLE
            return
        }
        val gen = cameraGeneration.incrementAndGet()
        active = true
        toggle.isEnabled = false
        status.text = "Starting rear camera…"
        val live = AtomicBoolean(true)
        val pending = AtomicBoolean()
        var next = 0L
        fun packet(part: Int) = JSONObject().put("type", "webcam").put("protocol", 1).put("part", part)
        val encoder = Executors.newSingleThreadExecutor { r ->
            Thread(r, "handover-webcam-encode").apply { isDaemon = true }
        }
        stopSending = {
            encoder.shutdownNow()
            live.set(false)
            transport.sendTo(session, packet(0))
        }
        val holder = preview.holder
        cameraHandler.post {
            if (cameraGeneration.get() != gen || !live.get()) return@post
            try {
                val device = Camera.open()
                if (cameraGeneration.get() != gen || !live.get()) {
                    releaseCameraOnThread(device)
                    return@post
                }
                camera = device
                val hd = transport.webcamHdSupported && device.parameters.supportedPreviewSizes.any {
                    it.width == 1280 && it.height == 720
                }
                val width = if (hd) 1280 else 320
                val height = if (hd) 720 else 240
                device.parameters = device.parameters.apply {
                    setPreviewSize(width, height)
                    if (hd) supportedPreviewFpsRange.filter { it[1] == 30000 }
                        .maxByOrNull { it[0] }?.let { setPreviewFpsRange(it[0], it[1]) }
                    previewFormat = ImageFormat.NV21
                }
                device.setPreviewDisplay(holder)
                device.setErrorCallback { _, source ->
                    runOnUiThread { if (camera === source) stop("Camera unavailable") }
                }
                // The camera owns one buffer while the other may be in the
                // encoder or writer. Only return it on the camera thread.
                val jpeg = DirectByteArrayOutputStream(CHUNK)
                repeat(2) { device.addCallbackBuffer(ByteArray(width * height * 3 / 2)) }
                device.setPreviewCallbackWithBuffer { bytes, source ->
                    if (camera !== source || !live.get()) return@setPreviewCallbackWithBuffer
                    if (!transport.ownsOutput(session) || bytes?.size != width * height * 3 / 2) {
                        runOnUiThread { if (live.get()) stop("Connection lost or incompatible camera format") }
                        return@setPreviewCallbackWithBuffer
                    }
                    val now = SystemClock.elapsedRealtime()
                    if (now < next || !pending.compareAndSet(false, true)) {
                        source.addCallbackBuffer(bytes)
                        return@setPreviewCallbackWithBuffer
                    }
                    next = now + if (hd) 30 else 100
                    fun releaseFrame() = cameraHandler.post {
                        if (camera === source && live.get()) {
                            source.addCallbackBuffer(bytes)
                            pending.set(false)
                        }
                    }
                    // Only one frame may be encoding or waiting for the TLS writer.
                    encoder.execute {
                        val frameBuf: ByteArray
                        val frameLen: Int
                        try {
                            if (hd) {
                                frameLen = encodePreviewToBuffer(bytes, jpeg)
                                frameBuf = jpeg.buffer
                            } else {
                                frameBuf = bytes
                                frameLen = bytes.size
                            }
                        } catch (_: Exception) {
                            runOnUiThread { if (live.get()) stop("Camera encoding failed") }
                            return@execute
                        }
                        if (frameLen <= 0 || !live.get()) {
                            releaseFrame()
                            return@execute
                        }
                        val parts = (frameLen + CHUNK - 1) / CHUNK
                        val accepted = transport.enqueue {
                            try {
                                transport.withPairedOutput(session) { output ->
                                    for (part in 0 until parts) {
                                        if (!live.get()) break
                                        val offset = part * CHUNK
                                        val data = Base64.encodeToString(frameBuf, offset, minOf(CHUNK, frameLen - offset), Base64.NO_WRAP)
                                        val packet = packet(part).put("data", data)
                                        if (hd) packet.put("jpeg_parts", parts)
                                        transport.write(output, packet)
                                    }
                                }
                            } catch (_: Exception) {
                                runOnUiThread { if (live.get()) stop("Connection lost") }
                            } finally {
                                releaseFrame()
                            }
                        }
                        if (!accepted) runOnUiThread { if (live.get()) stop("Connection unavailable") }
                    }
                }
                device.startPreview()
                runOnUiThread {
                    if (cameraGeneration.get() != gen || !active) return@runOnUiThread
                    toggle.isEnabled = true
                    preview.layoutParams = LinearLayout.LayoutParams(-1, preview.width * height / width).apply {
                        topMargin = dp(12)
                    }
                    preview.keepScreenOn = true
                    toggle.text = "Stop webcam"
                    status.text = "Sharing $width × $height. Select Handover-Webcam on Linux."
                }
            } catch (_: Exception) {
                runOnUiThread {
                    if (cameraGeneration.get() == gen) stop("Could not start the rear camera preview.")
                }
            }
        }
    }
}

private const val CHUNK = 38400

internal class DirectByteArrayOutputStream(size: Int) : ByteArrayOutputStream(size) {
    val buffer: ByteArray get() = buf
    val length: Int get() = count
}

internal fun encodePreviewToBuffer(raw: ByteArray, output: DirectByteArrayOutputStream): Int {
    if (raw.size != 1280 * 720 * 3 / 2) return -1
    val image = YuvImage(raw, ImageFormat.NV21, 1280, 720, null)
    for (quality in intArrayOf(75, 45)) {
        output.reset()
        if (image.compressToJpeg(Rect(0, 0, 1280, 720), quality, output) &&
            output.length in 1..8 * CHUNK) return output.length
    }
    return -1
}

internal fun encodePreview(raw: ByteArray, output: ByteArrayOutputStream = ByteArrayOutputStream(CHUNK)): ByteArray? {
    if (raw.size != 1280 * 720 * 3 / 2) return null
    val image = YuvImage(raw, ImageFormat.NV21, 1280, 720, null)
    for (quality in intArrayOf(75, 45)) {
        output.reset()
        if (image.compressToJpeg(Rect(0, 0, 1280, 720), quality, output) &&
            output.size() in 1..8 * CHUNK) return output.toByteArray()
    }
    return null
}
