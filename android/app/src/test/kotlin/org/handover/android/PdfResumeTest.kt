package org.handover.android

import org.junit.Assert.*
import org.junit.Test

class PdfResumeTest {
    @Test fun fallbackOnlyRemovesTheRequestedPosition() {
        val document = "https://example.org/a%20b.pdf?query=x%26y"
        val page = ContinuePage.Page("id", "peer", "$document#page=7", "https://example.org", "PDF · page 7", 1)
        assertEquals(document, page.withoutPageNumber())
        assertEquals("$document#zoom=90&search=a%26b",
            page.copy(url = "$document#page=7&zoom=90&search=a%26b").withoutPageNumber())
        assertNull(page.copy(title = "Chapter seven").withoutPageNumber())
        assertNull(page.copy(url = "$document#page=8").withoutPageNumber())
        assertNull(page.copy(url = document).withoutPageNumber())
    }
}
