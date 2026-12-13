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
import android.os.SystemClock
import android.util.Base64
import android.view.SurfaceView
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

class WebcamActivity : Activity() {
    private lateinit var microphone: MicrophoneControls
    private lateinit var preview: SurfaceView
    private lateinit var status: TextView
    private lateinit var toggle: Button
    private var camera: Camera? = null
    private var stopSending: (() -> Unit)? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        microphone = MicrophoneControls(this)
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
            addView(microphone)
        })
    }

    override fun onPause() {
        microphone.stopCapture()
        stop("Webcam stopped")
        super.onPause()
    }

    private fun stop(reason: String) {
        stopSending?.invoke()
        stopSending = null
        val device = camera
        camera = null
        if (device != null) {
            // Camera's event handler can re-arm a queued preview callback before
            // entering our listener. Detach it while the device is still valid.
            runCatching { device.setPreviewCallbackWithBuffer(null) }
            runCatching { device.setErrorCallback(null) }
            runCatching { device.stopPreview() }
            device.release()
        }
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
            device.setPreviewDisplay(preview.holder)
            device.setErrorCallback { _, source -> if (camera === source) stop("Camera unavailable") }
            val encoder = Executors.newSingleThreadExecutor()
            stopSending = {
                encoder.shutdownNow()
                live.set(false)
                transport.sendTo(session, packet(0))
            }
            // The camera owns one buffer while the other may be in the
            // encoder or writer. Only return it on the camera thread.
            val jpeg = ByteArrayOutputStream(CHUNK)
            repeat(2) { device.addCallbackBuffer(ByteArray(width * height * 3 / 2)) }
            device.setPreviewCallbackWithBuffer { bytes, source ->
                if (camera !== source) return@setPreviewCallbackWithBuffer
                if (!transport.ownsOutput(session) || bytes?.size != width * height * 3 / 2) {
                    stop("Connection lost or incompatible camera format")
                    return@setPreviewCallbackWithBuffer
                }
                val now = SystemClock.elapsedRealtime()
                if (now < next || !pending.compareAndSet(false, true)) {
                    source.addCallbackBuffer(bytes)
                    return@setPreviewCallbackWithBuffer
                }
                next = now + if (hd) 30 else 100
                fun releaseFrame() = runOnUiThread {
                    if (camera === source && live.get()) {
                        source.addCallbackBuffer(bytes)
                        pending.set(false)
                    }
                }
                // Only one frame may be encoding or waiting for the TLS writer.
                encoder.execute {
                    val frame = try {
                        if (hd) encodePreview(bytes, jpeg) else bytes
                    } catch (_: Exception) {
                        runOnUiThread { if (live.get()) stop("Camera encoding failed") }
                        return@execute
                    }
                    if (frame == null || !live.get()) {
                        releaseFrame()
                        return@execute
                    }
                    val parts = (frame.size + CHUNK - 1) / CHUNK
                    val accepted = transport.enqueue {
                        try {
                            transport.withPairedOutput(session) { output ->
                                for (part in 0 until parts) {
                                    if (!live.get()) break
                                    val offset = part * CHUNK
                                    val data = Base64.encodeToString(frame, offset, minOf(CHUNK, frame.size - offset), Base64.NO_WRAP)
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
            preview.keepScreenOn = true
            toggle.text = "Stop webcam"
            status.text = "Sharing $width × $height. Select Handover-Webcam on Linux."
        } catch (_: Exception) {
            stop("Could not start the rear camera preview.")
        }
    }
}

private const val CHUNK = 38400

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
