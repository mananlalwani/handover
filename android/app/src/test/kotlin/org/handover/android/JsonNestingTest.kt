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
        assertFalse(check("{]"))
    }

    @Test
    fun platform_extensions_cannot_hide_nested_containers() {
        val nested = "[".repeat(10_000) + "0" + "]".repeat(10_000)
        assertFalse(check("""{'a':'"','nested':$nested,'z':'"'}"""))
        assertFalse(check("""{/* " */ "nested":$nested /* " */}"""))
        assertFalse(check("""{a":0,"nested":$nested,z":0}"""))
        assertFalse(check("""{"value":unquoted}"""))
        assertFalse(check("""{"value":0x10}"""))
        assertFalse(check("""{"value":'single quotes'}"""))
    }

    @Test
    fun strict_json_strings_and_literals_keep_their_wire_values() {
        assertTrue(check("""{"text":"single ' quotes / and # are text","unicode":"\u0022[]","escape":"\\\"","values":[true,false,null,-1.25e+10,0]}"""))
        assertFalse(check("""{"text":"\x22"}"""))
        assertFalse(check("""{"text":"\u00zz"}"""))
        assertFalse(check("{\"text\":\"raw\nnewline\"}"))
    }
}
