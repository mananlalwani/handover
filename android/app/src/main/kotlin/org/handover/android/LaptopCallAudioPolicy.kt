package org.handover.android

/** An explicit exception for the current phone call, never a permanent focus bypass. */
internal class LaptopCallAudioPolicy {
    private var callActive = false
    private var callOverride = false

    @Synchronized fun setCallActive(active: Boolean) {
        callActive = active
        if (!active) callOverride = false
    }

    @Synchronized fun setOverride(enabled: Boolean): Boolean {
        if (enabled && !callActive) return false
        callOverride = enabled
        return true
    }

    @Synchronized fun mayPlay(focusHeld: Boolean): Boolean = focusHeld || (callActive && callOverride)
}
