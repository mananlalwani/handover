package org.handover.android

import android.inputmethodservice.InputMethodService
import android.os.SystemClock
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.Button

/** User-selected Android IME. Never reads text from the focused editor. */
class RemoteKeyboard : InputMethodService() {
    companion object {
        @Volatile
        private var active: RemoteKeyboard? = null

        internal fun available(): Boolean = active?.currentInputConnection != null

        internal fun apply(command: PhoneInputCommand): Boolean {
            val keyboard = active ?: return false
            val connection = keyboard.currentInputConnection ?: return false
            return when (command) {
                is PhoneInputCommand.Text -> connection.commitText(command.text, 1)
                is PhoneInputCommand.Key -> {
                    val code = when (command.key) {
                        "space" -> KeyEvent.KEYCODE_SPACE
                        "enter" -> KeyEvent.KEYCODE_ENTER
                        "backspace" -> KeyEvent.KEYCODE_DEL
                        "delete" -> KeyEvent.KEYCODE_FORWARD_DEL
                        "tab" -> KeyEvent.KEYCODE_TAB
                        "escape" -> KeyEvent.KEYCODE_ESCAPE
                        "left" -> KeyEvent.KEYCODE_DPAD_LEFT
                        "right" -> KeyEvent.KEYCODE_DPAD_RIGHT
                        "up" -> KeyEvent.KEYCODE_DPAD_UP
                        "down" -> KeyEvent.KEYCODE_DPAD_DOWN
                        "home" -> KeyEvent.KEYCODE_MOVE_HOME
                        "end" -> KeyEvent.KEYCODE_MOVE_END
                        else -> KeyEvent.KEYCODE_A + (command.key[0] - 'a')
                    }
                    val meta = (if (command.ctrl) KeyEvent.META_CTRL_ON else 0) or
                        (if (command.alt) KeyEvent.META_ALT_ON else 0) or
                        (if (command.shift) KeyEvent.META_SHIFT_ON else 0)
                    val now = SystemClock.uptimeMillis()
                    val down = connection.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta))
                    val up = connection.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, meta))
                    down && up
                }
                else -> false
            }
        }
    }

    override fun onStartInput(info: EditorInfo?, restarting: Boolean) {
        super.onStartInput(info, restarting)
        active = this
    }

    override fun onFinishInput() {
        if (active === this) active = null
        super.onFinishInput()
    }

    override fun onDestroy() {
        if (active === this) active = null
        super.onDestroy()
    }

    override fun onCreateInputView(): View = Button(this).apply {
        text = getString(R.string.remote_keyboard_label) + " · Switch keyboard"
        setOnClickListener { getSystemService(InputMethodManager::class.java).showInputMethodPicker() }
    }
}
