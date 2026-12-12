package org.handover.android

import android.content.Context
import android.graphics.BitmapFactory
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

@RunWith(AndroidJUnit4::class)
class WebcamInstrumentedTest {
    @Test fun encodesBoundedHdFrame() {
        assertNull(encodePreview(ByteArray(2)))
        val raw = ByteArray(1280 * 720 * 3 / 2) { 128.toByte() }
        for (row in 0 until 720) {
            raw.fill(32, row * 1280, row * 1280 + 640)
            raw.fill(220.toByte(), row * 1280 + 640, (row + 1) * 1280)
        }
        val jpeg = requireNotNull(encodePreview(raw))
        assertTrue(jpeg.size <= 8 * 38400)
        val image = BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size)
        assertEquals(1280, image.width)
        assertEquals(720, image.height)
        image.recycle()
        val context = ApplicationProvider.getApplicationContext<Context>()
        File(context.cacheDir, "webcam-test.jpg").writeBytes(jpeg)
    }
}
