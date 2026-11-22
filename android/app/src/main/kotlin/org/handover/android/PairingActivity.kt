package org.handover.android

import android.app.Activity
import android.app.AlertDialog
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.journeyapps.barcodescanner.ScanOptions

/** The normal onboarding path, shared by Stable and Dev. */
class PairingActivity : Activity() {
    private lateinit var status: TextView
    private lateinit var devices: LinearLayout
    private var dialog: AlertDialog? = null
    private var shownCode: String? = null
    private var pendingQr: String? = null
    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                NativeTransport.ACTION_PAIRED -> { finish(); return }
                NativeTransport.ACTION_PAIR_REQUEST -> showCode(NativeTransport.pendingPairingCode(this@PairingActivity))
                NativeTransport.ACTION_DISCOVERY -> {
                    val state = runCatching { org.json.JSONObject(intent.getStringExtra(NativeTransport.EXTRA_JSON).orEmpty()).optString("state") }.getOrNull()
                    refresh(state)
                }
            }
        }
    }
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val content = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(32,48,32,32) }
        content.addView(TextView(this).apply { text = "Pair your computer"; textSize = 26f })
        content.addView(TextView(this).apply {
            text = "Open Handover on your computer and choose Devices & pairing. Select it below, or scan its QR code."
            textSize = 16f; setPadding(0,24,0,24)
        })
        content.addView(Button(this).apply {
            text = "Scan computer QR code"
            setOnClickListener {
                val options = ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                    .setPrompt("Scan the code in Handover on your computer").setBeepEnabled(false).setOrientationLocked(false)
                startActivityForResult(options.createScanIntent(this@PairingActivity), 9021)
            }
        })
        status = TextView(this).apply { textSize = 16f; setPadding(0,24,0,16) }
        content.addView(status)
        devices = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        content.addView(devices)
        content.addView(Button(this).apply { text = "Search nearby computers"; setOnClickListener { begin() } })
        content.addView(Button(this).apply { text = "Close"; setOnClickListener { finish() } })
        setContentView(ScrollView(this).apply { addView(content) })
        begin()
    }
    private fun begin() {
        if (Build.VERSION.SDK_INT >= 37 && checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") != PackageManager.PERMISSION_GRANTED) {
            status.text = "Allow local network access to connect to your computer."
            requestPermissions(arrayOf("android.permission.ACCESS_LOCAL_NETWORK"),9022)
            return
        }
        val qr = pendingQr
        pendingQr = null
        startForegroundService(Intent(this,HandoverForegroundService::class.java).apply {
            if (qr != null) setAction(HandoverForegroundService.ACTION_CONNECT_QR).putExtra("invitation",qr)
            else setAction(HandoverForegroundService.ACTION_SEARCH_DESKTOPS)
        })
        refresh()
    }
    private fun refresh(state: String? = null) {
        if (!::devices.isInitialized) return
        devices.removeAllViews()
        val nearby = HandoverForegroundService.nearbyDesktops()
        status.text = when (state ?: HandoverForegroundService.discoveryStatus()) {
            "permission_needed" -> "Local network access is needed. Tap Search to allow it."
            "unavailable", "unreachable" -> "Couldn’t reach your computer. Check that Handover is open and both devices have a network connection, or scan its QR code."
            else -> if (nearby.isEmpty()) "Looking for computers on your Wi‑Fi. You can scan the computer’s QR code instead." else "Choose your computer"
        }
        for (desktop in nearby) devices.addView(Button(this).apply {
            text = desktop.name
            setOnClickListener {
                status.text = "Connecting… Compare the code on both screens when prompted."
                startForegroundService(Intent(this@PairingActivity,HandoverForegroundService::class.java)
                    .setAction(HandoverForegroundService.ACTION_SELECT_DESKTOP).putExtra("desktop",desktop.key))
            }
        })
    }
    private fun showCode(code: String?) {
        if (code.isNullOrEmpty() || shownCode == code) return
        shownCode = code
        dialog?.dismiss()
        dialog = AlertDialog.Builder(this).setTitle("Confirm your computer")
            .setMessage("Compare this code with Handover on your computer:\n\n$code\n\nApprove only if both codes match.")
            .setNegativeButton("Cancel") { _, _ -> shownCode = null }
            .setPositiveButton("Codes match · Pair") { _, _ ->
                startService(Intent(this,HandoverForegroundService::class.java).setAction(HandoverForegroundService.ACTION_PAIR)
                    .putExtra(HandoverForegroundService.EXTRA_CODE,code))
                status.text = "Waiting for approval on your computer…"
            }.show()
    }
    override fun onStart() {
        super.onStart()
        val filter = IntentFilter().apply {
            addAction(NativeTransport.ACTION_DISCOVERY);addAction(NativeTransport.ACTION_PAIR_REQUEST);addAction(NativeTransport.ACTION_PAIRED)
        }
        androidx.core.content.ContextCompat.registerReceiver(this, receiver, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)
        refresh()
        showCode(NativeTransport.pendingPairingCode(this))
    }
    override fun onStop() { unregisterReceiver(receiver); super.onStop() }
    override fun onDestroy() { dialog?.dismiss();super.onDestroy() }
    @Deprecated("Activity result bridge matches the existing native activity")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        super.onActivityResult(request,result,data)
        if (request != 9021 || result != RESULT_OK) return
        val raw = data?.getStringExtra("SCAN_RESULT").orEmpty()
        if (PairingInvitation.parse(raw,if (BuildConfig.BUILD_TYPE == "dev") "dev" else "stable") == null) {
            status.text = "This isn’t a pairing code for this Handover app. Stable and Dev use separate codes."
            return
        }
        pendingQr = raw
        begin()
    }
    override fun onRequestPermissionsResult(request: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(request,permissions,results)
        if (request == 9022) {
            if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) begin()
            else AlertDialog.Builder(this).setTitle("Allow local network access")
                .setMessage("Handover needs local network access to connect to your computer. You can enable it in app settings.")
                .setPositiveButton("App settings") { _, _ -> startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                    android.net.Uri.parse("package:$packageName"))) }
                .setNegativeButton("Close", null).show()
        }
    }
}
