package org.handover.android

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LaptopCallAudioPolicyTest {
    @Test fun focusLossPausesUntilUserOptsInDuringCall() {
        val policy = LaptopCallAudioPolicy()
        assertTrue(policy.mayPlay(true))
        assertFalse(policy.setOverride(true))
        policy.setCallActive(true)
        assertFalse(policy.mayPlay(false))
        assertTrue(policy.setOverride(true))
        assertTrue(policy.mayPlay(false))
        policy.setOverride(false)
        assertFalse(policy.mayPlay(false))
    }

    @Test fun overrideEndsWithCallAndDoesNotCarryToNextCall() {
        val policy = LaptopCallAudioPolicy()
        policy.setCallActive(true)
        policy.setOverride(true)
        policy.setCallActive(false)
        assertFalse(policy.mayPlay(false))
        assertTrue(policy.mayPlay(true))
        policy.setCallActive(true)
        assertFalse(policy.mayPlay(false))
    }
}
