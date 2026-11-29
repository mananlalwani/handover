package org.handover.android

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ReceivedDownloadQuotaTest {
    private val fullReserve = ReceivedDownloadQuotaPolicy.FREE_SPACE_RESERVE_BYTES

    @Test fun reservationBoundsAggregateEntriesAndBytes() {
        assertTrue(ReceivedDownloadQuotaPolicy.canReserve(usage(127, 0), 0, 0, 1, fullReserve + 1))
        assertFalse(ReceivedDownloadQuotaPolicy.canReserve(usage(128, 0), 0, 0, 0, fullReserve))
        assertTrue(
            ReceivedDownloadQuotaPolicy.canReserve(
                usage(0, ReceivedDownloadQuotaPolicy.MAX_BYTES - 1), 0, 0, 1, fullReserve + 1,
            ),
        )
        assertFalse(
            ReceivedDownloadQuotaPolicy.canReserve(
                usage(0, ReceivedDownloadQuotaPolicy.MAX_BYTES), 0, 0, 1, fullReserve + 1,
            ),
        )
    }

    @Test fun reservationsAndFreeSpaceAreIncluded() {
        assertTrue(ReceivedDownloadQuotaPolicy.canReserve(usage(2, 100), 1, 20, 30, fullReserve + 50))
        assertFalse(ReceivedDownloadQuotaPolicy.canReserve(usage(2, 100), 1, 20, 31, fullReserve + 50))
        assertFalse(ReceivedDownloadQuotaPolicy.canReserve(usage(0, 0), 0, 0, 0, fullReserve - 1))
        assertFalse(ReceivedDownloadQuotaPolicy.canReserve(usage(0, 0), 0, 0, -1, Long.MAX_VALUE))
    }

    private fun usage(entries: Int, bytes: Long) = ReceivedDownloadQuota.Usage(entries, bytes)
}
