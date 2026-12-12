package org.handover.android

import android.app.AlertDialog
import android.app.AutomaticZenRule
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.service.notification.Condition
import android.widget.Toast

@android.annotation.TargetApi(35)
internal class PhoneFocus(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val condition = Uri.parse("condition://${context.packageName}/focus")
    private val activity = ComponentName(context, MainActivity::class.java)

    fun rule() = manager.automaticZenRules.entries.singleOrNull {
        it.value.conditionId == condition && it.value.configurationActivity == activity
    }

    fun set(active: Boolean) {
        check(manager.isNotificationPolicyAccessGranted)
        val existing = rule()
        if (existing == null && !active) return
        check(existing?.value?.isEnabled != false)
        val id = existing?.key ?: manager.addAutomaticZenRule(
            AutomaticZenRule.Builder("Handover Focus", condition)
                .setConfigurationActivity(activity)
                .setInterruptionFilter(NotificationManager.INTERRUPTION_FILTER_PRIORITY)
                .setEnabled(true).build()
        )
        val state = if (active) Condition.STATE_TRUE else Condition.STATE_FALSE
        manager.setAutomaticZenRuleState(id, Condition(condition, "Handover Focus", state))
    }
}

internal fun MainActivity.phoneFocusDialog() {
    fun settings(action: String) {
        runCatching { startActivity(Intent(action)) }.onFailure {
            Toast.makeText(this, "Open Do Not Disturb in Android settings", Toast.LENGTH_LONG).show()
        }
    }
    val manager = getSystemService(NotificationManager::class.java)
    if (Build.VERSION.SDK_INT < 35) {
        settings("android.settings.ZEN_MODE_SETTINGS")
        return
    }
    val dialog = AlertDialog.Builder(this).setTitle("Phone Focus").setNegativeButton("Cancel", null)
    if (!manager.isNotificationPolicyAccessGranted) {
        dialog.setMessage("Allow Do Not Disturb access, then return here to use Handover’s priority-only rule.")
            .setPositiveButton("Review access") { _, _ -> settings(Settings.ACTION_NOTIFICATION_POLICY_ACCESS_SETTINGS) }
            .show()
        return
    }
    val focus = PhoneFocus(this)
    val rule = runCatching { focus.rule() }.getOrElse {
        Toast.makeText(this, "Rule unavailable", Toast.LENGTH_LONG).show()
        return
    }
    val state = when {
        rule == null -> "No rule created"
        !rule.value.isEnabled -> "Disabled in Android settings"
        else -> when (runCatching { manager.getAutomaticZenRuleState(rule.key) }.getOrNull()) {
            Condition.STATE_TRUE -> "Active"
            Condition.STATE_FALSE -> "Inactive"
            else -> "Unknown"
        }
    }
    fun change(active: Boolean) {
        val result = runCatching { focus.set(active) }
        Toast.makeText(this, if (result.isSuccess) "Change requested. Check Phone Focus for status."
            else "Could not update the rule", Toast.LENGTH_LONG).show()
    }
    dialog.setMessage("Handover rule · $state\n\nAllows priority interruptions. Other Android rules and overrides still apply.")
    if (rule?.value?.isEnabled == false) {
        dialog.setPositiveButton("Android settings") { _, _ -> settings("android.settings.ZEN_MODE_SETTINGS") }
    } else {
        dialog.setPositiveButton("Start") { _, _ -> change(true) }
        if (rule != null) dialog.setNeutralButton("Stop") { _, _ -> change(false) }
    }
    dialog.show()
}
