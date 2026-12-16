package org.handover.android

import android.content.Context
import android.graphics.*
import android.view.MotionEvent
import android.view.View
import java.io.BufferedInputStream
import java.io.File

internal fun NativeTransport.receiveMarkup(input: BufferedInputStream, id: String, size: Long) {
    val peer = serverFingerprint ?: error("Disconnected")
    val deadline = inboundTransferDeadline()
    val timeoutTracker = InboundTimeoutTracker(this, deadline)
    val file = File.createTempFile("markup", ".png", context.cacheDir)
    try {
        require(size in 24..16L * 1024 * 1024)
        file.outputStream().use { rawOutput ->
            val output = java.io.BufferedOutputStream(rawOutput, FILE_OUTPUT_BUFFER_BYTES)
            copyTransferBytes(input, output, size, "interrupted markup") {
                timeoutTracker.checkAndConfigure()
            }
            output.flush()
        }
        val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, options)
        require(options.outMimeType == "image/png" && options.outWidth.toLong() * options.outHeight in 1..8_000_000L)
        PhoneCapture.request(context, peer, id, false, file)
        check(PhoneCapture.current(context)?.id == id)
        broadcast(NativeTransport.ACTION_SHARE_RECEIVED, org.json.JSONObject().put("kind", "capture"))
        sendTransferResult(id, "completed", null)
    } catch (error: Exception) {
        sendTransferFailureAndClose(id, inboundFailureReason(error, deadline))
    } finally {
        restoreInboundReadTimeout()
        file.delete()
    }
}

internal class Markup(val image: Bitmap) {
    val strokes = mutableListOf<Path>()
    var crop = Rect(0, 0, image.width, image.height)
    val pen = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.RED
        style = Paint.Style.STROKE
        strokeWidth = maxOf(2f, minOf(image.width, image.height) / 180f)
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }

    fun draw(canvas: Canvas) {
        canvas.drawBitmap(image, 0f, 0f, null)
        strokes.forEach { canvas.drawPath(it, pen) }
    }

    fun save(file: File): File {
        val output = Bitmap.createBitmap(crop.width(), crop.height(), Bitmap.Config.ARGB_8888)
        try {
            draw(Canvas(output).apply { translate(-crop.left.toFloat(), -crop.top.toFloat()) })
            file.outputStream().use { check(output.compress(Bitmap.CompressFormat.PNG, 100, it)) }
            return file
        } finally { output.recycle() }
    }
}

internal class MarkupView(context: Context, private val model: Markup) : View(context) {
    private val fit = Matrix()
    private val inverse = Matrix()
    private var stroke: Path? = null
    private val start = PointF()
    private var cropPreview: Rect? = null
    private val border = Paint().apply { style = Paint.Style.STROKE; color = Color.BLUE; strokeWidth = model.pen.strokeWidth }
    var cropping = false

    override fun onDraw(canvas: Canvas) {
        val image = model.image
        fit.setRectToRect(RectF(0f, 0f, image.width.toFloat(), image.height.toFloat()),
            RectF(0f, 0f, width.toFloat(), height.toFloat()), Matrix.ScaleToFit.CENTER)
        fit.invert(inverse)
        canvas.save()
        canvas.concat(fit)
        canvas.clipRect(0, 0, image.width, image.height)
        model.draw(canvas)
        stroke?.let { canvas.drawPath(it, model.pen) }
        canvas.drawRect(cropPreview ?: model.crop, border)
        canvas.restore()
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (!isEnabled) return false
        val point = floatArrayOf(event.x, event.y)
        inverse.mapPoints(point)
        val x = point[0].coerceIn(0f, model.image.width.toFloat())
        val y = point[1].coerceIn(0f, model.image.height.toFloat())
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                parent?.requestDisallowInterceptTouchEvent(true)
                cropPreview = null
                start.set(x, y)
                if (!cropping && model.strokes.size < 512) stroke = Path().apply { moveTo(x, y) }
            }
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP -> {
                if (cropping) {
                    val rect = Rect(start.x.toInt(), start.y.toInt(), x.toInt(), y.toInt()).apply { sort() }
                    cropPreview = rect.takeUnless { it.isEmpty }
                } else stroke?.lineTo(x, y)
                if (event.actionMasked == MotionEvent.ACTION_UP) {
                    cropPreview?.let { model.crop = it }
                    cropPreview = null
                    stroke?.let(model.strokes::add)
                    stroke = null
                }
            }
            MotionEvent.ACTION_CANCEL -> {
                cropPreview = null
                stroke = null
            }
        }
        invalidate()
        return true
    }
}
