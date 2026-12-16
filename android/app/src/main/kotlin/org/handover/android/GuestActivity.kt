package org.handover.android

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.text.format.Formatter
import android.view.View
import android.widget.Button
import android.widget.ProgressBar
import android.widget.TextView
import com.journeyapps.barcodescanner.ScanOptions
import org.json.JSONObject
import java.net.InetAddress
import java.net.InetSocketAddress
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

internal class GuestReceiver(val host: InetAddress, val port: Int, val pin: String, val token: String) {
    fun upload(name: String, size: Long, attach: (SSLSocket) -> Boolean,
               open: () -> java.io.InputStream): Boolean {
        require(size in 0L..268435456L)
        val context = SSLContext.getInstance("TLS")
        context.init(null, arrayOf(PinnedIdentityTrustManager(pin)), null)
        return (context.socketFactory.createSocket() as SSLSocket).use { tls ->
            if (!attach(tls)) return@use false
            tls.connect(InetSocketAddress(host, port), 10000)
            tls.soTimeout = 120000
            tls.startHandshake()
            val output = tls.outputStream
            val input = tls.inputStream
            val offer = JSONObject().put("name", name).put("size", size).put("token", token)
            output.write((offer.toString() + "\n").toByteArray())
            output.flush()
            fun expect(line: String) = line.all { input.read() == it.code }
            check(expect("READY\n"))
            open().use { source ->
                val buffer = ByteArray(32768)
                var remaining = size
                while (remaining > 0) {
                    val count = source.read(buffer, 0, minOf(buffer.size, remaining.toInt()))
                    check(count > 0)
                    output.write(buffer, 0, count)
                    remaining -= count
                }
            }
            output.flush()
            expect("SAVED\n")
        }
    }

    companion object {
        fun parse(raw: String): GuestReceiver {
            val fields = raw.split(':', limit = 6)
            require(fields.size == 5 && fields[0] == "handover-guest-v1")
            val octets = fields[1].split('.')
            require(octets.size == 4)
            val host = InetAddress.getByAddress(octets.map {
                it.toInt().also { value -> require(value in 0..255) }.toByte()
            }.toByteArray())
            require(host.isSiteLocalAddress || host.isLinkLocalAddress)
            val port = fields[2].toInt()
            require(port in 1..65535 && fields[3].matches(Regex("[a-f0-9]{64}")) &&
                fields[4].matches(Regex("[a-f0-9]{32}")))
            return GuestReceiver(host, port, fields[3], fields[4])
        }
    }
}

class GuestActivity : Activity() {
    private lateinit var status: TextView
    private lateinit var progress: ProgressBar
    private lateinit var scan: Button
    private var hotspot: GuestHotspot? = null
    private var receiver: GuestReceiver? = null
    @Volatile private var socket: SSLSocket? = null

    override fun onCreate(state: Bundle?) {
        applyHandoverTheme()
        super.onCreate(state)
        status = description("Scan the QR code on the receiving computer, then choose a file to send.").apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true
            visibility = View.GONE
        }
        scan = Button(this).apply {
            text = "Scan guest invitation"
            setOnClickListener {
                if (android.os.Build.VERSION.SDK_INT >= 37 && checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") != android.content.pm.PackageManager.PERMISSION_GRANTED) {
                    requestPermissions(arrayOf("android.permission.ACCESS_LOCAL_NETWORK"), 3)
                    return@setOnClickListener
                }
                val options = ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                    .setPrompt("Scan the receiving computer’s guest code")
                startActivityForResult(options.createScanIntent(this@GuestActivity), 1)
            }
        }
        val invitation = panel(sectionTitle("Guest invitation"), status, progress, primary(scan))
        val sections = mutableListOf(invitation)
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            val network = GuestHotspot(this)
            hotspot = network
            sections.add(network.panel)
        }
        showTool("Send to guest", "Send one file to a nearby computer without pairing.", *sections.toTypedArray())
    }

    override fun onDestroy() {
        hotspot?.close()
        socket?.let { Thread { runCatching { it.close() } }.start() }
        super.onDestroy()
    }

    @Deprecated("Activity result")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        super.onActivityResult(request, result, data)
        if (result != RESULT_OK || data == null) return
        if (request == 1) {
            receiver = runCatching { GuestReceiver.parse(data.getStringExtra("SCAN_RESULT").orEmpty()) }.getOrNull()
            if (receiver == null) {
                status.text = "Invalid guest invitation."
                return
            }
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 2)
        } else if (request == 2) {
            val peer = receiver ?: return
            receiver = null
            val uri = data.data?.takeIf { it.scheme == "content" } ?: return
            val meta = runCatching {
                contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
                    require(it.moveToFirst() && !it.isNull(1))
                    it.getString(0) to it.getLong(1)
                }
            }.getOrNull()
            if (meta == null || meta.second !in 0L..268435456L) {
                status.text = "Choose a file with a known size up to 256 MiB."
                return
            }
            AlertDialog.Builder(this).setTitle("Send to ${peer.host.hostAddress}?")
                .setMessage("${meta.first} (${Formatter.formatShortFileSize(this, meta.second)})")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Send") { _, _ -> send(peer, uri, meta.first, meta.second) }.show()
        }
    }

    private fun send(peer: GuestReceiver, uri: Uri, name: String, size: Long) {
        scan.isEnabled = false
        progress.visibility = View.VISIBLE
        status.text = "Waiting for the computer to approve and save the file…"
        Thread {
            val success = runCatching {
                peer.upload(name, size, attach = {
                    socket = it
                    !isDestroyed
                }) { requireNotNull(contentResolver.openInputStream(uri)) }
            }.getOrDefault(false)
            socket = null
            runOnUiThread {
                progress.visibility = View.GONE
                scan.isEnabled = true
                status.text = if (success) "Receiver confirmed saving the file." else "Receipt unconfirmed. Check the computer before retrying."
            }
        }.start()
    }
}
