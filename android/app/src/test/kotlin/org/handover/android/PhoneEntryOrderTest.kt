package org.handover.android

import org.junit.Assert.assertEquals
import org.junit.Test

class PhoneEntryOrderTest {
    @Test fun foldersFirstWithCaseTiesAndExpandingUnicode() {
        val entries = listOf("a", "İ", "A", "i", "z", "i\u0307").map {
            PhoneFileEntry(it, it == "z", null)
        }
        assertEquals(
            listOf("z", "A", "a", "i", "i\u0307", "İ"),
            sortedPhoneEntries(entries).map { it.name },
        )
    }
}
