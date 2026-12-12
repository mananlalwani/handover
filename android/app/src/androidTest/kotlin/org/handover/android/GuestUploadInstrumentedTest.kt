package org.handover.android

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** Optional cross-platform test. Supply a one-use guest invitation in the emulator's private cache. */
@RunWith(AndroidJUnit4::class)
class GuestUploadInstrumentedTest {
    @Test fun sendsOneFixtureToGuestReceiver() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val path = File(context.cacheDir, "guest-test.invite")
        assumeTrue(path.isFile)
        val receiver = try { GuestReceiver.parse(path.readText().trim()) } finally { path.delete() }
        val bytes = ByteArray(128 * 1024) { it.toByte() }
        assertTrue(receiver.upload("android-fixture.bin", bytes.size.toLong(), { true }) { bytes.inputStream() })
    }
}
