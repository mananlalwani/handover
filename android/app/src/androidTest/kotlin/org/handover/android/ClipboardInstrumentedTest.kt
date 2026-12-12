package org.handover.android

import android.content.ClipData
import android.content.ClipDescription
import android.content.Context
import android.graphics.Bitmap
import android.os.PersistableBundle
import androidx.core.content.FileProvider
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.File
import java.util.UUID
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ClipboardInstrumentedTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val transport = NativeTransport(context)
    private val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
    private val output = ByteArrayOutputStream()

    @Before fun connect() {
        transport.attachOutput(socket, BufferedOutputStream(output), "test-peer")
        transport.serverFingerprint = "test-peer"
    }

    @After fun close() {
        transport.stop()
        socket.close()
    }

    private fun received(): DataInputStream {
        transport.writerExecutor.submit {}.get(5, TimeUnit.SECONDS)
        return DataInputStream(output.toByteArray().inputStream())
    }

    private fun DataInputStream.header(): JSONObject {
        val length = readInt()
        assertTrue(length in 1..65536)
        return JSONObject(String(ByteArray(length).also(::readFully), Charsets.UTF_8))
    }

    @Test fun formattedLinkRetainsAllRepresentationsInOneItem() {
        val html = "<b>Example ✓</b>"
        val uri = "https://example.org/path#chapter"
        val clip = richClip("Example ✓", html, uri)
        assertEquals(1, clip.itemCount)
        assertTrue(clip.description.hasMimeType(ClipDescription.MIMETYPE_TEXT_HTML))
        assertTrue(clip.description.hasMimeType(ClipDescription.MIMETYPE_TEXT_URILIST))
        assertTrue(clip.description.hasMimeType(ClipDescription.MIMETYPE_TEXT_PLAIN))
        transport.remoteClipboardHash = clipboardHash("Example ✓", html, uri)
        assertFalse(transport.sendClipboardPayload(clip, automatic = true))
        assertFalse(transport.sendClipboardPayload(clip, automatic = true))
        assertTrue(transport.sendClipboardPayload(clip, automatic = false))
        val input = received()
        val header = input.header()
        assertEquals("clipboard_post", header.getString("type"))
        assertEquals("Example ✓", header.getString("text"))
        assertEquals(html, header.getString("html"))
        assertEquals(uri, header.getString("uri"))
        assertEquals(-1, input.read())
    }

    @Test fun missingSensitiveAndOversizedClipsAreNotMirrored() {
        val clip = ClipData.newPlainText("Private", "Example")
        clip.description.extras = PersistableBundle().apply {
            putBoolean("android.content.extra.IS_SENSITIVE", true)
        }
        assertFalse(transport.sendClipboardPayload(null, automatic = true))
        assertFalse(transport.sendClipboardPayload(clip, automatic = true))
        assertFalse(transport.sendClipboardPayload(richClip("a".repeat(30000), "b".repeat(24000), null), automatic = true))
        assertEquals(-1, received().read())
    }

    @Test fun pngRequiresExplicitSendAndStaleProviderFailsClosed() {
        val dir = File(context.filesDir, "updates/clipboard-${UUID.randomUUID()}")
        try {
            assertTrue(dir.mkdirs())
            val file = File(dir, "sample.png")
            file.outputStream().use {
                assertTrue(Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it))
            }
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.updates", file)
            val clip = ClipData.newUri(context.contentResolver, "Sample", uri)
            assertFalse(transport.sendClipboardPayload(clip, automatic = true))
            assertTrue(transport.sendClipboardPayload(clip, automatic = false))
            val input = received()
            val header = input.header()
            assertEquals("clipboard_file", header.getString("type"))
            assertEquals("image/png", header.getString("mime"))
            assertArrayEquals(file.readBytes(), input.readBytes())
            assertTrue(file.delete())
            assertFalse(transport.sendClipboardPayload(clip, automatic = false))
            assertFalse(socket.isClosed)
        } finally {
            dir.deleteRecursively()
        }
    }
}
