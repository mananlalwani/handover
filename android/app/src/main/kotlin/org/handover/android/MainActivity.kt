package org.handover.android

import android.annotation.SuppressLint
import android.content.Intent
import android.content.ComponentName
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Switch
import android.content.BroadcastReceiver
import android.content.IntentFilter
import android.app.AlertDialog
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.provider.Settings
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.view.View
import android.view.MotionEvent
import androidx.core.view.ViewCompat
import java.text.DateFormat
import java.util.Date

// This compact control surface intentionally formats runtime state inline:
// identity, permissions, and transfer metadata are not secrets and are not
// logged or persisted by the activity.
@SuppressLint("SetTextI18n", "InlinedApi", "UnspecifiedRegisterReceiverFlag", "GestureBackNavigation")
class MainActivity : android.app.Activity() {
    private val pickFileRequest = 47
    private val pickSharedFolderRequest = 48
    private lateinit var status: TextView
    private lateinit var statusSubtitle: TextView
    internal val connectionDetails by lazy(LazyThreadSafetyMode.NONE) { bodyText(size = 13f, color = palette.onSurfaceVariant, selectable = true) }
    internal val notificationStatus by lazy(LazyThreadSafetyMode.NONE) { bodyText() }
    internal val mediaStatus by lazy(LazyThreadSafetyMode.NONE) { bodyText() }
    internal val awakeStatus by lazy(LazyThreadSafetyMode.NONE) { bodyText() }
    internal lateinit var awakeSwitch: Switch
    internal lateinit var laptopAudioStatus: TextView
    internal lateinit var laptopAudioDiagnostics: TextView
    internal lateinit var laptopAudioControls: LinearLayout
    internal val laptopAudioProfileButtons = mutableMapOf<String, Button>()
    internal val transferStatus by lazy(LazyThreadSafetyMode.NONE) { LinearLayout(this).apply { orientation = LinearLayout.VERTICAL } }
    internal val capabilitiesStatus by lazy(LazyThreadSafetyMode.NONE) { bodyText() }
    internal lateinit var remoteResult: TextView
    internal val updateStatus by lazy(LazyThreadSafetyMode.NONE) { bodyText() }
    internal var refreshUpdateActions: ((Boolean) -> Unit)? = null
    internal var refreshNotificationAccess: (() -> Unit)? = null
    private lateinit var homeConnect: Button
    internal fun isLaptopAudioControlsReady(): Boolean = ::laptopAudioControls.isInitialized
    internal var pageScroll: ScrollView? = null
    internal val pagePositions = java.util.WeakHashMap<View, Int>()
    internal var reopenNotifications: (() -> Unit)? = null
    internal val pagesByKey = linkedMapOf<String, View>()
    private val pageKeys = java.util.WeakHashMap<View, String>()
    internal lateinit var pageHost: LinearLayout
    internal var homePage: View? = null
    private var restoredPageKey: String? = null
    private var restoredPageScrollY: Int = 0
    private var shownPairCode: String? = null
    private var pairDialog: AlertDialog? = null
    private var testCounter = 1
    private var reconnectPromptShown = false
    private val checkingShare = java.util.concurrent.atomic.AtomicBoolean()
    private var transferFailureToast: android.widget.Toast? = null
    internal var cachedPendingUpdate: PendingUpdate? = null
    internal var pendingUpdateGeneration = 0L
    internal var sharedFolderStatus: TextView? = null
    internal fun refreshSharedFolderStatus() {
        val prefs = getSharedPreferences("handover_native_peers", MODE_PRIVATE)
        sharedFolderStatus?.text = when {
            prefs.getBoolean("shared_storage_all", false) && hasAllPhoneFilesAccess() ->
                "All accessible phone storage is shared with your paired computer. Access is read-only."
            prefs.getBoolean("shared_storage_all", false) ->
                "Allow all-files access in Android settings to share phone storage."
            prefs.contains("shared_folder_tree") -> "A folder is selected. Linux can request files within it."
            else -> "Share phone storage or choose a single folder."
        }
    }

    internal fun shareAllPhoneFiles() {
        if (Build.VERSION.SDK_INT < 30) {
            android.widget.Toast.makeText(this, "All-files access requires Android 11 or newer. You can share a folder instead.", android.widget.Toast.LENGTH_LONG).show()
            return
        }
        val prefs = getSharedPreferences("handover_native_peers", MODE_PRIVATE)
        prefs.edit().putBoolean("shared_storage_all", true).putLong("shared_folder_epoch", prefs.getLong("shared_folder_epoch", 0L) + 1).apply()
        refreshSharedFolderStatus()
        if (hasAllPhoneFilesAccess()) return
        val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:$packageName"))
        try { startActivity(intent) }
        catch (_: android.content.ActivityNotFoundException) {
            try { startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION)) }
            catch (_: android.content.ActivityNotFoundException) {
                android.widget.Toast.makeText(this, "This device does not provide the all-files access settings screen.", android.widget.Toast.LENGTH_LONG).show()
            }
        }
    }

    internal fun chooseSharedFolder() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION), pickSharedFolderRequest)
    }

    internal fun stopSharingFolder() {
        val prefs = getSharedPreferences("handover_native_peers", MODE_PRIVATE)
        val previous = prefs.getString("shared_folder_tree", null)
        prefs.edit().remove("shared_folder_tree").remove("shared_storage_all").putLong("shared_folder_epoch", prefs.getLong("shared_folder_epoch", 0L) + 1).apply()
        refreshSharedFolderStatus()
        previous?.let(::releaseUnusedFolder)
    }

    private fun acceptSharedFolderResult(resultCode: Int, data: Intent?) {
        if (resultCode == RESULT_OK) {
            val uri = data?.data ?: return
            val flags = data.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION
            if (flags == 0 || runCatching { contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }.isFailure) {
                android.widget.Toast.makeText(this, "Could not keep read access to this folder. Choose another folder.", android.widget.Toast.LENGTH_LONG).show()
                return
            }
            val prefs = getSharedPreferences("handover_native_peers", MODE_PRIVATE)
            val previous = prefs.getString("shared_folder_tree", null)
            prefs.edit().putString("shared_folder_tree", uri.toString()).remove("shared_storage_all").putLong("shared_folder_epoch", prefs.getLong("shared_folder_epoch", 0L) + 1).apply()
            refreshSharedFolderStatus()
            previous?.let(::releaseUnusedFolder)
            android.widget.Toast.makeText(this, "Shared folder selected", android.widget.Toast.LENGTH_SHORT).show()
        }
    }
    private var connectionState = "offline"
    private var githubUpdateStatus = "Check GitHub for a signed release APK"
    internal val permissionButtons = mutableListOf<Pair<Button, () -> Boolean>>()


    private fun handleBackNavigation() {
        val home = homePage
        if (home != null && pageHost.childCount > 0 && pageHost.getChildAt(0) !== home) {
            showPage(home)
        } else {
            finish()
        }
    }

    override fun onKeyDown(keyCode: Int, event: android.view.KeyEvent): Boolean {
        if (keyCode == android.view.KeyEvent.KEYCODE_BACK) {
            handleBackNavigation()
            return true
        }
        return super.onKeyDown(keyCode, event)
    }
    private fun permissionLabel(permission: String): String =
        if (CallController.hasPermission(this, permission)) "granted" else "not granted"

    @Volatile private var cachedDeviceId: String? = null
    private val loadingDeviceId = java.util.concurrent.atomic.AtomicBoolean(false)

    internal fun deviceAdminComponent() = ComponentName(this, HandoverDeviceAdminReceiver::class.java)

    internal fun deviceAdminEnabled(): Boolean =
        getSystemService(android.app.admin.DevicePolicyManager::class.java)
            .isAdminActive(deviceAdminComponent())

    private lateinit var screenShortcut: Button
    internal var screenSection: LinearLayout? = null
    private val screenChanged = Runnable {
        val id = RemoteDesktopCapture.currentId()
        screenShortcut.visibility = if (id == null) View.GONE else View.VISIBLE
        screenShortcut.text = if (RemoteDesktopCapture.reviewId() != null) "Review screen sharing request" else "Manage screen sharing"
        refreshScreenSection()
    }
    private lateinit var captureButton: Button
    private lateinit var continueCard: LinearLayout
    private lateinit var readinessCard: LinearLayout
    private lateinit var readinessSummary: TextView
    private val expirePage = Runnable { refreshPage() }

    private fun refreshPage() {
        if (!::continueCard.isInitialized) return
        val capture = PhoneCapture.current(this)
        captureButton.visibility = if (capture == null) View.GONE else View.VISIBLE
        if (capture != null) {
            captureButton.text = capture.label
            captureButton.setOnClickListener { startActivity(PhoneCapture.intent(this, capture)) }
        }
        val page = ContinuePage.current(this)
        if (continueCard.tag == page?.id) return
        continueCard.tag = page?.id
        continueCard.removeCallbacks(expirePage)
        continueCard.removeAllViews()
        continueCard.visibility = if (page == null) View.GONE else View.VISIBLE
        if (page == null) return
        val pdf = page.withoutPageNumber() != null
        continueCard.addView(panel(
            sectionTitle("Continue from Linux · ${page.peer.take(8)}"),
            description("${page.origin}\n${page.title}".trimEnd()),
            actionButton(when {
                pdf -> "Open at requested page"
                page.launch != null -> "Open app"
                page.draft != null -> "Compose email"
                else -> "Open link"
            }) { ContinuePage.open(this, page.id); refreshPage() },
            actionButton("Open without page number") {
                ContinuePage.open(this, page.id, normalDocument = true)
                refreshPage()
            }.apply { if (!pdf) visibility = android.view.View.GONE },
            actionButton("Dismiss") { ContinuePage.dismiss(this, page.id); refreshPage() }
        ))
        continueCard.postDelayed(expirePage, (page.expires - android.os.SystemClock.elapsedRealtime()).coerceAtLeast(1))
    }

    internal fun refreshStatus() {
        refreshPage()
        connectionState = HandoverForegroundService.connectionState()
        val selectedPage = pageKeys[pageHost.getChildAt(0)]
        val desktop = NativeTransport.trustedPeerFingerprint(this)
        val headline = connectionState.replaceFirstChar { it.uppercase() }
        if (status.text != headline) status.text = headline
        statusSubtitle.text = if (desktop == null) "Pair a desktop to get started." else "Your paired desktop reconnects automatically."
        if (selectedPage == "feature:Connection") {
            val peer = desktop ?: "No paired desktop"
            val deviceId = cachedDeviceId
            if (deviceId == null) {
                connectionDetails.text = "Device identity\nLoading…\n\nPaired desktop fingerprint\n$peer"
                if (loadingDeviceId.compareAndSet(false, true)) {
                    Thread({
                        val resolved = runCatching { DeviceIdentityStore(applicationContext).deviceId }.getOrNull()
                        loadingDeviceId.set(false)
                        if (resolved != null) {
                            cachedDeviceId = resolved
                            runOnUiThread { if (!isFinishing && !isDestroyed) refreshStatus() }
                        }
                    }, "handover-identity-load").apply { isDaemon = true }.start()
                }
            } else {
                connectionDetails.text = "Device identity\n$deviceId\n\nPaired desktop fingerprint\n$peer"
            }
        }
        if (selectedPage == "feature:Diagnostics") {
            mediaStatus.text = if (TestMediaSession.isActive()) "Test media: playing" else "Test media: stopped"
        }
        if (selectedPage == "feature:Activity") {
            val listener = if (HandoverNotificationService.isEnabled(this)) "granted" else "not granted"
            val reply = TestNotificationReceiver.lastReply(this)?.let { "\nLast test reply: $it" }.orEmpty()
            notificationStatus.text = "Notification access: $listener$reply"
            awakeStatus.text = "Desktop requested: ${if (HandoverForegroundService.desktopAwakeRequested()) "On" else "Off"}\n" +
                "Phone held awake: ${if (HandoverForegroundService.phoneAwakeHeld()) "On" else "Off"}"
            if (::awakeSwitch.isInitialized) {
                val requested = HandoverForegroundService.desktopAwakeRequested()
                if (awakeSwitch.isChecked != requested) {
                    awakeSwitch.setOnCheckedChangeListener(null)
                    awakeSwitch.isChecked = requested
                    awakeSwitch.setOnCheckedChangeListener { _, enabled ->
                        HandoverForegroundService.requestDesktopAwake(enabled)
                        refreshStatus()
                    }
                }
            }
            refreshTransferHistory()
        }
        if (selectedPage == "feature:Laptop audio") refreshLaptopAudioStatus()
        if (selectedPage == "feature:Permissions") {
            val listener = if (HandoverNotificationService.isEnabled(this)) "granted" else "not granted"
            val notifications = getSystemService(NotificationManager::class.java).areNotificationsEnabled()
            val localNetwork = if (android.os.Build.VERSION.SDK_INT < 37 ||
                checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") == PackageManager.PERMISSION_GRANTED
            ) "granted" else "not granted"
            val battery = getSystemService(PowerManager::class.java)
                .isIgnoringBatteryOptimizations(packageName)
            capabilitiesStatus.text = buildString {
                append("Permissions & capabilities\n\n")
                append("Notification access: $listener\n")
                append("App notifications: ${if (notifications) "granted" else "not granted"}\n")
                append("Local network: $localNetwork\n")
                append("Battery optimization: ${if (battery) "unrestricted" else "optimized"}\n")
                append("All-files permission: ${if (hasAllPhoneFilesAccess()) "granted" else "not granted"}\n")
                append("Media controls: notification access\n")
                append("Call state: ${permissionLabel(android.Manifest.permission.READ_PHONE_STATE)}\n")
                append("Place calls: ${permissionLabel(android.Manifest.permission.CALL_PHONE)}\n")
                append("Answer/end calls: ${permissionLabel(android.Manifest.permission.ANSWER_PHONE_CALLS)}")
                append("\nRemote lock: ${if (deviceAdminEnabled()) "granted" else "not granted"}")
            }
        }
        if (selectedPage == "feature:Updates") {
            val installed = packageManager.getPackageInfo(packageName, 0)
            val build = if (BuildConfig.BUILD_TYPE == "dev") "\nBuilt: ${BuildConfig.BUILD_TIME}" else ""
            fun applyPendingUpdateUi(pending: PendingUpdate?) {
                refreshUpdateActions?.invoke(pending != null)
                updateStatus.text = if (pending == null) {
                    "Installed: ${installed.versionName}$build\nNo verified update ready\n$githubUpdateStatus"
                } else {
                    "Installed: ${installed.versionName}$build\nReady to install: ${pending.versionName.ifEmpty { pending.versionCode.toString() }}\n$githubUpdateStatus"
                }
            }
            applyPendingUpdateUi(cachedPendingUpdate)
            val generation = ++pendingUpdateGeneration
            AppUpdater.pendingAsync(this) { pending ->
                if (isFinishing || isDestroyed || generation != pendingUpdateGeneration) return@pendingAsync
                cachedPendingUpdate = pending
                if (selectedPage == "feature:Updates") applyPendingUpdateUi(pending)
            }
        }
        if (::homeConnect.isInitialized) {
            val reconnect = AppUpdater.reconnectNeeded(this)
            homeConnect.text = when {
                connectionState == "connected" -> "Connection settings"
                desktop == null -> "Pair desktop"
                reconnect -> "Reconnect after update"
                else -> "Connect to desktop"
            }
            if (reconnect) homeConnect.setHandoverStyle(palette.warningContainer, palette.onWarningContainer)
            else homeConnect.setHandoverStyle(palette.primary, palette.onPrimary)
        }
        if (::readinessCard.isInitialized) {
            if (desktop == null) {
                readinessCard.visibility = View.GONE
            } else {
                val missing = mutableListOf<String>()
                if (!HandoverNotificationService.isEnabled(this)) missing += "notification access"
                if (android.os.Build.VERSION.SDK_INT >= 37 &&
                    checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") != PackageManager.PERMISSION_GRANTED
                ) missing += "local network"
                if (!getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(packageName)) {
                    missing += "unrestricted battery"
                }
                if (missing.isEmpty()) {
                    readinessCard.visibility = View.GONE
                } else {
                    readinessSummary.text = "Missing ${missing.joinToString(", ")}."
                    readinessCard.visibility = View.VISIBLE
                }
            }
        }
        if (selectedPage == "feature:Permissions") refreshPermissionButtons()
        if (selectedPage == "feature:Notifications") refreshNotificationAccess?.invoke()
    }

    private fun refreshTransferHistory() {
        val snapshot = TransferHistory.snapshot(this)
        if (transferStatus.tag == snapshot) return
        transferStatus.tag = snapshot
        val existing = (0 until transferStatus.childCount).map { transferStatus.getChildAt(it) }
            .associateBy { it.tag as? TransferRecord }.toMutableMap()
        transferStatus.removeAllViews()
        val transfers = TransferHistory.parse(snapshot)
        if (transfers.isEmpty()) {
            transferStatus.addView(TextView(this).apply {
                text = "No transfers"
                textSize = 14f
                setTextColor(palette.onSurfaceVariant)
            })
            return
        }
        val formatter = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT)
        transfers.forEachIndexed { index, record ->
            val row = existing.remove(record)
            if (row != null) {
                row.setPadding(0, if (index == 0) 0 else dp(12), 0, dp(8))
                transferStatus.addView(row)
                return@forEachIndexed
            }
            val label = record.name.takeUnless { it == record.id }
                ?: "Transfer ${record.id.take(8)}…"
            val timestamp = if (record.timestamp > 0) {
                formatter.format(Date(record.timestamp))
            } else "Time unavailable"
            val details = TextView(this).apply {
                text = "${record.kind.replaceFirstChar { it.uppercase() }} · ${record.status.replaceFirstChar { it.uppercase() }}\n" +
                    "${label.take(120)}\n" +
                    (if (record.status == "failed") "${TransferHistory.failureMessage(record.reason)}\n" else "") + timestamp
                textSize = 14f
                setTextColor(palette.onSurface)
            }
            val open = secondary(Button(this@MainActivity).apply {
                text = "Open"
                isEnabled = record.uri != null
                setOnClickListener {
                    TransferHistory.open(this@MainActivity, record) { opened ->
                        if (!opened && !isFinishing && !isDestroyed) {
                            android.widget.Toast.makeText(this@MainActivity,
                                "This transfer cannot be opened here", android.widget.Toast.LENGTH_LONG).show()
                        }
                    }
                }
            })
            val remove = secondary(Button(this@MainActivity).apply {
                text = "Remove"
                setOnClickListener {
                    TransferHistory.remove(this@MainActivity, record.id)
                    refreshStatus()
                }
            })
            transferStatus.addView(LinearLayout(this).apply {
                tag = record
                orientation = LinearLayout.VERTICAL
                setPadding(0, if (index == 0) 0 else dp(12), 0, dp(8))
                addView(details, LinearLayout.LayoutParams(-1, -2))
                addView(buttonRow(open, remove), LinearLayout.LayoutParams(-1, -2))
            }, LinearLayout.LayoutParams(-1, -2))
        }
    }

    internal fun scanForUpdates() {
        Thread({
            AppUpdater.scanDownloads(applicationContext)
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                refreshStatus()
                android.widget.Toast.makeText(this, "Downloads/Handover scanned", android.widget.Toast.LENGTH_SHORT).show()
            }
        }, "handover-update-scan").apply { isDaemon = true }.start()
    }

    internal fun checkGitHubUpdates(button: Button) {
        if (BuildConfig.BUILD_TYPE == "dev") {
            githubUpdateStatus = if (HandoverForegroundService.requestDevUpdate()) HandoverForegroundService.devUpdateNotice()
                else "Connect Handover Dev to the laptop before checking for builds, or wait for the current request."
            refreshStatus()
            return
        }
        if (!githubUpdateInFlight.compareAndSet(false, true)) {
            githubUpdateStatus = "A GitHub update check is already in progress…"
            refreshStatus()
            return
        }
        button.isEnabled = false
        githubUpdateStatus = "Checking GitHub…"
        refreshStatus()
        val appContext = applicationContext
        Thread({
            val result = try {
                runCatching { GitHubUpdates.checkAndDownload(appContext) }
            } finally {
                githubUpdateInFlight.set(false)
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                button.isEnabled = true
                githubUpdateStatus = result.fold(
                    onSuccess = { outcome -> when (outcome) {
                        GitHubUpdateResult.Current -> "GitHub release is up to date"
                        is GitHubUpdateResult.Ready ->
                            "GitHub APK verified: ${outcome.update.versionName}. Tap Install downloaded update."
                        is GitHubUpdateResult.NoSignedApk ->
                            "Release ${outcome.version} has no signed Android APK"
                        GitHubUpdateResult.RejectedApk ->
                            "APK rejected: package, version, or signing key differs. Older debug builds require a one-time reinstall."
                    } },
                    onFailure = { error -> "GitHub check failed: ${error.message ?: "try again later"}" },
                )
                refreshStatus()
            }
        }, "handover-github-update").apply { isDaemon = true }.start()
    }
    private val pairReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: android.content.Context, intent: Intent) {
            if (intent.action == NativeTransport.ACTION_PAIRED || intent.action == NativeTransport.ACTION_REVOKED) {
                dismissPairDialog()
                refreshStatus()
                return
            }
            if (intent.action == NativeTransport.ACTION_CONNECTION_STATE) {
                connectionState = org.json.JSONObject(
                    intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty(),
                ).optString("state", "offline")
                refreshStatus()
                return
            }
            if (intent.action == TestNotificationReceiver.ACTION_TEST_REPLY_RECEIVED) {
                refreshStatus()
                return
            }
            if (intent.action == NativeTransport.ACTION_SHARE_RECEIVED) {
                refreshStatus()
                return
            }
            if (intent.action == NativeTransport.ACTION_TRANSFER_RESULT) {
                val result = runCatching {
                    org.json.JSONObject(intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty())
                }.getOrNull()
                if (result?.optString("status") == "failed") {
                    transferFailureToast?.cancel()
                    transferFailureToast = android.widget.Toast.makeText(this@MainActivity,
                        "${result.optString("name").take(80)}: ${TransferHistory.failureMessage(result.optString("reason"))}",
                        android.widget.Toast.LENGTH_LONG).also { it.show() }
                }
                refreshStatus()
                return
            }
            if (intent.action == NativeTransport.ACTION_DEV_UPDATE) {
                githubUpdateStatus = HandoverForegroundService.devUpdateNotice()
                refreshStatus()
                return
            }
            if (intent.action == NativeTransport.ACTION_AUDIO_CONTROLS) {
                val payload = runCatching {
                    org.json.JSONObject(intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty())
                }.getOrNull()
                val failure = payload?.optString("failure")?.takeIf { it.isNotBlank() }
                if (failure != null) {
                    val message = when (failure) {
                        "unavailable" -> "Laptop audio routing is unavailable"
                        "unknown_application" -> "That app is no longer available"
                        "unknown_player" -> "That player is no longer available"
                        "invalid_selection" -> "The laptop rejected that routing choice"
                        else -> "The laptop could not apply that routing choice"
                    }
                    android.widget.Toast.makeText(this@MainActivity, message, android.widget.Toast.LENGTH_LONG).show()
                }
                refreshLaptopAudioStatus()
                return
            }
            if (intent.action == HandoverForegroundService.ACTION_SHARE_QUEUE_FAILED) {
                android.widget.Toast.makeText(this@MainActivity,
                    "Share could not be queued. Check the connection, link, file name, and 100 MiB limit.",
                    android.widget.Toast.LENGTH_LONG).show()
                return
            }
            if (intent.action == NativeTransport.ACTION_REMOTE_RESULT) {
                showRemoteResult(intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty())
                return
            }
            if (intent.action != NativeTransport.ACTION_PAIR_REQUEST) return
            val code = org.json.JSONObject(intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty()).optString("code")
            showPairDialog(code)
        }
    }

    private fun showPairDialog(code: String) {
        if (code.isEmpty()) return
        if (shownPairCode == code && pairDialog?.isShowing == true) return
        // Each ceremony derives a fresh code, so a new ceremony replaces the
        // previous dialog instead of stacking prompts.
        shownPairCode = code
        pairDialog?.dismiss()
        pairDialog = AlertDialog.Builder(this).setTitle("Pair Handover device")
            .setMessage("Confirm this code on Linux:\n\n$code")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Pair") { _, _ ->
                startService(Intent(this, HandoverForegroundService::class.java)
                    .setAction(HandoverForegroundService.ACTION_PAIR).putExtra(HandoverForegroundService.EXTRA_CODE, code))
            }.setOnDismissListener { shownPairCode = null; pairDialog = null }.show()
    }

    private fun dismissPairDialog() {
        pairDialog?.dismiss()
        pairDialog = null
        shownPairCode = null
    }

    private fun showRemoteResult(payload: String) {
        if (!::remoteResult.isInitialized) return
        val message = runCatching { org.json.JSONObject(payload) }.getOrNull() ?: return
        remoteResult.text = when (message.optString("type")) {
            "filesystem_entries" -> {
                val path = message.optString("path", ".")
                val entries = message.optJSONArray("entries")
                buildString {
                    append("Listing $path")
                    if (entries == null || entries.length() == 0) {
                        append("\n(empty)")
                    } else {
                        for (index in 0 until entries.length()) {
                            val entry = entries.optJSONObject(index) ?: continue
                            val name = entry.optString("name")
                            if (name.isEmpty()) continue
                            append('\n')
                            append(if (entry.optBoolean("directory")) "dir  " else "file ")
                            append(name)
                        }
                    }
                }
            }
            "filesystem_failure" -> "Directory listing failed"
            "custom_command_list" -> {
                val names = message.optJSONArray("names")
                buildString {
                    append("Allowlisted commands")
                    if (names == null || names.length() == 0) {
                        append("\n(none configured)")
                    } else {
                        for (index in 0 until names.length()) {
                            append('\n')
                            append(names.optString(index))
                        }
                    }
                }
            }
            "custom_command_result" -> {
                val accepted = message.optBoolean("accepted")
                val failure = message.optString("failure").takeIf { it.isNotEmpty() }
                if (accepted) {
                    "Command accepted by laptop"
                } else {
                    "Command rejected${failure?.let { " ($it)" } ?: ""}"
                }
            }
            else -> "Remote result received"
        }
    }

    /** Harmless local notification exercising the native post/update/remove
     * path. It carries a genuine RemoteInput reply action so the desktop
     * inline-reply path has something real to target. */
    internal fun postTestNotification(updated: Boolean) {
        if (android.os.Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
            android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), POST_NOTIFICATIONS_REQUEST)
        }
        TestNotifications.post(this, updated, testCounter++)
    }

    private val audioStatusListener = Runnable { refreshLaptopAudioStatus() }

    override fun onStart() {
        super.onStart()
        RemoteDesktopCapture.listeners.add(screenChanged)
        HandoverForegroundService.audioStatusListeners.add(audioStatusListener)
        HandoverForegroundService.setUiVisible(true)
        val filter = IntentFilter().apply {
            addAction(NativeTransport.ACTION_PAIR_REQUEST)
            addAction(NativeTransport.ACTION_PAIRED)
            addAction(NativeTransport.ACTION_REVOKED)
            addAction(NativeTransport.ACTION_CONNECTION_STATE)
            addAction(TestNotificationReceiver.ACTION_TEST_REPLY_RECEIVED)
            addAction(NativeTransport.ACTION_SHARE_RECEIVED)
            addAction(NativeTransport.ACTION_TRANSFER_RESULT)
            addAction(NativeTransport.ACTION_DEV_UPDATE)
            addAction(NativeTransport.ACTION_AUDIO_CONTROLS)
            addAction(HandoverForegroundService.ACTION_SHARE_QUEUE_FAILED)
            addAction(NativeTransport.ACTION_REMOTE_RESULT)
        }
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            registerReceiver(pairReceiver, filter, RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("DEPRECATION")
            registerReceiver(pairReceiver, filter)
        }
        // onResume refreshes the visible page immediately after onStart.
        Thread({
            val found = AppUpdater.scanDownloads(applicationContext, automatic = true)
            if (found != null) {
                runOnUiThread { if (!isFinishing && !isDestroyed) refreshStatus() }
            }
        }, "handover-update-scan").apply { isDaemon = true }.start()
        NativeTransport.pendingPairingCode(this)?.let(::showPairDialog)
        if (AppUpdater.reconnectNeeded(this) && NativeTransport.trustedPeerFingerprint(this) != null && !reconnectPromptShown) {
            reconnectPromptShown = true
            AlertDialog.Builder(this).setTitle("Reconnect Handover")
                .setMessage("The update was installed successfully. Reconnect to your already-paired Linux desktop now?")
                .setPositiveButton("Reconnect") { _, _ -> startHandoverConnection() }
                .setNegativeButton("Later", null)
                .show()
        }
    }

    override fun onResume() {
        super.onResume()
        screenChanged.run()
        refreshSharedFolderStatus()
        refreshStatus()
        HandoverForegroundService.refreshCallsIfRunning()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == LOCAL_NETWORK_REQUEST && grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED) startHandoverConnection()
        if (requestCode == CALL_PERMISSIONS_REQUEST) {
            refreshStatus()
            HandoverForegroundService.refreshCallsIfRunning()
            if (permissions.any { !CallController.hasPermission(this, it) }) {
                AlertDialog.Builder(this).setTitle("Call permissions not granted")
                    .setMessage("Review the permission status above. If Android no longer shows a prompt, enable Phone access in app settings.")
                    .setPositiveButton("App settings") { _, _ ->
                        startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                            .setData(Uri.parse("package:$packageName")))
                    }.setNegativeButton("Close", null).show()
            }
        }
    }

    override fun onStop() {
        HandoverForegroundService.setUiVisible(false)
        transferFailureToast?.cancel()
        RemoteDesktopCapture.listeners.remove(screenChanged)
        HandoverForegroundService.audioStatusListeners.remove(audioStatusListener)
        unregisterReceiver(pairReceiver)
        super.onStop()
    }

    override fun onDestroy() {
        if (::continueCard.isInitialized) continueCard.removeCallbacks(expirePage)
        dismissPairDialog()
        super.onDestroy()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        applyHandoverTheme()
        super.onCreate(savedInstanceState)
        restoredPageKey = savedInstanceState?.getString(STATE_PAGE_KEY)
        restoredPageScrollY = savedInstanceState?.getInt(STATE_PAGE_SCROLL_Y) ?: 0
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
            ) { handleBackNavigation() }
        }
        if (savedInstanceState == null) handleShareIntent(intent) { uri ->
            android.os.Build.VERSION.SDK_INT >= 35 && initialCaller.checkContentUriPermission(
                uri, Intent.FLAG_GRANT_READ_URI_PERMISSION,
            ) == PackageManager.PERMISSION_GRANTED
        }
        if (android.os.Build.VERSION.SDK_INT < 37 || checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") == PackageManager.PERMISSION_GRANTED) {
            HandoverForegroundService.startIfPaired(this)
        }
        status = bodyText(size = 20f, color = palette.onSurface).apply {
            setTypeface(typeface, Typeface.BOLD)
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        statusSubtitle = bodyText(color = palette.onSurfaceVariant)
        homeConnect = actionButton("Connect / Pair desktop", primary = true) { startHandoverConnection() }

        homeConnect.setOnClickListener {
            if (NativeTransport.trustedPeerFingerprint(this) == null) {
                startActivity(Intent(this, PairingActivity::class.java))
            } else {
                openFeature("Connection")
                if (connectionState != "connected") startHandoverConnection()
            }
        }
        val home = run {
            android.os.Trace.beginSection("Handover.home")
            try { buildHomePage() } finally { android.os.Trace.endSection() }
        }
        homePage = home
        registerPage("home", home)
        pageHost = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            isFocusableInTouchMode = true
            setPadding(dp(20), dp(20), dp(20), dp(32))
        }
        if (restoredPageKey == "feature:Notifications") openNotificationForwarding()
        val requestedFeature = if (savedInstanceState == null) intent.getStringExtra(EXTRA_OPEN_FEATURE) else null
        val initialPage = requestedFeature?.let(::feature)
            ?: restoredPageKey?.let { pagesByKey[it] ?: feature(it.removePrefix("feature:")) }
            ?: home
        if (initialPage !== home && restoredPageScrollY > 0) {
            pagePositions[initialPage] = restoredPageScrollY
        }
        showPage(initialPage)
        setupWindowAndInsets(savedInstanceState)
    }

    // Feature pages register themselves under the same key used for state restoration.
    private fun feature(title: String): View? = pagesByKey["feature:$title"] ?: when (title) {
        "Connection" -> buildConnectionPage()
        "Permissions" -> buildPermissionsPage()
        "Activity" -> buildActivityPage()
        "Presentation remote" -> buildPresentationPage()
        "Diagnostics" -> buildDiagnosticsPage()
        "Updates" -> buildUpdatesPage()
        "Remote desktop" -> buildRemoteInputPage()
        "Files & commands" -> buildRemoteDesktopPage()
        "Laptop audio" -> buildLaptopAudioPage()
        "System volume" -> buildVolumePage()
        "Phone screen" -> buildPhoneScreenPage()
        "Phone apps" -> buildPhoneAppsPage()
        "Contacts" -> buildContactsPage()
        "Phone sharing" -> buildPhoneSharingCategoryPage()
        "Control your laptop" -> buildLaptopControlCategoryPage()
        "Settings" -> buildSettingsCategoryPage()
        else -> null
    }

    private fun buildPhoneSharingCategoryPage(): View = featurePage(
        "Phone sharing",
        "Share notifications, screen, camera, files and contacts with Linux.",
        navigationGroup(
            "Sharing tools",
            menuButton("Notifications", "Choose which apps notify your laptop") { openNotificationForwarding() },
            menuButton("Contacts", "Share contacts with your desktop") { openFeature("Contacts") },
            menuButton("Phone screen", "Share your screen with Linux and set up remote control or keyboard input") { openFeature("Phone screen") },
            menuButton("Phone apps", "Choose whether Linux can browse your apps") { openFeature("Phone apps") },
            menuButton("Photo import", "Automatically copy a folder to Linux") { photoImportDialog() },
            menuButton("Phone microphone", "Use this phone as a microphone on Linux") { startActivity(Intent(this, MicrophoneActivity::class.java)) },
            menuButton("Phone webcam", "Share the rear camera and optional microphone with Linux") { startActivity(Intent(this, WebcamActivity::class.java)) },
            menuButton("Send to guest", "Send one file without pairing, over Wi-Fi or a temporary hotspot") { startActivity(Intent(this, GuestActivity::class.java)) },
            menuButton("Activity", "Recent transfers and connection activity") { openFeature("Activity") },
        ),
    )

    private fun buildLaptopControlCategoryPage(): View = featurePage(
        "Control your laptop",
        "Remote desktop, presentation controls, audio and system commands.",
        navigationGroup(
            "Laptop controls",
            menuButton("Remote desktop", "Screen, mouse and keyboard") { openFeature("Remote desktop") },
            menuButton("Presentation", "Slides and pointer") { openFeature("Presentation remote") },
            menuButton("Files, power & commands", "Share phone storage, browse laptop files or run commands") { openFeature("Files & commands") },
            menuButton("Laptop audio", "Playback and streaming") { openFeature("Laptop audio") },
            menuButton("System volume", "Audio output level") { openFeature("System volume") },
            menuButton("Desk mode", "Landscape stand view with clock and quick controls") { startActivity(Intent(this, DeskModeActivity::class.java)) },
        ),
    )

    private fun buildSettingsCategoryPage(): View = featurePage(
        "Settings",
        "Connection, permissions, appearance and diagnostics.",
        navigationGroup(
            "App settings",
            menuButton("Appearance", "Theme: ${HandoverThemeMode.load(this).label}") { showThemePicker() },
            menuButton("Connection", "Pairing and network settings") { openFeature("Connection") },
            menuButton("Permissions", "Manage calls, clipboard sync and remote lock") { openFeature("Permissions") },
            menuButton("Updates", "App version and downloads") { openFeature("Updates") },
            menuButton("Diagnostics", "Notification and media test tools") { openFeature("Diagnostics") },
        ),
    )

    private fun openFeature(title: String) {
        showPage(requireNotNull(feature(title)))
        if (title == "Phone screen") refreshScreenSection()
        if (title == "Files & commands") refreshSharedFolderStatus()
        refreshStatus()
    }

    private fun buildHomePage(): View = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        addView(TextView(this@MainActivity).apply {
            text = getString(R.string.app_name)
            ViewCompat.setAccessibilityHeading(this, true)
            textSize = 34f
            setTextColor(palette.onSurface)
            setTypeface(typeface, Typeface.BOLD)
        })
        addView(TextView(this@MainActivity).apply {
            text = "Your phone, available on Linux"
            textSize = 16f
            setTextColor(palette.onSurfaceVariant)
            setPadding(0, dp(2), 0, dp(16))
        })
        screenShortcut = actionButton("Phone screen", primary = true) {
            val id = RemoteDesktopCapture.reviewId()
            if (id != null) startActivity(RemoteDesktopCapture.reviewIntent(this@MainActivity, id))
            else openFeature("Phone screen")
        }.apply { visibility = View.GONE }
        addView(screenShortcut, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(12) })
        continueCard = LinearLayout(this@MainActivity).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
        }
        addView(continueCard, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(12) })
        captureButton = actionButton("Capture") {}.apply { visibility = View.GONE }
        addView(captureButton, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(12) })
        addView(panel(sectionTitle("Status"), status, statusSubtitle, homeConnect), LinearLayout.LayoutParams(-1, -2))
        readinessSummary = description("")
        readinessCard = panel(
            sectionTitle("Finish setup"),
            readinessSummary,
            actionButton("Review permissions") { openFeature("Permissions") },
        ).apply { visibility = View.GONE }
        addView(readinessCard, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
        val quickRow1 = buttonRow(
            quickTile("Send files", "Pick files to share", primary = true) {
                if (!canSendToDesktop()) return@quickTile
                startActivityForResult(DesktopShare.filePickerIntent(), pickFileRequest)
            },
            quickTile("Clipboard", "Send copied text") {
                HandoverForegroundService.sendClipboard()
            },
        )
        val quickRow2 = buttonRow(
            quickTile("Laptop audio", "Stream PC sound") {
                openFeature("Laptop audio")
            },
            quickTile("Remote desktop", "Screen & touchpad") {
                openFeature("Remote desktop")
            },
        )
        addView(quickRow1, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
        addView(quickRow2, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) })
        val search = android.widget.SearchView(this@MainActivity).apply {
            setIconifiedByDefault(false)
            queryHint = "Search tools and settings"
            minimumHeight = dp(48)
            isSubmitButtonEnabled = false
        }
        addView(LinearLayout(this@MainActivity).apply {
            background = cardBackground()
            addView(search, LinearLayout.LayoutParams(-1, -2))
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
        val categories = navigationGroup(
            "Tools & settings",
            menuButton("Phone sharing", "Notifications, screen, camera, apps and files") { openFeature("Phone sharing") },
            menuButton("Control your laptop", "Remote desktop, presentation, audio and volume") { openFeature("Control your laptop") },
            menuButton("Settings", "Connection, permissions, appearance and updates") { openFeature("Settings") },
        )
        addView(categories)
        val searchResults = LinearLayout(this@MainActivity).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
        }
        addView(searchResults)
        val groups = mutableListOf<LinearLayout>()
        fun ensureSearchGroups() {
            if (groups.isNotEmpty()) return
            val all = listOf(
                navigationGroup("Phone sharing",
                    menuButton("Notifications", "Choose which apps notify your laptop") { openNotificationForwarding() },
                    menuButton("Contacts", "Share contacts with your desktop") { openFeature("Contacts") },
                    menuButton("Phone screen", "Share your screen with Linux and set up remote control or keyboard input") { openFeature("Phone screen") },
                    menuButton("Phone apps", "Choose whether Linux can browse your apps") { openFeature("Phone apps") },
                    menuButton("Photo import", "Automatically copy a folder to Linux") { photoImportDialog() },
                    menuButton("Phone microphone", "Use this phone as a microphone on Linux") { startActivity(Intent(this@MainActivity, MicrophoneActivity::class.java)) },
                    menuButton("Phone webcam", "Share the rear camera and optional microphone with Linux") { startActivity(Intent(this@MainActivity, WebcamActivity::class.java)) },
                    menuButton("Send to guest", "Send one file without pairing, over Wi-Fi or a temporary hotspot") { startActivity(Intent(this@MainActivity, GuestActivity::class.java)) },
                    menuButton("Activity", "Recent transfers and connection activity") { openFeature("Activity") },
                ),
                navigationGroup("Control your laptop",
                    menuButton("Remote desktop", "Screen, mouse and keyboard") { openFeature("Remote desktop") },
                    menuButton("Presentation", "Slides and pointer") { openFeature("Presentation remote") },
                    menuButton("Files, power & commands", "Share phone storage, browse laptop files or run commands") { openFeature("Files & commands") },
                    menuButton("Laptop audio", "Playback and streaming") { openFeature("Laptop audio") },
                    menuButton("System volume", "Audio output level") { openFeature("System volume") },
                    menuButton("Desk mode", "Landscape stand view with clock and quick controls") { startActivity(Intent(this@MainActivity, DeskModeActivity::class.java)) },
                ),
                navigationGroup("Settings",
                    menuButton("Appearance", "Theme: ${HandoverThemeMode.load(this@MainActivity).label}") { showThemePicker() },
                    menuButton("Connection", "Pairing and network settings") { openFeature("Connection") },
                    menuButton("Permissions", "Manage calls, clipboard sync and remote lock") { openFeature("Permissions") },
                    menuButton("Updates", "App version and downloads") { openFeature("Updates") },
                    menuButton("Diagnostics", "Notification and media test tools") { openFeature("Diagnostics") },
                ),
            )
            all.forEach {
                groups.add(it)
                searchResults.addView(it)
            }
        }
        val empty = description("No matching tools. Try camera, files or permissions.").apply {
            visibility = View.GONE
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        addView(empty)
        search.setOnQueryTextListener(object : android.widget.SearchView.OnQueryTextListener {
            override fun onQueryTextSubmit(query: String): Boolean {
                search.clearFocus()
                return true
            }
            override fun onQueryTextChange(query: String): Boolean {
                val trimmed = query.trim()
                if (trimmed.isEmpty()) {
                    categories.visibility = View.VISIBLE
                    searchResults.visibility = View.GONE
                    empty.visibility = View.GONE
                    return true
                }
                ensureSearchGroups()
                categories.visibility = View.GONE
                searchResults.visibility = View.VISIBLE
                groups.forEach { it.filterTools(trimmed) }
                empty.visibility = if (groups.any { it.visibility == View.VISIBLE }) View.GONE else View.VISIBLE
                return true
            }
        })
    }

    private fun showThemePicker() {
        val modes = HandoverThemeMode.entries
        val current = HandoverThemeMode.load(this)
        val selected = modes.indexOf(current).coerceAtLeast(0)
        val labels = modes.map { it.label }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle("Appearance")
            .setSingleChoiceItems(labels, selected) { dialog, which ->
                val chosen = modes[which]
                if (chosen != current) {
                    HandoverThemeMode.save(this, chosen)
                    dialog.dismiss()
                    recreate()
                } else {
                    dialog.dismiss()
                }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun setupWindowAndInsets(savedInstanceState: Bundle?) {
        pageScroll = installPage(pageHost)
        if (savedInstanceState != null) {
            pageScroll?.post { pageScroll?.scrollTo(0, restoredPageScrollY) }
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        val activePage = if (::pageHost.isInitialized && pageHost.childCount > 0) pageHost.getChildAt(0) else null
        outState.putString(STATE_PAGE_KEY, activePage?.let(pageKeys::get) ?: "home")
        outState.putInt(STATE_PAGE_SCROLL_Y, pageScroll?.scrollY ?: 0)
        super.onSaveInstanceState(outState)
    }

    internal fun registerPage(key: String, page: View) {
        pageKeys[page] = key
        pagesByKey[key] = page
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        if (intent != null) handleShareIntent(intent) { uri ->
            android.os.Build.VERSION.SDK_INT >= 35 && currentCaller.checkContentUriPermission(
                uri, Intent.FLAG_GRANT_READ_URI_PERMISSION,
            ) == PackageManager.PERMISSION_GRANTED
        }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == PICK_PHOTOS_FOLDER) { acceptPhotoFolder(resultCode, data); return }
        if (requestCode == pickSharedFolderRequest) { acceptSharedFolderResult(resultCode, data); return }
        if (requestCode != pickFileRequest || resultCode != RESULT_OK) return
        val share = DesktopShare.fromPickerResult(data)
        if (share == null) {
            android.widget.Toast.makeText(this,
                "Choose between 1 and ${DesktopShare.MAX_FILES} readable files to send.",
                android.widget.Toast.LENGTH_LONG).show()
            return
        }
        confirmShare(share)
    }

    private fun canSendToDesktop(): Boolean {
        val paired = NativeTransport.trustedPeerFingerprint(this) != null
        if (paired && HandoverForegroundService.connectionState() == "connected") return true
        android.widget.Toast.makeText(this,
            if (paired) "Connect to the desktop before sending" else "Pair a desktop before sending",
            android.widget.Toast.LENGTH_LONG).show()
        return false
    }

    private fun confirmShare(share: DesktopShare) {
        if (!canSendToDesktop()) return
        val target = NativeTransport.trustedPeerFingerprint(this) ?: return
        when (share) {
            is DesktopShare.Url -> showShareConfirmation(share, target, emptyList(), share.value)
            is DesktopShare.Files -> {
                if (!checkingShare.compareAndSet(false, true)) return
                Thread({
                    val names = runCatching {
                        share.uris.map { NativeTransport.shareDisplayName(contentResolver, it) ?: error("Invalid name") }
                    }.getOrNull()
                    runOnUiThread {
                        checkingShare.set(false)
                        if (isFinishing || isDestroyed) return@runOnUiThread
                        if (names == null) {
                            android.widget.Toast.makeText(this, "Could not read the selected file names.",
                                android.widget.Toast.LENGTH_LONG).show()
                        } else {
                            showShareConfirmation(share, target, names, names.joinToString("\n"))
                        }
                    }
                }, "handover-share-confirmation").start()
            }
        }
    }

    private fun showShareConfirmation(share: DesktopShare, target: String, names: List<String>, items: String) {
        AlertDialog.Builder(this)
            .setTitle(if (share is DesktopShare.Files && share.uris.size > 1) {
                "Send ${share.uris.size} files to desktop?"
            } else getString(R.string.send_to_pc))
            .setMessage("Send to paired desktop ${target.take(8)}?\n\n$items")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Send") { _, _ ->
                if (!canSendToDesktop()) return@setPositiveButton
                if (NativeTransport.trustedPeerFingerprint(this) != target) {
                    android.widget.Toast.makeText(this,
                        "Paired desktop changed. Share again to confirm the destination.",
                        android.widget.Toast.LENGTH_LONG).show()
                    return@setPositiveButton
                }
                share.serviceIntents(this, target, names).forEach(::startForegroundService)
            }.show()
    }

    private fun handleShareIntent(intent: Intent, callerCanRead: (Uri) -> Boolean) {
        if (intent.action != Intent.ACTION_SEND && intent.action != Intent.ACTION_SEND_MULTIPLE) return
        val share = DesktopShare.fromIntent(intent)
        val refusal = when {
            share == null -> "Share a web link or up to 32 files. Each file must be no larger than 100 MiB."
            share is DesktopShare.Files && !share.uris.all { runCatching { callerCanRead(it) }.getOrDefault(false) } ->
                "Handover could not verify that this app can access the files. Choose them in Handover instead."
            else -> null
        }
        if (refusal != null) {
            android.widget.Toast.makeText(this, refusal, android.widget.Toast.LENGTH_LONG).show()
            return
        }
        confirmShare(requireNotNull(share))
    }

    internal fun bodyText(
        content: String = "",
        size: Float = 14f,
        color: Int = palette.onSurfaceVariant,
        selectable: Boolean = false,
    ): TextView = TextView(this).apply {
        if (content.isNotEmpty()) text = content
        textSize = size
        setTextColor(color)
        if (selectable) setTextIsSelectable(true)
    }

    internal fun actionButton(label: String, primary: Boolean = false, onClick: (Button) -> Unit): Button {
        val button = Button(this).apply {
            text = label
            setOnClickListener { onClick(this) }
        }
        return if (primary) primary(button) else secondary(button)
    }

    internal fun toast(message: String, long: Boolean = false) {
        android.widget.Toast.makeText(
            this,
            message,
            if (long) android.widget.Toast.LENGTH_LONG else android.widget.Toast.LENGTH_SHORT,
        ).show()
    }

    companion object {
        private val githubUpdateInFlight = java.util.concurrent.atomic.AtomicBoolean(false)
        private const val STATE_PAGE_KEY = "main.selected_page"
        private const val STATE_PAGE_SCROLL_Y = "main.page_scroll_y"
        internal const val LOCAL_NETWORK_REQUEST = 42
        internal const val POST_NOTIFICATIONS_REQUEST = 43
        internal const val CALL_PERMISSIONS_REQUEST = 45
        internal const val EXTRA_OPEN_FEATURE = "org.handover.android.OPEN_FEATURE"
        internal const val CONTACTS_PERMISSION_REQUEST = 46
    }
}
