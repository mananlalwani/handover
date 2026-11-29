package org.handover.android

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.app.KeyguardManager
import android.graphics.Path
import android.hardware.display.DisplayManager
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.view.Display
import android.view.accessibility.AccessibilityEvent
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

/** Explicitly enabled by the user in Android settings; each capture still needs its own grant. */
class RemotePhoneInputService : AccessibilityService() {
    companion object {
        @Volatile
        internal var active: RemotePhoneInputService? = null
            private set
    }

    private var busy = false

    override fun onServiceConnected() {
        active = this
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit

    override fun onInterrupt() {
        revoke()
    }

    override fun onDestroy() {
        revoke()
        super.onDestroy()
    }

    private fun revoke() {
        if (active === this) active = null
        RemoteDesktopCapture.currentId()?.let {
            RemoteDesktopCapture.revokeInput(it)
            RemoteDesktopCapture.cancel(it)
        }
    }

    internal fun apply(id: String, command: PhoneInputCommand) {
        if (
            active !== this ||
            !RemoteDesktopCapture.inputAllowed(id) ||
            getSystemService(KeyguardManager::class.java).isKeyguardLocked
        ) {
            return
        }
        when (command) {
            is PhoneInputCommand.Text, is PhoneInputCommand.Key -> {
                RemoteKeyboard.apply(command)
            }
            is PhoneInputCommand.Pinch -> {
                if (busy) return
                val metrics = DisplayMetrics()
                @Suppress("DEPRECATION")
                getSystemService(DisplayManager::class.java)
                    .getDisplay(Display.DEFAULT_DISPLAY)
                    ?.getRealMetrics(metrics)
                if (metrics.widthPixels <= 0 || metrics.heightPixels <= 0) return
                val x = command.x * (metrics.widthPixels - 1)
                val y = command.y * (metrics.heightPixels - 1)
                val available = minOf(x, y, metrics.widthPixels - 1 - x, metrics.heightPixels - 1 - y)
                if (available < 4f) return
                val radius = available / maxOf(2f, 2f * command.scale)
                val builder = GestureDescription.Builder()
                for (direction in listOf(-1f, 1f)) {
                    val path = Path().apply {
                        moveTo(x + direction * radius, y)
                        lineTo(x + direction * radius * command.scale, y)
                    }
                    builder.addStroke(GestureDescription.StrokeDescription(path, 0, 300))
                }
                dispatch(builder.build())
            }
            is PhoneInputCommand.Navigation -> performGlobalAction(
                when (command.action) {
                    "back" -> GLOBAL_ACTION_BACK
                    "home" -> GLOBAL_ACTION_HOME
                    else -> GLOBAL_ACTION_RECENTS
                },
            )
            is PhoneInputCommand.Touch -> {
                // Never queue gestures that could execute after the session has ended.
                if (busy) return
                val metrics = DisplayMetrics()
                @Suppress("DEPRECATION")
                getSystemService(DisplayManager::class.java)
                    .getDisplay(Display.DEFAULT_DISPLAY)
                    ?.getRealMetrics(metrics)
                if (metrics.widthPixels <= 0 || metrics.heightPixels <= 0) return
                val path = Path().apply {
                    moveTo(command.x * (metrics.widthPixels - 1), command.y * (metrics.heightPixels - 1))
                    if (command.endX != null && command.endY != null) {
                        lineTo(
                            command.endX * (metrics.widthPixels - 1),
                            command.endY * (metrics.heightPixels - 1),
                        )
                    }
                }
                val builder = GestureDescription.Builder()
                if (command.fingers == 1) {
                    builder.addStroke(
                        GestureDescription.StrokeDescription(path, 0, command.duration.toLong()),
                    )
                } else {
                    val endX = requireNotNull(command.endX)
                    val endY = requireNotNull(command.endY)
                    val room = minOf(command.x, 1f - command.x, endX, 1f - endX) *
                        (metrics.widthPixels - 1)
                    val offset = minOf(20f, room)
                    if (offset < 2f) return
                    for (direction in listOf(-1f, 1f)) {
                        val finger = Path().apply {
                            moveTo(
                                command.x * (metrics.widthPixels - 1) + offset * direction,
                                command.y * (metrics.heightPixels - 1),
                            )
                            lineTo(
                                endX * (metrics.widthPixels - 1) + offset * direction,
                                endY * (metrics.heightPixels - 1),
                            )
                        }
                        builder.addStroke(
                            GestureDescription.StrokeDescription(finger, 0, command.duration.toLong()),
                        )
                    }
                }
                dispatch(builder.build())
            }
        }
    }

    private fun dispatch(gesture: GestureDescription) {
        busy = true
        val started = dispatchGesture(
            gesture,
            object : GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription) {
                    busy = false
                }

                override fun onCancelled(gestureDescription: GestureDescription) {
                    busy = false
                }
            },
            null,
        )
        if (!started) busy = false
    }
}

internal sealed class PhoneInputCommand {
    data class Text(val text: String) : PhoneInputCommand()
    data class Key(val key: String, val ctrl: Boolean, val alt: Boolean, val shift: Boolean) :
        PhoneInputCommand()
    data class Pinch(val x: Float, val y: Float, val scale: Float) : PhoneInputCommand()
    data class Navigation(val action: String) : PhoneInputCommand()
    data class Touch(
        val x: Float,
        val y: Float,
        val endX: Float?,
        val endY: Float?,
        val duration: Int,
        val fingers: Int = 1,
    ) : PhoneInputCommand()

    companion object {
        fun parse(bytes: ByteArray): PhoneInputCommand? {
            if (bytes.size !in 1..4096) return null
            return runCatching {
                val value = JSONObject(bytes.toString(Charsets.UTF_8))
                fun coordinate(key: String): Float {
                    val number = value.getDouble(key)
                    require(number.isFinite() && number in 0.0..1.0)
                    return number.toFloat()
                }
                when (val action = value.getString("action")) {
                    "text" -> {
                        val text = value.getString("text")
                        require(text.toByteArray(Charsets.UTF_8).size in 1..512 && !text.contains('\u0000'))
                        Text(text)
                    }
                    "key" -> {
                        val key = value.getString("key")
                        require(
                            key in setOf(
                                "enter",
                                "backspace",
                                "delete",
                                "tab",
                                "escape",
                                "left",
                                "right",
                                "up",
                                "down",
                                "home",
                                "end",
                                "space",
                            ) || (key.length == 1 && key[0] in 'a'..'z'),
                        )
                        Key(
                            key,
                            value.optBoolean("ctrl"),
                            value.optBoolean("alt"),
                            value.optBoolean("shift"),
                        )
                    }
                    "pinch" -> {
                        val scale = value.getDouble("scale")
                        require(scale.isFinite() && scale in 0.5..2.0)
                        Pinch(coordinate("x"), coordinate("y"), scale.toFloat())
                    }
                    "back", "home", "recents" -> Navigation(action)
                    "tap", "swipe", "long_press", "two_finger_swipe" -> {
                        val swipe = action in setOf("swipe", "two_finger_swipe")
                        val duration = if (swipe || action == "long_press") {
                            value.getInt("duration_ms")
                        } else {
                            50
                        }
                        require(duration in 50..1000)
                        Touch(
                            coordinate("x"),
                            coordinate("y"),
                            if (swipe) coordinate("end_x") else null,
                            if (swipe) coordinate("end_y") else null,
                            duration,
                            if (action == "two_finger_swipe") 2 else 1,
                        )
                    }
                    else -> null
                }
            }.getOrNull()
        }
    }
}

internal object RemotePhoneInput {
    private val main = Handler(Looper.getMainLooper())
    private val pending = AtomicBoolean(false)

    fun receive(id: String, bytes: ByteArray) {
        if (!RemoteDesktopCapture.inputAllowed(id)) return
        val command = PhoneInputCommand.parse(bytes) ?: return
        if (!pending.compareAndSet(false, true)) return
        val posted = main.post {
            pending.set(false)
            RemotePhoneInputService.active?.apply(id, command)
        }
        if (!posted) pending.set(false)
    }
}
