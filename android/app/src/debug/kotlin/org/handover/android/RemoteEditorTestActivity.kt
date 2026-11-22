package org.handover.android

/** Disposable editor for remote-input instrumentation. Excluded from release APKs. */
class RemoteEditorTestActivity : android.app.Activity() {
    override fun onCreate(state: android.os.Bundle?) {
        super.onCreate(state)
        setContentView(android.widget.EditText(this).apply { id = android.R.id.edit; requestFocus() })
        window.setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE)
    }
}
