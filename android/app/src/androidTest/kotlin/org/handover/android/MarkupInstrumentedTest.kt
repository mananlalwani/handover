package org.handover.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Rect
import android.os.SystemClock
import android.view.MotionEvent
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.*
import org.junit.Test

class MarkupInstrumentedTest {
    @Test fun scaledPenAndReverseCropSaveOnlyCompletedGestures() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val original = Bitmap.createBitmap(100, 50, Bitmap.Config.ARGB_8888).apply { eraseColor(Color.WHITE) }
        val model = Markup(original)
        val file = File.createTempFile("markup-test", ".png", context.cacheDir)
        try {
            InstrumentationRegistry.getInstrumentation().runOnMainSync {
                val editor = MarkupView(context, model)
                val surface = Bitmap.createBitmap(200, 200, Bitmap.Config.ARGB_8888)
                editor.layout(0, 0, 200, 200)
                editor.draw(Canvas(surface))
                surface.recycle()
                // The image starts at y=50 in this square view and is scaled by two.
                val now = SystemClock.uptimeMillis()
                fun touch(action: Int, x: Int, y: Int) {
                    val event = MotionEvent.obtain(now, SystemClock.uptimeMillis(), action, x.toFloat(), y.toFloat(), 0)
                    try { assertTrue(editor.dispatchTouchEvent(event)) } finally { event.recycle() }
                }
                touch(MotionEvent.ACTION_DOWN, 20, 100)
                touch(MotionEvent.ACTION_MOVE, 100, 100)
                touch(MotionEvent.ACTION_UP, 180, 100)
                touch(MotionEvent.ACTION_DOWN, 100, 50)
                touch(MotionEvent.ACTION_MOVE, 100, 150)
                touch(MotionEvent.ACTION_CANCEL, 100, 150)
                assertEquals(1, model.strokes.size)
                editor.cropping = true
                touch(MotionEvent.ACTION_DOWN, 160, 130)
                touch(MotionEvent.ACTION_UP, 40, 70)
                assertEquals(Rect(20, 10, 80, 40), model.crop)
                touch(MotionEvent.ACTION_DOWN, 40, 70)
                touch(MotionEvent.ACTION_MOVE, 60, 90)
                touch(MotionEvent.ACTION_CANCEL, 60, 90)
                assertEquals(Rect(20, 10, 80, 40), model.crop)
            }
            val saved = BitmapFactory.decodeFile(model.save(file).path)
            try {
                assertEquals(60, saved.width)
                assertEquals(30, saved.height)
                assertEquals(Color.RED, saved.getPixel(30, 15))
                assertEquals(Color.WHITE, saved.getPixel(30, 4))
                assertEquals(Color.WHITE, original.getPixel(50, 25))
            } finally { saved.recycle() }
        } finally {
            original.recycle()
            file.delete()
        }
    }
}
