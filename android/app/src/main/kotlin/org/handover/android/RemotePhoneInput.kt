package org.handover.android

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Path
import android.os.Handler
import android.os.Looper
import android.view.accessibility.AccessibilityEvent
import org.json.JSONObject

/** Explicitly enabled by the user in Android settings; each capture still needs its own grant. */
class RemotePhoneInputService : AccessibilityService() {
    companion object {
        @Volatile internal var active: RemotePhoneInputService? = null
            private set
    }
    private var busy = false
    override fun onServiceConnected() { active = this }
    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit
    override fun onInterrupt() { revoke() }
    override fun onDestroy() { revoke(); super.onDestroy() }
    private fun revoke() {
        if (active === this) active = null
        RemoteDesktopCapture.currentId()?.let { RemoteDesktopCapture.revokeInput(it); RemoteDesktopCapture.cancel(it) }
    }
    internal fun apply(id: String, command: PhoneInputCommand) {
        if (active !== this || !RemoteDesktopCapture.inputAllowed(id) ||
            getSystemService(android.app.KeyguardManager::class.java).isKeyguardLocked) return
        when (command) {
            is PhoneInputCommand.Navigation -> performGlobalAction(when (command.action) {
                "back" -> GLOBAL_ACTION_BACK
                "home" -> GLOBAL_ACTION_HOME
                else -> GLOBAL_ACTION_RECENTS
            })
            is PhoneInputCommand.Touch -> {
                // Never queue gestures that could execute after the session has ended.
                if (busy) return
                val metrics = resources.displayMetrics
                val path = Path().apply {
                    moveTo(command.x * (metrics.widthPixels - 1), command.y * (metrics.heightPixels - 1))
                    if (command.endX != null && command.endY != null)
                        lineTo(command.endX * (metrics.widthPixels - 1), command.endY * (metrics.heightPixels - 1))
                }
                val gesture = GestureDescription.Builder().addStroke(
                    GestureDescription.StrokeDescription(path, 0, command.duration.toLong())).build()
                busy = true
                if (!dispatchGesture(gesture, object : GestureResultCallback() {
                    override fun onCompleted(gestureDescription: GestureDescription) { busy = false }
                    override fun onCancelled(gestureDescription: GestureDescription) { busy = false }
                }, null)) busy = false
            }
        }
    }
}

internal sealed class PhoneInputCommand {
    data class Navigation(val action: String) : PhoneInputCommand()
    data class Touch(val x: Float, val y: Float, val endX: Float?, val endY: Float?, val duration: Int) : PhoneInputCommand()
    companion object {
        fun parse(bytes: ByteArray): PhoneInputCommand? {
            if (bytes.size !in 1..1024) return null
            return runCatching {
                val value = JSONObject(bytes.toString(Charsets.UTF_8))
                when (val action = value.getString("action")) {
                    "back", "home", "recents" -> Navigation(action)
                    "tap", "swipe" -> {
                        fun coordinate(key: String): Float {
                            val number = value.getDouble(key)
                            require(number.isFinite() && number in 0.0..1.0)
                            return number.toFloat()
                        }
                        val swipe = action == "swipe"
                        val duration = if (swipe) value.getInt("duration_ms") else 50
                        require(duration in 50..1000)
                        Touch(coordinate("x"), coordinate("y"), if (swipe) coordinate("end_x") else null,
                            if (swipe) coordinate("end_y") else null, duration)
                    }
                    else -> null
                }
            }.getOrNull()
        }
    }
}

internal object RemotePhoneInput {
    private val main = Handler(Looper.getMainLooper())
    private val pending = java.util.concurrent.atomic.AtomicBoolean(false)
    fun receive(id: String, bytes: ByteArray) {
        if (!RemoteDesktopCapture.inputAllowed(id)) return
        val command = PhoneInputCommand.parse(bytes) ?: return
        if (!pending.compareAndSet(false, true)) return
        if (!main.post {
            pending.set(false)
            RemotePhoneInputService.active?.apply(id, command)
        }) pending.set(false)
    }
}
