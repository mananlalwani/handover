package org.handover.android

import android.app.Activity
import android.app.AlertDialog
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.RippleDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.journeyapps.barcodescanner.ScanOptions
import org.json.JSONObject

/** The normal onboarding path, shared by Stable and Dev. */
class PairingActivity : Activity() {
    private val statePendingQr = "pairing.pending_qr"
    private val stateConnecting = "pairing.connecting"
    private lateinit var status: TextView
    private lateinit var devices: LinearLayout
    private lateinit var progress: ProgressBar
    private var lastNearby: List<NearbyDesktop>? = null
    private var connecting = false
    private var dialog: AlertDialog? = null
    private var shownCode: String? = null
    private var pendingQr: String? = null

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                NativeTransport.ACTION_PAIRED -> {
                    finish()
                    return
                }
                NativeTransport.ACTION_REVOKED -> {
                    dialog?.dismiss()
                    shownCode = null
                    connecting = false
                    refresh()
                }
                NativeTransport.ACTION_PAIR_REQUEST ->
                    showCode(NativeTransport.pendingPairingCode(this@PairingActivity))
                NativeTransport.ACTION_DISCOVERY -> {
                    val state = runCatching {
                        JSONObject(intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty())
                            .optString("state")
                    }.getOrNull()
                    refresh(state)
                }
            }
        }
    }

    override fun onCreate(state: Bundle?) {
        applyHandoverTheme()
        super.onCreate(state)
        val p = palette
        pendingQr = state?.getString(statePendingQr)
        connecting = state?.getBoolean(stateConnecting) ?: false
        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(12), dp(24), dp(32))
        }
        content.addView(
            backButton { finish() }.apply {
                contentDescription = "Back to Handover"
            },
            LinearLayout.LayoutParams(-2, -2),
        )
        content.addView(
            TextView(this).apply {
                text = "Pair your computer"
                textSize = 28f
                setTextColor(p.onSurface)
                setTypeface(typeface, Typeface.BOLD)
                setPadding(0, dp(24), 0, dp(8))
                ViewCompat.setAccessibilityHeading(this, true)
            },
        )
        content.addView(description("Choose a nearby computer to get started."))
        status = description("Looking for computers on your Wi-Fi…").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        progress = ProgressBar(this, null, android.R.attr.progressBarStyleSmall)
        val searchState = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(progress, LinearLayout.LayoutParams(dp(20), dp(20)).apply { marginEnd = dp(12) })
            addView(status, LinearLayout.LayoutParams(0, -2, 1f))
        }
        devices = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val nearby = panel(
            sectionTitle("Nearby computers"),
            searchState,
            devices,
            secondary(
                Button(this).apply {
                    text = "Search again"
                    setOnClickListener { begin() }
                },
            ),
        )
        content.addView(nearby, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(28) })
        val scan = primary(
            Button(this).apply {
                text = "Scan QR code"
                setOnClickListener {
                    val options = ScanOptions()
                        .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                        .setPrompt("Scan the code in Handover on your computer")
                        .setBeepEnabled(false)
                        .setOrientationLocked(false)
                    startActivityForResult(options.createScanIntent(this@PairingActivity), 9021)
                }
            },
        )
        content.addView(
            panel(
                sectionTitle("Connect with a QR code"),
                description("On your computer, open Devices & pairing and show the pairing QR code."),
                scan,
            ),
            LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(16) },
        )
        val scroll = ScrollView(this).apply {
            isFillViewport = true
            setBackgroundColor(p.surface)
            addView(content)
        }
        WindowCompat.setDecorFitsSystemWindows(window, false)
        ViewCompat.setOnApplyWindowInsetsListener(scroll) { view, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
            )
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }
        setContentView(scroll)
        WindowInsetsControllerCompat(window, scroll).apply {
            isAppearanceLightStatusBars = !p.isDark
            isAppearanceLightNavigationBars = !p.isDark
        }
        if (state == null || pendingQr != null) {
            // begin() applies the permission gate and consumes the invitation.
            begin()
        } else {
            refresh()
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString(statePendingQr, pendingQr)
        outState.putBoolean(stateConnecting, connecting)
        super.onSaveInstanceState(outState)
    }

    private fun begin() {
        if (Build.VERSION.SDK_INT >= 37 &&
            checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") != PackageManager.PERMISSION_GRANTED
        ) {
            status.text = "Allow local network access to connect to your computer."
            requestPermissions(arrayOf("android.permission.ACCESS_LOCAL_NETWORK"), 9022)
            return
        }
        val qr = pendingQr
        pendingQr = null
        if (qr != null) {
            connecting = true
            status.text = "Connecting to your computer…"
        }
        startForegroundService(
            Intent(this, HandoverForegroundService::class.java).apply {
                if (qr != null) {
                    setAction(HandoverForegroundService.ACTION_CONNECT_QR)
                    putExtra("invitation", qr)
                } else {
                    setAction(HandoverForegroundService.ACTION_SEARCH_DESKTOPS)
                }
            },
        )
        refresh()
    }

    private fun refresh(state: String? = null) {
        if (!::devices.isInitialized) return
        val nearby = HandoverForegroundService.nearbyDesktops()
        val current = state ?: HandoverForegroundService.discoveryStatus()
        if (current == "unreachable") connecting = false
        if (!connecting) {
            status.text = when (current) {
                "permission_needed" -> "Allow local network access to find your computer."
                "unavailable" -> "Search is unavailable. Try again or scan a QR code."
                "unreachable" -> "Couldn’t connect. Check that Handover is open on your computer."
                else -> if (nearby.isEmpty()) "Looking for computers on your Wi-Fi…" else "Select your computer below."
            }
        }
        progress.visibility = if (connecting || (nearby.isEmpty() && current in listOf("idle", "searching"))) {
            View.VISIBLE
        } else {
            View.GONE
        }
        if (nearby == lastNearby) return
        lastNearby = nearby
        devices.removeAllViews()
        val p = palette
        for (desktop in nearby) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(12), dp(14), dp(12), dp(14))
                background = cardBackground()
                isClickable = true
                isFocusable = true
                foreground = RippleDrawable(
                    ColorStateList.valueOf(p.ripple),
                    null,
                    null,
                )
                val labels = LinearLayout(this@PairingActivity).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(
                        TextView(this@PairingActivity).apply {
                            text = desktop.name
                            textSize = 17f
                            setTextColor(p.onSurface)
                            setTypeface(typeface, Typeface.BOLD)
                        },
                    )
                    addView(
                        description("Tap to connect").apply {
                            setPadding(0, dp(4), 0, 0)
                        },
                    )
                }
                addView(labels, LinearLayout.LayoutParams(0, -2, 1f))
                addView(
                    TextView(this@PairingActivity).apply {
                        text = "›"
                        textSize = 26f
                        setTextColor(p.onSurfaceVariant)
                        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                    },
                )
                setOnClickListener {
                    connecting = true
                    status.text = "Connecting to ${desktop.name}…"
                    progress.visibility = View.VISIBLE
                    startForegroundService(
                        Intent(this@PairingActivity, HandoverForegroundService::class.java)
                            .setAction(HandoverForegroundService.ACTION_SELECT_DESKTOP)
                            .putExtra("desktop", desktop.key),
                    )
                }
            }
            devices.addView(row, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) })
        }
    }

    private fun showCode(code: String?) {
        if (code.isNullOrEmpty() || shownCode == code) return
        shownCode = code
        dialog?.dismiss()
        dialog = AlertDialog.Builder(this)
            .setTitle("Confirm your computer")
            .setMessage(
                "Compare this code with Handover on your computer:\n\n$code\n\nApprove only if both codes match.",
            )
            .setNegativeButton("Cancel") { _, _ -> shownCode = null }
            .setPositiveButton("Codes match · Pair") { _, _ ->
                startService(
                    Intent(this, HandoverForegroundService::class.java)
                        .setAction(HandoverForegroundService.ACTION_PAIR)
                        .putExtra(HandoverForegroundService.EXTRA_CODE, code),
                )
                status.text = "Waiting for approval on your computer…"
            }
            .show()
    }

    override fun onStart() {
        super.onStart()
        HandoverForegroundService.setUiVisible(true)
        val filter = IntentFilter().apply {
            addAction(NativeTransport.ACTION_DISCOVERY)
            addAction(NativeTransport.ACTION_PAIR_REQUEST)
            addAction(NativeTransport.ACTION_PAIRED)
            addAction(NativeTransport.ACTION_REVOKED)
        }
        ContextCompat.registerReceiver(this, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
        refresh()
        showCode(NativeTransport.pendingPairingCode(this))
    }

    override fun onStop() {
        HandoverForegroundService.setUiVisible(false)
        unregisterReceiver(receiver)
        super.onStop()
    }

    override fun onDestroy() {
        dialog?.dismiss()
        super.onDestroy()
    }

    @Deprecated("Activity result bridge matches the existing native activity")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        super.onActivityResult(request, result, data)
        if (request != 9021 || result != RESULT_OK) return
        val raw = data?.getStringExtra("SCAN_RESULT").orEmpty()
        val channel = if (BuildConfig.BUILD_TYPE == "dev") "dev" else "stable"
        if (PairingInvitation.parse(raw, channel) == null) {
            status.text = "This isn’t a pairing code for this Handover app. Stable and Dev use separate codes."
            return
        }
        pendingQr = raw
        begin()
    }

    override fun onRequestPermissionsResult(
        request: Int,
        permissions: Array<out String>,
        results: IntArray,
    ) {
        super.onRequestPermissionsResult(request, permissions, results)
        if (request == 9022) {
            if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) {
                begin()
            } else {
                AlertDialog.Builder(this)
                    .setTitle("Allow local network access")
                    .setMessage("Handover needs local network access to connect to your computer. You can enable it in app settings.")
                    .setPositiveButton("App settings") { _, _ ->
                        startActivity(
                            Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.parse("package:$packageName"),
                            ),
                        )
                    }
                    .setNegativeButton("Close", null)
                    .show()
            }
        }
    }
}
