package org.handover.android

import org.junit.Assert.*
import org.junit.Test

class PhotoReceiptTest {
    @Test fun manualScanFindsSameSizeEditsWithoutReadingFilesOnEveryNotification() {
        fun digest(body: String) = photoDigest(body.byteInputStream(), 3) { true }
        val version = "3:123"
        val receipt = "$version:${digest("one")}"
        assertTrue(photoUnchanged(receipt, version, false) { error("unexpected read") })
        assertTrue(photoUnchanged(receipt, version, true) { digest("one") })
        assertFalse(photoUnchanged(receipt, version, true) { digest("two") })
        assertFalse(photoUnchanged(receipt, "3:124", false) { error("unexpected read") })
        assertFalse(photoUnchanged(version, version, true) { error("no prior hash") })
        assertNull(digest("ab"))
        assertNull(photoDigest("one".byteInputStream(), 3) { false })
    }
}
