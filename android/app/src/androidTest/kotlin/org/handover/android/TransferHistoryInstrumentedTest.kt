package org.handover.android

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

@RunWith(AndroidJUnit4::class)
class TransferHistoryInstrumentedTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    private fun isolatedHistory(test: () -> Unit) {
        val prefs = context.getSharedPreferences("handover_transfers", Context.MODE_PRIVATE)
        val previous = prefs.getString("records", null)
        try {
            TransferHistory.clear(context)
            test()
        } finally {
            prefs.edit().apply {
                if (previous == null) remove("records") else putString("records", previous)
            }.commit()
        }
    }

    @Test fun fullBatchKeepsEveryConcurrentResultAndReason() = isolatedHistory {
        val workers = Executors.newFixedThreadPool(4)
        val start = CountDownLatch(1)
        try {
            val tasks = (0 until 32).map { index -> workers.submit {
                start.await()
                val id = "file-$index"
                TransferHistory.recordResult(context, id, "accepted", "file", "$id.txt", null)
                TransferHistory.recordResult(context, id, if (index % 2 == 0) "failed" else "completed",
                    "file", "$id.txt", null, if (index % 2 == 0) "size_limit" else null)
                TransferHistory.recordResult(context, id, "accepted", "file", "$id.txt", null)
            } }
            start.countDown()
            tasks.forEach { it.get(10, TimeUnit.SECONDS) }
            val records = TransferHistory.read(context)
            assertEquals(32, records.size)
            (0 until 32).forEach { index ->
                val record = records.single { it.id == "file-$index" }
                assertEquals(if (index % 2 == 0) "failed" else "completed", record.status)
                assertEquals(if (index % 2 == 0) "size_limit" else null, record.reason)
            }
        } finally { start.countDown(); workers.shutdownNow() }
    }

    @Test fun legacyRowsRemainReadableAndUnknownReasonsAreNotPersisted() = isolatedHistory {
        val legacy = JSONObject().put("id", "legacy").put("kind", "file").put("name", "old.txt")
            .put("status", "completed").put("timestamp", 1)
        val prefs = context.getSharedPreferences("handover_transfers", Context.MODE_PRIVATE)
        prefs.edit().putString("records", JSONArray().put(legacy).toString()).commit()
        assertNull(TransferHistory.read(context).single().reason)
        TransferHistory.recordResult(context, "failed", "failed", "file", "file.txt", null, "private provider message")
        assertNull(TransferHistory.read(context).first().reason)
        assertFalse(prefs.getString("records", "")!!.contains("private provider message"))
        assertEquals("Transfer failed. No further details were provided.", TransferHistory.failureMessage(null))
    }
}
