package org.handover.android

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.EOFException
import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class TransferStreamsTest {
    @Test fun leavesTheNextControlFrameUnread() {
        val input = ByteArrayInputStream(byteArrayOf(1, 2, 3, 10, 20))
        val output = ByteArrayOutputStream()
        copyTransferBytes(input, output, 3, "interrupted") {}
        assertArrayEquals(byteArrayOf(1, 2, 3), output.toByteArray())
        assertArrayEquals(byteArrayOf(10, 20), input.readBytes())
    }

    @Test fun shortAndZeroReadsStillCheckEveryRead() {
        var first = true
        val input = object : ByteArrayInputStream(byteArrayOf(1, 2, 3)) {
            override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
                if (first) { first = false; return 0 }
                return super.read(buffer, offset, minOf(length, 2))
            }
        }
        val output = ByteArrayOutputStream()
        var checks = 0
        copyTransferBytes(input, output, 3, "interrupted") { checks++ }
        assertEquals(3, checks)
        assertArrayEquals(byteArrayOf(1, 2, 3), output.toByteArray())
    }

    @Test fun truncatedInputKeepsItsFailureCategory() {
        val error = assertThrows(EOFException::class.java) {
            copyTransferBytes(ByteArrayInputStream(byteArrayOf(1)), ByteArrayOutputStream(), 2,
                "interrupted clipboard transfer") {}
        }
        assertEquals("interrupted clipboard transfer", error.message)
    }

    @Test fun expiredDeadlineStopsBeforeConsumingPayload() {
        val input = ByteArrayInputStream(byteArrayOf(1, 2, 3))
        val output = ByteArrayOutputStream()
        assertThrows(IOException::class.java) {
            copyTransferBytes(input, output, 3, "interrupted") { throw IOException("deadline") }
        }
        assertEquals(3, input.available())
        assertEquals(0, output.size())
    }

    @Test fun emptyPayloadDoesNotReadOrCheckDeadline() {
        val input = ByteArrayInputStream(byteArrayOf(10, 20))
        copyTransferBytes(input, ByteArrayOutputStream(), 0, "interrupted") { error("unexpected read") }
        assertEquals(2, input.available())
    }
}
