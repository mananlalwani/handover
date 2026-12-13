package org.handover.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.media.ExifInterface
import android.os.ParcelFileDescriptor
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.File
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class CaptureInstrumentedTest {
    @Test fun rotatedCaptureUsesOrientedDimensionsInPreviewAndPdf() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val folder = java.nio.file.Files.createTempDirectory(context.cacheDir.toPath(), "scan-rotation").toFile()
        try {
            val source = File(folder, "page.jpg")
            val bitmap = Bitmap.createBitmap(128, 256, Bitmap.Config.ARGB_8888)
            source.outputStream().use { assertTrue(bitmap.compress(Bitmap.CompressFormat.JPEG, 90, it)) }
            bitmap.recycle()
            ExifInterface(source.path).apply {
                setAttribute(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_ROTATE_90.toString())
                saveAttributes()
            }
            val preview = captureBitmap(source, 512)
            assertEquals(256, preview.width)
            assertEquals(128, preview.height)
            preview.recycle()
            val pdf = File(folder, "rotated.pdf")
            scanPdf(listOf(source), pdf)
            PdfRenderer(ParcelFileDescriptor.open(pdf, ParcelFileDescriptor.MODE_READ_ONLY)).use { renderer ->
                renderer.openPage(0).use { page ->
                    assertEquals(256, page.width)
                    assertEquals(128, page.height)
                }
            }
        } finally {
            folder.deleteRecursively()
        }
    }

    @Test fun scanThreePagesAndRejectReplacedOrCancelledRequest() {
        val context: Context = ApplicationProvider.getApplicationContext()
        val prefs = context.getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
        val previous = prefs.getString(NativeTransport.PIN_KEY, null)
        val peer = "paired-test"
        val transport = NativeTransport(context)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val output = ByteArrayOutputStream()
        try {
            prefs.edit().putString(NativeTransport.PIN_KEY, peer).commit()
            transport.attachOutput(socket, BufferedOutputStream(output), peer)
            transport.serverFingerprint = peer
            PhoneCapture.request(context, peer, "a".repeat(32), false)
            val old = PhoneCapture.current(context)!!
            PhoneCapture.request(context, peer, "b".repeat(32), true)
            val request = PhoneCapture.current(context)!!
            assertTrue(request.scan)
            assertTrue(request.folder.mkdirs())
            val pages = listOf(Color.RED, Color.GREEN, Color.BLUE).mapIndexed { index, color ->
                File(request.folder, "page$index.jpg").also { file ->
                    val bitmap = Bitmap.createBitmap(128, 256, Bitmap.Config.ARGB_8888)
                    bitmap.eraseColor(color)
                    file.outputStream().use { assertTrue(bitmap.compress(Bitmap.CompressFormat.JPEG, 90, it)) }
                    bitmap.recycle()
                }
            }
            val pdf = File(request.folder, "Scan.pdf")
            scanPdf(pages, pdf)
            PdfRenderer(ParcelFileDescriptor.open(pdf, ParcelFileDescriptor.MODE_READ_ONLY)).use {
                assertEquals(3, it.pageCount)
            }
            assertFalse(transport.returnCapture(old, pages.first()))
            assertTrue(transport.returnCapture(request, pdf))
            transport.writerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            val input = DataInputStream(output.toByteArray().inputStream())
            val frame = JSONObject(String(ByteArray(input.readInt()).also(input::readFully)))
            assertEquals("capture_return", frame.getString("type"))
            assertEquals(request.id, frame.getString("transfer_id"))
            assertArrayEquals(pdf.readBytes(), input.readBytes())
            PhoneCapture.cancel(context, request)
            assertFalse(request.folder.exists())
            assertFalse(transport.returnCapture(request, pdf))
        } finally {
            PhoneCapture.clear(context)
            transport.stop()
            socket.close()
            prefs.edit().putString(NativeTransport.PIN_KEY, previous).commit()
        }
    }
}
