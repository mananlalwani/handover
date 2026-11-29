package org.handover.android

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class JsonNestingTest {
    private fun check(text: String) = NativeTransport.jsonNestingWithin(text.toByteArray())

    @Test
    fun bounds_nesting_without_counting_quoted_brackets() {
        assertTrue(check("""{"value":"[{\\\"deep\\\"}]"}"""))
        assertTrue(check("[".repeat(64) + "]".repeat(64)))
        assertFalse(check("[".repeat(65) + "]".repeat(65)))
        assertFalse(check("{\"unterminated\":\""))
        assertFalse(check("}"))
    }
}
