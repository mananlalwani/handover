package org.handover.android

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.os.SystemClock
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

@RunWith(AndroidJUnit4::class)
class LocationReviewInstrumentedTest {
    private fun fix() = Location("fixture").apply {
        time = System.currentTimeMillis()
        elapsedRealtimeNanos = SystemClock.elapsedRealtimeNanos()
        latitude = 1.25
        longitude = -2.5
        accuracy = 500f
    }

    @Test fun invalidAndExpiredFixesAreRejected() {
        val location = fix()
        val now = location.elapsedRealtimeNanos
        assertTrue(LocationRequest.fresh(location, now))
        assertFalse(LocationRequest.fresh(location, now + 60_000_000_001L))
        assertFalse(LocationRequest.fresh(location, now - 1))
        location.elapsedRealtimeNanos = 0L
        assertFalse(LocationRequest.fresh(location, 1L))
        assertFalse(LocationRequest.fresh(fix().apply { latitude = Double.NaN }))
        assertFalse(LocationRequest.fresh(fix().apply { removeAccuracy() }))
    }

    @Test fun sharingRequiresPermissionAndAUniqueCurrentSession() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val transport = NativeTransport(context)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val output = ByteArrayOutputStream()
        val release = CountDownLatch(1)
        try {
            transport.attachOutput(socket, BufferedOutputStream(output), "test-peer")
            transport.serverFingerprint = "test-peer"
            transport.pagesSupported = true
            val old = requireNotNull(LocationRequest.offer(transport))
            val review = requireNotNull(LocationRequest.offer(transport))
            assertFalse(LocationRequest.send(old, fix()))
            val granted = context.checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED
            assertEquals(granted, LocationRequest.send(review, fix()))
            assertFalse(LocationRequest.send(review, fix()))
            transport.writerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            if (granted) {
                assertTrue(output.toString("UTF-8").contains("mlat=1.25&mlon=-2.5"))
                assertTrue(output.toString("UTF-8").contains("accuracy 500.0 m"))
                val before = output.size()
                val delayed = fix()
                transport.writerExecutor.execute { release.await(5, TimeUnit.SECONDS) }
                assertTrue(LocationRequest.send(requireNotNull(LocationRequest.offer(transport)), delayed))
                delayed.elapsedRealtimeNanos = 0
                release.countDown()
                transport.writerExecutor.submit {}.get(5, TimeUnit.SECONDS)
                assertEquals(before, output.size())
            } else assertEquals(0, output.size())
            val disconnected = requireNotNull(LocationRequest.offer(transport))
            socket.close()
            assertFalse(LocationRequest.send(disconnected, fix()))
        } finally {
            release.countDown()
            transport.stop()
            socket.close()
        }
    }
}
