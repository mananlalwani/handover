package org.handover.android

import org.junit.Assert.*
import org.junit.Test

class PhoneInputCommandTest {
    private fun parse(json: String) = PhoneInputCommand.parse(json.toByteArray())
    @Test fun acceptsBoundedTouchAndNavigation() {
        assertEquals(PhoneInputCommand.Navigation("back"), parse("""{"action":"back"}"""))
        assertEquals(PhoneInputCommand.Touch(0f, 1f, null, null, 50), parse("""{"action":"tap","x":0,"y":1}"""))
        assertNotNull(parse("""{"action":"swipe","x":0,"y":0,"end_x":1,"end_y":1,"duration_ms":500}"""))
    }
    @Test fun rejectsUnboundedMalformedAndUnknownActions() {
        for (value in listOf("{}", "garbage", """{"action":"type","text":"private"}""",
            """{"action":"tap","x":-1,"y":0}""", """{"action":"tap","x":1.01,"y":0}""",
            """{"action":"swipe","x":0,"y":0,"end_x":1,"end_y":1,"duration_ms":1001}""")) assertNull(parse(value))
        assertNull(PhoneInputCommand.parse(ByteArray(1025)))
    }
}
