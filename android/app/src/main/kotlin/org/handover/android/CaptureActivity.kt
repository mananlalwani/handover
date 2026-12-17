package org.handover.android

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.graphics.pdf.PdfDocument
import android.media.ExifInterface
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.MediaStore
import android.view.View
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.core.content.FileProvider
import java.io.File
import java.util.concurrent.Executors
import org.json.JSONObject

internal object PhoneCapture {
    const val TTL = 15 * 60 * 1000L
    private const val NOTICE = 7313
    private val main = Handler(Looper.getMainLooper())
    internal val ioExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "handover-capture-io").apply { isDaemon = true }
    }
    @Volatile private var pending: Request? = null
    private var timer: Runnable? = null
    var changed: (() -> Unit)? = null

    class Request(val id: String, val peer: String, val scan: Boolean, val folder: File, val markup: Markup? = null) {
        val expires = SystemClock.elapsedRealtime() + TTL
        val label = if (markup != null) "Mark up PNG for Linux" else if (scan) "Scan document for Linux" else "Take photo for Linux"
        val pages = mutableListOf<File>()
        var taking: File? = null
        var sending = false
        var prepared: File? = null
        var status = ""
    }

    fun intent(context: Context, request: Request) =
        Intent(context, CaptureActivity::class.java).setAction(request.id)

    @Synchronized fun request(context: Context, peer: String, id: String, scan: Boolean, source: File? = null) {
        if (!NativeTransport.isTransferId(id) || NativeTransport.trustedPeerFingerprint(context) != peer) return
        if (pending?.id == id) return
        val markup = source?.let { Markup(requireNotNull(BitmapFactory.decodeFile(it.path))) }
        clear(context)
        val app = context.applicationContext
        val request = Request(id, peer, scan, File(app.cacheDir, "captures/$id"), markup)
        if (markup != null) check(request.folder.mkdirs() || request.folder.isDirectory)
        pending = request
        timer = Runnable { cancel(app, request) }.also { main.postDelayed(it, TTL) }
        val manager = app.getSystemService(NotificationManager::class.java)
        val channel = NativeTransport.SHARE_CHANNEL
        manager.createNotificationChannel(NotificationChannel(channel, "Received shares", NotificationManager.IMPORTANCE_DEFAULT))
        val tap = PendingIntent.getActivity(app, 0, intent(app, request), PendingIntent.FLAG_IMMUTABLE)
        manager.notify(NOTICE, Notification.Builder(app, channel)
            .setContentTitle(request.label).setContentText("Review before sending to ${peer.take(8)}")
            .setSmallIcon(android.R.drawable.ic_menu_camera).setTimeoutAfter(TTL)
            .setContentIntent(tap).setAutoCancel(true).build())
    }

    @Synchronized fun current(context: Context): Request? = pending?.takeIf {
        it.peer == NativeTransport.trustedPeerFingerprint(context) && SystemClock.elapsedRealtime() < it.expires
    }

    @Synchronized fun clear(context: Context) {
        val old = pending ?: return
        pending = null
        timer?.let(main::removeCallbacks)
        context.getSystemService(NotificationManager::class.java).cancel(NOTICE)
        val trash = File(old.folder.parentFile, ".deleting-${old.folder.name}-${System.nanoTime()}")
        val target = if (old.folder.renameTo(trash)) trash else old.folder
        ioExecutor.execute { runCatching { target.deleteRecursively() } }
        main.post { changed?.invoke() }
    }

    @Synchronized fun cancel(context: Context, request: Request) {
        if (pending === request) clear(context)
    }

    fun result(context: Context, id: String, status: String) {
        if (pending?.id != id) return
        main.post {
            val request = current(context)?.takeIf { it.id == id } ?: return@post
            request.sending = false
            if (status == "completed") {
                android.widget.Toast.makeText(context, "Saved on Linux", android.widget.Toast.LENGTH_SHORT).show()
                cancel(context, request)
            } else {
                request.status = "Save unconfirmed. Reconnect and retry."
                changed?.invoke()
            }
        }
    }
}

internal fun NativeTransport.returnCapture(request: PhoneCapture.Request, file: File): Boolean {
    val session = pairedOutput()?.takeIf { it.fingerprint == request.peer } ?: return false
    if (request !== PhoneCapture.current(context)) return false
    val size = file.length()
    if (size !in 5..NativeTransport.MAX_FILE_BYTES) return false
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.updates", file)
    val id = registerTransfer(session, "file", file.name, null, request.id) ?: return false
    return enqueue {
        var started = false
        try {
            check(request === PhoneCapture.current(context))
            streamOutboundFile(session, uri, size, JSONObject().put("type", "capture_return")
                .put("protocol", 1).put("transfer_id", id).put("size", size)) { started = true }
        } catch (_: Exception) {
            completeTransfer(id, "failed", NativeTransport.TRANSFER_INTERRUPTED)
            if (started) runCatching(session.socket::close)
        }
    }.also { if (!it) completeTransfer(id, "failed", NativeTransport.TRANSFER_INTERRUPTED) }
}

internal fun captureBitmap(file: File, limit: Int): Bitmap {
    val opts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, opts)
    require(opts.outWidth > 0 && opts.outHeight > 0)
    opts.inJustDecodeBounds = false
    opts.inSampleSize = 1
    while (maxOf(opts.outWidth, opts.outHeight) / opts.inSampleSize > limit) opts.inSampleSize *= 2
    val bitmap = requireNotNull(BitmapFactory.decodeFile(file.path, opts))
    val degrees = when (ExifInterface(file.path).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1)) {
        ExifInterface.ORIENTATION_ROTATE_90 -> 90
        ExifInterface.ORIENTATION_ROTATE_180 -> 180
        ExifInterface.ORIENTATION_ROTATE_270 -> 270
        else -> 0
    }
    if (degrees == 0) return bitmap
    return Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height,
        Matrix().apply { postRotate(degrees.toFloat()) }, true).also { bitmap.recycle() }
}

internal fun scanPdf(pages: List<File>, destination: File) {
    require(pages.size in 1..12)
    val document = PdfDocument()
    try {
        pages.forEachIndexed { index, file ->
            val bitmap = captureBitmap(file, 2048)
            val page = document.startPage(PdfDocument.PageInfo.Builder(bitmap.width, bitmap.height, index + 1).create())
            page.canvas.drawBitmap(bitmap, 0f, 0f, null)
            document.finishPage(page)
            bitmap.recycle()
        }
        destination.outputStream().use(document::writeTo)
    } finally {
        document.close()
    }
}

class CaptureActivity : Activity() {
    private lateinit var request: PhoneCapture.Request
    private val refresh = { render() }
    private lateinit var status: TextView
    private lateinit var progress: ProgressBar
    private lateinit var send: Button
    private lateinit var cancel: Button
    private lateinit var preview: ImageView
    private lateinit var camera: Button
    private lateinit var remove: Button
    private var previewFile: File? = null
    private var editor: MarkupView? = null
    private var tools: LinearLayout? = null

    override fun onCreate(state: Bundle?) {
        applyHandoverTheme()
        super.onCreate(state)
        request = PhoneCapture.current(this)?.takeIf { it.id == intent.action } ?: return finish()
        buildReview()
    }

    override fun onResume() {
        super.onResume()
        if (!::request.isInitialized) return
        PhoneCapture.changed = refresh
        render()
    }

    override fun onPause() {
        if (PhoneCapture.changed === refresh) PhoneCapture.changed = null
        super.onPause()
    }

    private fun buildReview() {
        status = description("").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true
            visibility = View.GONE
        }
        val layout = panel(sectionTitle("Review before sending"), status, progress)
        fun button(label: String, prominent: Boolean = false, action: () -> Unit): Button {
            val button = Button(this).apply { text = label; setOnClickListener { action() } }
            layout.addView(if (prominent) primary(button) else secondary(button),
                LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) })
            return button
        }
        val previewHeight = dp((resources.configuration.screenHeightDp / 2).coerceIn(200, 480))
        val markup = request.markup
        if (markup != null) {
            val markupView = MarkupView(this, markup)
            editor = markupView
            layout.addView(markupView, LinearLayout.LayoutParams(-1, previewHeight))

            val toolbar = LinearLayout(this)
            tools = toolbar
            fun tool(label: String): Button {
                val button = secondary(Button(this).apply { text = label }).apply {
                    setPadding(dp(6), dp(10), dp(6), dp(10))
                }
                toolbar.addView(button, LinearLayout.LayoutParams(0, -2, 1f).apply {
                    if (toolbar.childCount > 0) marginStart = dp(4)
                })
                return button
            }
            tool("Undo").setOnClickListener {
                markup.strokes.removeLastOrNull()
                markupView.invalidate()
            }
            val crop = tool("Crop")
            val pen = tool("Pen")
            fun updateTools() {
                val cropping = markupView.cropping
                crop.isSelected = cropping
                pen.isSelected = !cropping
                listOf(crop, pen).forEach { button ->
                    if (button.isSelected) primary(button) else secondary(button)
                    button.setPadding(dp(6), dp(10), dp(6), dp(10))
                }
            }
            crop.setOnClickListener {
                markupView.cropping = true
                updateTools()
                android.widget.Toast.makeText(this, "Drag a rectangle to crop", android.widget.Toast.LENGTH_SHORT).show()
            }
            pen.setOnClickListener {
                markupView.cropping = false
                updateTools()
            }
            updateTools()
            tool("Full").setOnClickListener {
                markup.crop.set(0, 0, markup.image.width, markup.image.height)
                markupView.invalidate()
            }
            layout.addView(toolbar)
        } else {
            preview = ImageView(this).apply {
                contentDescription = if (request.scan) "Last scanned page preview" else "Captured photo preview"
            }
            layout.addView(preview, LinearLayout.LayoutParams(-1, previewHeight))
            camera = button("Open camera", true) { take() }
            remove = button("Remove last page") {
                val removed = request.pages.removeAt(request.pages.lastIndex)
                PhoneCapture.ioExecutor.execute { runCatching { removed.delete() } }
                render()
            }
        }
        send = button(if (markup != null) "Send PNG copy" else "Send photo", true) { submit() }
        cancel = button("Cancel") { PhoneCapture.cancel(this, request); finish() }
        showTool(request.label, "Linux · ${request.peer.take(8)}", layout)
    }

    private fun render() {
        if (PhoneCapture.current(this) !== request) return finish()
        val sending = request.sending
        if (status.text.toString() != request.status) status.text = request.status
        progress.visibility = if (sending) View.VISIBLE else View.GONE
        send.isEnabled = !sending
        cancel.isEnabled = !sending
        val editable = !sending && request.prepared == null
        if (request.markup != null) {
            editor?.isEnabled = editable
            tools?.visibility = if (editable) View.VISIBLE else View.GONE
            return
        }

        val count = request.pages.size
        val file = request.pages.lastOrNull()
        preview.visibility = if (file != null) View.VISIBLE else View.GONE
        if (previewFile != file) {
            previewFile = file
            if (file == null) {
                preview.setImageBitmap(null)
            } else {
                PhoneCapture.ioExecutor.execute {
                    val bitmap = runCatching { captureBitmap(file, 1024) }.getOrNull()
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed && previewFile == file) {
                            preview.setImageBitmap(bitmap)
                        } else {
                            bitmap?.recycle()
                        }
                    }
                }
            }
        }
        val cameraLabel = if (count == 0) "Open camera" else "Add page"
        if (camera.text != cameraLabel) {
            camera.text = cameraLabel
            if (count == 0) primary(camera) else secondary(camera)
        }
        camera.visibility = if (editable && (count == 0 || request.scan && count < 12)) View.VISIBLE else View.GONE
        remove.visibility = if (editable && count > 0) View.VISIBLE else View.GONE
        send.visibility = if (count > 0) View.VISIBLE else View.GONE
        if (request.scan) {
            val sendLabel = "Send PDF ($count ${if (count == 1) "page" else "pages"})"
            if (send.text != sendLabel) send.text = sendLabel
        }
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        if (code != 2 || !::request.isInitialized) return
        if (results.firstOrNull() == android.content.pm.PackageManager.PERMISSION_GRANTED) take()
        else { request.status = "Camera permission denied"; render() }
    }

    private fun take() {
        if (checkSelfPermission(android.Manifest.permission.CAMERA) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(android.Manifest.permission.CAMERA), 2)
            return
        }
        if (request !== PhoneCapture.current(this)) return finish()
        runCatching {
            request.folder.mkdirs()
            val file = File.createTempFile("Photo-", ".jpg", request.folder)
            request.taking = file
            val uri = FileProvider.getUriForFile(this, "$packageName.updates", file)
            val camera = Intent(MediaStore.ACTION_IMAGE_CAPTURE).putExtra(MediaStore.EXTRA_OUTPUT, uri)
                .addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            camera.clipData = ClipData.newRawUri("Capture", uri)
            startActivityForResult(camera, 1)
        }.onFailure { request.status = "Camera unavailable"; render() }
    }

    @Deprecated("Camera result")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        super.onActivityResult(code, result, data)
        if (code != 1 || !::request.isInitialized) return
        val file = request.taking ?: return
        val uri = FileProvider.getUriForFile(this, "$packageName.updates", file)
        revokeUriPermission(uri, Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION)
        request.taking = null
        if (result != RESULT_OK) {
            PhoneCapture.ioExecutor.execute { runCatching { file.delete() } }
            request.status = "No photo added"
            return
        }
        request.status = "Loading preview…"
        PhoneCapture.ioExecutor.execute {
            val bitmap = if (file.length() in 5..NativeTransport.MAX_FILE_BYTES) {
                runCatching { captureBitmap(file, 1024) }.getOrNull()
            } else null
            if (bitmap == null) {
                runCatching { file.delete() }
            }
            runOnUiThread {
                if (isFinishing || isDestroyed || PhoneCapture.current(this) !== request) {
                    bitmap?.recycle()
                    return@runOnUiThread
                }
                if (bitmap != null) {
                    request.pages.add(file)
                    request.status = ""
                    previewFile = file
                    preview.setImageBitmap(bitmap)
                } else {
                    request.status = "No photo added"
                }
                render()
            }
        }
    }

    private fun submit() {
        if (request.sending || PhoneCapture.current(this) !== request) return
        request.sending = true
        request.status = "Preparing…"
        render()
        val pages = request.pages.toList()
        Thread({
            val prepared = runCatching {
                request.prepared ?: request.markup?.save(File(request.folder, "Markup.png")) ?: if (request.scan) File(request.folder, "Scan.pdf").also {
                    scanPdf(pages, it)
                } else pages.single()
            }.getOrNull()
            runOnUiThread {
                if (PhoneCapture.current(this) !== request) return@runOnUiThread
                request.prepared = prepared
                request.sending = prepared != null && HandoverForegroundService.returnCapture(request, prepared)
                request.status = if (request.sending) "Waiting for Linux receipt…" else "Could not send. Check connection and file size."
                PhoneCapture.changed?.invoke()
            }
        }, "capture-export").start()
    }
}
