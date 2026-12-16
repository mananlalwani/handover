package org.handover.android

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.view.View
import android.widget.Switch

@SuppressLint("SetTextI18n")
internal fun MainActivity.buildConnectionPage(): View {
    val start = actionButton("Enable Handover connection", primary = true) { startHandoverConnection() }
    val revoke = actionButton("Unpair this desktop") {
        AlertDialog.Builder(this)
            .setTitle("Unpair this desktop?")
            .setMessage("You’ll need to pair the desktop again to use Handover with it.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Unpair") { _, _ ->
                startService(Intent(this, HandoverForegroundService::class.java)
                    .setAction(HandoverForegroundService.ACTION_REVOKE))
            }
            .show()
    }
    val address = styledEditText("Laptop IP or MagicDNS name").apply {
        inputType = android.text.InputType.TYPE_CLASS_TEXT
        setSingleLine(true)
    }
    val manualConnect = actionButton("Connect to address") {
        val target = address.text.toString().trim()
        if (target.isEmpty()) {
            address.error = "Enter a laptop IP or MagicDNS name"
            address.requestFocus()
            return@actionButton
        }
        val service = Intent(this, HandoverForegroundService::class.java)
            .setAction(HandoverForegroundService.ACTION_CONNECT)
            .putExtra(HandoverForegroundService.EXTRA_ADDRESS, target)
        startForegroundService(service)
    }
    return featurePage(
        "Connection",
        "1. Start the connection below. 2. If discovery cannot find your laptop, enter its IP address or MagicDNS name. The port is optional. 3. Compare the pairing code on both screens and approve on each device.",
        panel(sectionTitle("Handover service"), start),
        panel(sectionTitle("Manual connection"), address, manualConnect),
        panel(sectionTitle("Pairing details"), connectionDetails, revoke),
    )
}

@SuppressLint("InlinedApi")
internal fun MainActivity.openNotificationAccessSettings() {
    val component = ComponentName(this, HandoverNotificationService::class.java)
    val detail = Intent(Settings.ACTION_NOTIFICATION_LISTENER_DETAIL_SETTINGS)
        .putExtra(Settings.EXTRA_NOTIFICATION_LISTENER_COMPONENT_NAME, component.flattenToString())
    runCatching { startActivity(detail) }.getOrElse {
        startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
    }
}

@SuppressLint("SetTextI18n", "InlinedApi")
internal fun MainActivity.buildPermissionsPage(): View {
    val notificationAccess = actionButton("Enable notification access") {
        openNotificationAccessSettings()
    }
    val appNotificationAccess = actionButton("Enable app notifications") {
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), MainActivity.POST_NOTIFICATIONS_REQUEST)
        } else {
            startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
        }
    }
    val localNetworkAccess = actionButton("Enable local network") {
        if (Build.VERSION.SDK_INT >= 37) {
            requestPermissions(arrayOf("android.permission.ACCESS_LOCAL_NETWORK"), MainActivity.LOCAL_NETWORK_REQUEST)
        }
    }
    val batteryAccess = actionButton("Review battery optimization") {
        startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
    }
    val backgroundAccess = actionButton("Review background data and app access") {
        startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
            .setData(Uri.parse("package:$packageName")))
    }
    val callAccess = actionButton("Enable call controls") {
        val missing = arrayOf(
            android.Manifest.permission.READ_PHONE_STATE,
            android.Manifest.permission.CALL_PHONE,
            android.Manifest.permission.ANSWER_PHONE_CALLS,
        ).filterNot { CallController.hasPermission(this, it) }
        if (missing.isEmpty()) {
            refreshStatus()
            toast("All call permissions are already granted", long = true)
            HandoverForegroundService.refreshCallsIfRunning()
        } else {
            requestPermissions(missing.toTypedArray(), MainActivity.CALL_PERMISSIONS_REQUEST)
        }
    }
    val deviceAdminAccess = actionButton("Enable remote lock") {
        if (deviceAdminEnabled()) {
            refreshStatus()
            return@actionButton
        }
        startActivity(Intent(android.app.admin.DevicePolicyManager.ACTION_ADD_DEVICE_ADMIN)
            .putExtra(android.app.admin.DevicePolicyManager.EXTRA_DEVICE_ADMIN, deviceAdminComponent())
            .putExtra(android.app.admin.DevicePolicyManager.EXTRA_ADD_EXPLANATION,
                "Handover uses this permission only to lock the phone from a trusted paired desktop."))
    }
    permissionButtons += notificationAccess to {
        HandoverNotificationService.isEnabled(this)
    }
    permissionButtons += appNotificationAccess to {
        getSystemService(NotificationManager::class.java).areNotificationsEnabled()
    }
    permissionButtons += callAccess to {
        listOf(
            android.Manifest.permission.READ_PHONE_STATE,
            android.Manifest.permission.CALL_PHONE,
            android.Manifest.permission.ANSWER_PHONE_CALLS,
        ).all {
            CallController.hasPermission(this, it)
        }
    }
    permissionButtons += deviceAdminAccess to { deviceAdminEnabled() }
    permissionButtons += localNetworkAccess to {
        Build.VERSION.SDK_INT < 37 ||
            checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") == PackageManager.PERMISSION_GRANTED
    }
    permissionButtons += batteryAccess to {
        getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(packageName)
    }
    refreshPermissionButtons()

    val permissionDetails = panel(sectionTitle("Current access"), capabilitiesStatus).apply {
        visibility = View.GONE
    }
    return featurePage(
        "Permissions", "Enable only the capabilities you want Handover to provide.",
        panel(sectionTitle("Notifications"), notificationAccess, appNotificationAccess,
            actionButton("Choose apps to forward") { openNotificationForwarding() },
            actionButton("Connection notification settings") {
                startActivity(HandoverForegroundService.connectionNotificationSettings(this))
            },
            description("This notification also shows laptop audio controls. Turning it off hides those controls.")),
        panel(sectionTitle("Calls"), callAccess),
        panel(sectionTitle("Device actions"), deviceAdminAccess),
        panel(sectionTitle("Connectivity & background"), localNetworkAccess,
            batteryAccess, backgroundAccess),
        panel(sectionTitle("Clipboard"), Switch(this).apply {
            text = "Send clipboard changes while Handover is visible"
            isChecked = HandoverForegroundService.clipboardSyncEnabled()
            setOnCheckedChangeListener { _, enabled -> HandoverForegroundService.setClipboardSync(enabled) }
        }, bodyText("For manual background sends, add the Handover 'Send clipboard' tile from the Quick Settings tile editor.")),
        panel(sectionTitle("Advanced automatic clipboard sync"),
            bodyText("Android blocks background clipboard access. This optional workaround reads only ClipboardService log events for Handover, then opens a transient 1x1 activity for one clipboard read. It requires an ADB READ_LOGS grant."),
            Switch(this).apply {
                text = "Background reads via transient activity (needs display permission and ADB READ_LOGS grant)"
                isChecked = HandoverForegroundService.overlayAssistEnabled()
                setOnCheckedChangeListener { _, enabled ->
                    if (enabled && !HandoverForegroundService.overlayPermissionGranted()) {
                        toast("Allow display over other apps first", long = true)
                        isChecked = false
                        return@setOnCheckedChangeListener
                    }
                    HandoverForegroundService.setOverlayAssist(enabled)
                }
            },
            actionButton("Allow display over other apps") {
                startActivity(Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                    Uri.parse("package:$packageName")))
            }),
        actionButton("Show permission details") { button ->
            val show = permissionDetails.visibility != View.VISIBLE
            permissionDetails.visibility = if (show) View.VISIBLE else View.GONE
            button.text = if (show) "Hide permission details" else "Show permission details"
        },
        permissionDetails,
    )
}

@SuppressLint("SetTextI18n")
internal fun MainActivity.buildActivityPage(): View = featurePage(
    "Activity", "Current phone-side Handover activity.",
    panel(sectionTitle("Notifications"), notificationStatus),
    panel(sectionTitle("Stay awake"), awakeStatus, Switch(this).apply {
        text = "Ask the desktop to stay awake"
        isChecked = HandoverForegroundService.desktopAwakeRequested()
        setOnCheckedChangeListener { _, enabled ->
            HandoverForegroundService.requestDesktopAwake(enabled)
            refreshStatus()
        }
    }.also { awakeSwitch = it }),
    panel(sectionTitle("Recent transfers"), transferStatus,
        actionButton("Clear all") {
            AlertDialog.Builder(this)
                .setTitle("Clear transfer history?")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Clear all") { _, _ ->
                    TransferHistory.clear(this)
                    refreshStatus()
                }
                .show()
        }),
)

internal fun MainActivity.buildDiagnosticsPage(): View = featurePage(
    "Diagnostics", "Local test tools. These do not contact anyone.",
    panel(
        sectionTitle("Notification test"),
        actionButton("Post test notification") { postTestNotification(false) },
        actionButton("Update test notification") { postTestNotification(true) },
        actionButton("Remove test notification") { TestNotifications.remove(this) },
    ),
    panel(
        sectionTitle("Media test"),
        mediaStatus,
        actionButton("Start test media") { TestMediaSession.start(this); refreshStatus() },
        actionButton("Stop test media") { TestMediaSession.stop(); refreshStatus() },
    ),
)

internal fun MainActivity.buildUpdatesPage(): View {
    val installUpdate = actionButton("Install downloaded update", primary = true) { button ->
        button.isEnabled = false
        AppUpdater.pendingAsync(this) { update ->
            if (isFinishing || isDestroyed) return@pendingAsync
            cachedPendingUpdate = update
            refreshUpdateActions?.invoke(update != null)
            if (update == null) toast("No verified update is ready", long = true)
            else AppUpdater.requestInstall(this, update)
        }
    }
    val scanUpdates = actionButton("Scan received APKs") { scanForUpdates() }
    val checkGitHub = actionButton(
        if (BuildConfig.BUILD_TYPE == "dev") "Get latest Dev build from laptop" else "Check GitHub releases",
    ) { button -> checkGitHubUpdates(button) }
    refreshUpdateActions = { hasPendingUpdate ->
        installUpdate.isEnabled = hasPendingUpdate
        if (hasPendingUpdate) {
            installUpdate.setHandoverStyle(palette.primary, palette.onPrimary)
            checkGitHub.setHandoverStyle(palette.secondaryContainer, palette.onSecondaryContainer)
        } else {
            installUpdate.setHandoverStyle(palette.secondaryContainer, palette.onSecondaryContainer)
            checkGitHub.setHandoverStyle(palette.primary, palette.onPrimary)
        }
    }
    refreshUpdateActions?.invoke(cachedPendingUpdate != null)
    val generation = ++pendingUpdateGeneration
    AppUpdater.pendingAsync(this) { pending ->
        if (isFinishing || isDestroyed || generation != pendingUpdateGeneration) return@pendingAsync
        cachedPendingUpdate = pending
        refreshUpdateActions?.invoke(pending != null)
    }
    return featurePage(
        "Updates",
        if (BuildConfig.BUILD_TYPE == "dev") "Pull a Dev build from your paired laptop. No release or ADB connection is needed after initial setup."
        else "Download a signed GitHub release or install an APK received from your desktop.",
        panel(sectionTitle("App version"), updateStatus, checkGitHub, scanUpdates, installUpdate),
        panel(sectionTitle("Security"), bodyText("Only a newer Handover APK signed by the same certificate is accepted. Android always asks before installing it.")),
    )
}

internal fun MainActivity.buildVolumePage(): View = featurePage(
    "System volume", "Control the default Linux audio output.",
    panel(sectionTitle("Volume"), buttonRow(
        actionButton("− 5%") { HandoverForegroundService.volume("down") },
        actionButton("+ 5%") { HandoverForegroundService.volume("up") },
        actionButton("Mute") { HandoverForegroundService.volume("toggle_mute") },
    )),
)

internal fun MainActivity.buildContactsPage(): View = featurePage(
    "Contacts", "Send a fresh, on-demand contacts snapshot to Linux.",
    panel(sectionTitle("Privacy"),
        bodyText("Contacts are read only when you request a sync and are not retained in phone-side history."),
        actionButton("Allow contacts access") {
            requestPermissions(arrayOf(android.Manifest.permission.READ_CONTACTS), MainActivity.CONTACTS_PERMISSION_REQUEST)
        },
        actionButton("Sync contacts now") {
            if (checkSelfPermission(android.Manifest.permission.READ_CONTACTS) == PackageManager.PERMISSION_GRANTED) {
                if (HandoverForegroundService.connectionState() == "connected") {
                    HandoverForegroundService.syncContacts()
                    toast("Contacts sync requested")
                } else {
                    toast("Connect to your laptop first")
                }
            } else {
                requestPermissions(arrayOf(android.Manifest.permission.READ_CONTACTS), MainActivity.CONTACTS_PERMISSION_REQUEST)
            }
        },
        actionButton("Export provider diagnostic") { button ->
            button.isEnabled = false
            Thread({
                val uri = ContactsDump.export(applicationContext)
                runOnUiThread {
                    button.isEnabled = true
                    if (isFinishing || isDestroyed) return@runOnUiThread
                    if (uri == null) {
                        toast("Could not export contact provider data", long = true)
                    } else {
                        startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).apply {
                            type = "application/json"
                            putExtra(Intent.EXTRA_STREAM, uri)
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        }, "Share contact provider diagnostic"))
                    }
                }
            }, "handover-contacts-dump").apply { isDaemon = true }.start()
        }),
)
