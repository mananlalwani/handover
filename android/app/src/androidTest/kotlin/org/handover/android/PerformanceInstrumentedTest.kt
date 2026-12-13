package org.handover.android

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class PerformanceInstrumentedTest {
    @Test fun noEndpointWaitsWithoutHoldingCpuAndStopsOnSignal() {
        val transport = NativeTransport(ApplicationProvider.getApplicationContext<Context>())
        transport.running = true
        val worker = Thread { transport.connectionLoop() }
        try {
            worker.start()
            val deadline = android.os.SystemClock.elapsedRealtime() + 5000
            while (worker.state != Thread.State.WAITING && android.os.SystemClock.elapsedRealtime() < deadline) {
                Thread.sleep(10)
            }
            assertEquals(Thread.State.WAITING, worker.state)
            assertNull(transport.connectionWakeLock)
        } finally {
            transport.stop()
            worker.join(5000)
            if (worker.isAlive) worker.interrupt()
        }
        assertFalse(worker.isAlive)
    }

    @Test fun contactChunksPreserveEscapedUtf8AcrossIndexWidths() {
        val items = List(4096) { JSONObject().put("id", it).put("name", "🌱\"/\n".repeat(24)) }
        val chunks = requireNotNull(buildContactChunks("generation", items))
        assertTrue(chunks.size > 10)
        var next = 0
        chunks.forEachIndexed { index, chunk ->
            assertTrue(chunk.toString().toByteArray(Charsets.UTF_8).size <= NativeTransport.CONTACTS_BUDGET_BYTES)
            assertEquals(index, chunk.getInt("index"))
            assertEquals(index == chunks.lastIndex, chunk.getBoolean("done"))
            val entries = chunk.getJSONArray("contacts")
            for (i in 0 until entries.length()) assertEquals(next++, entries.getJSONObject(i).getInt("id"))
        }
        assertEquals(items.size, next)
        assertTrue(buildContactChunks("empty", emptyList())!!.single().getBoolean("done"))
        assertNull(buildContactChunks("large", listOf(JSONObject().put("name", "x".repeat(65536)))))
    }

    @Test fun connectionLeaseEndsOnStopAndCannotBeReacquired() {
        val transport = NativeTransport(ApplicationProvider.getApplicationContext<Context>())
        try {
            transport.running = true
            transport.holdConnectionWakeLock(setup = true)
            val setup = requireNotNull(transport.connectionWakeLock)
            assertTrue(setup.isHeld)
            transport.holdConnectionWakeLock()
            assertFalse(setup.isHeld)
            assertTrue(transport.connectionWakeLock!!.isHeld)
        } finally {
            transport.stop()
        }
        transport.holdConnectionWakeLock()
        assertNull(transport.connectionWakeLock)
    }
}
