package org.handover.android

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.Switch
import android.widget.TextView

@SuppressLint("SetTextI18n")
internal fun MainActivity.refreshLaptopAudioStatus() {
    if (!isLaptopAudioControlsReady() || !laptopAudioControls.isAttachedToWindow) return
    refreshLaptopAudioControls()
    val audio = HandoverForegroundService.laptopAudioStatus()
    if (audio == null) {
        laptopAudioStatus.text = "Status unavailable\nConnect to your laptop to read stream state."
        laptopAudioDiagnostics.text = "Audio diagnostics unavailable."
        laptopAudioProfileButtons.values.forEach { it.setAudioChoiceStyle(false) }
        return
    }
    val state = audio.optString("state").takeIf { it.isNotBlank() } ?: "unavailable"
    val profile = audio.optString("profile").takeIf { it.isNotBlank() } ?: "unavailable"
    val enabled = when {
        !audio.has("enabled") || audio.isNull("enabled") -> "unavailable"
        audio.optBoolean("enabled") -> "On"
        else -> "Off"
    }
    val failure = audio.optString("failure").takeIf { !audio.isNull("failure") && it.isNotBlank() }
    val retry = if (audio.has("retry_attempt") && !audio.isNull("retry_attempt")) audio.optInt("retry_attempt").toString() else "unavailable"
    val diagnostics = audio.optJSONObject("diagnostics")
    val sender = diagnostics?.optJSONObject("sender")
    val receiver = diagnostics?.optJSONObject("receiver")
    fun metric(obj: org.json.JSONObject?, key: String, suffix: String = ""): String =
        if (obj == null || !obj.has(key) || obj.isNull(key)) "unavailable" else "${obj.get(key)}$suffix"
    fun age(obj: org.json.JSONObject?): String {
        if (obj == null || !obj.has("updated_at_ms") || obj.isNull("updated_at_ms")) return "unavailable"
        val elapsed = (System.currentTimeMillis() - obj.optLong("updated_at_ms")).coerceAtLeast(0L)
        return when {
            elapsed < 1_000 -> "just now"
            elapsed < 60_000 -> "${elapsed / 1_000}s ago"
            else -> "${elapsed / 60_000}m ago"
        }
    }
    val stateLabel = state.replace('_', ' ').replaceFirstChar { it.uppercase() }
    val profileLabel = profile.replace('_', ' ').replaceFirstChar { it.uppercase() }
    val requestNotice = audio.optString("request_notice")
    laptopAudioStatus.text = buildString {
        append("$stateLabel · Preset: $profileLabel")
        if (requestNotice.isNotBlank()) append("\n$requestNotice")
        if (state == "standby" && failure == null) append("\nAudio resumes when laptop sound starts.")
        if (failure != null) append("\nReason: " + when (failure) {
            "disconnected" -> "The connection was interrupted."
            "connection_failed" -> "The audio connection failed."
            "capture_failed" -> "The laptop could not capture audio. Check its audio service."
            "startup_timeout" -> "The phone did not start audio in time."
            "audio_focus" -> "Another app or call is using phone audio."
            "receiver_failed" -> "The phone audio output stopped or failed."
            "retries_exhausted" -> "Automatic retries stopped. Tap Start stream to try again."
            else -> failure.replace('_', ' ')
        })
    }
    laptopAudioDiagnostics.text = buildString {
        append("Requested streaming: $enabled\nReconnect attempts: $retry")
        append("\n\nSender diagnostics (sample ${age(sender)})\n")
        append("Encoder bitrate: ${metric(sender, "encoder_bitrate_bps", " bps")}\n")
        append("Packet duration: ${metric(sender, "packet_duration_ms", " ms")}\n")
        append("Capture drops: ${metric(sender, "capture_dropped_packets")}")
        append("\n\nReceiver diagnostics (sample ${age(receiver)})\n")
        append("Route: ${metric(receiver, "route")}\nTransport: ${metric(receiver, "transport")}\n")
        append("Round trip: ${metric(receiver, "round_trip_ms", " ms")}\nJitter: ${metric(receiver, "jitter_ms", " ms")}\n")
        append("Average jitter buffer: ${metric(receiver, "jitter_buffer_ms", " ms")}\nBitrate: ${metric(receiver, "bitrate_bps", " bps")}\n")
        append("Packets received: ${metric(receiver, "packets_received")}\nPackets lost: ${metric(receiver, "packets_lost")}")
        append("\n\nAudible delay, including Bluetooth, is not measured.")
    }
    laptopAudioProfileButtons.forEach { (key, button) ->
        button.setAudioChoiceStyle(key == profile)
    }
}

private fun Button.setAudioChoiceStyle(selected: Boolean) {
    val p = context.palette
    setHandoverStyle(if (selected) p.selectedChip else p.unselectedChip, p.onSurface)
    isSelected = selected
}

@SuppressLint("SetTextI18n")
internal fun MainActivity.refreshLaptopAudioControls(
    snapshot: org.json.JSONObject? = HandoverForegroundService.laptopAudioControls(),
) {
    val host = laptopAudioControls
    // A revision can repeat after reconnect. Compare the actual snapshot.
    if (host.childCount > 0 && host.tag === snapshot) return
    host.tag = snapshot
    host.removeAllViews()
    if (snapshot == null) {
        host.addView(audioNote("Routing controls unavailable. Connect to an updated laptop daemon to read confirmed choices."))
        host.addView(secondary(Button(this).apply {
            text = "Refresh apps / players"
            setOnClickListener {
                val queued = HandoverForegroundService.requestLaptopAudioControls()
                android.widget.Toast.makeText(
                    this@refreshLaptopAudioControls,
                    if (queued) "Refresh request queued for laptop" else "Laptop routing unavailable. Update the desktop daemon or reconnect.",
                    android.widget.Toast.LENGTH_SHORT,
                ).show()
            }
        }))
        return
    }
    fun patch(change: org.json.JSONObject, label: String) {
        val queued = HandoverForegroundService.configureLaptopAudio(change)
        android.widget.Toast.makeText(
            this,
            if (queued) "$label request queued for laptop" else "Connect to your laptop first",
            android.widget.Toast.LENGTH_SHORT,
        ).show()
    }
    host.addView(audioNote("These choices apply to every receiving phone."))
    val source = snapshot.optJSONObject("settings")?.optJSONObject("source")
    val settingsAvailable = snapshot.optBoolean("settings_available", false)
    val sourceKind = source?.optString("kind")
    val selectedIds = source?.optJSONArray("ids") ?: org.json.JSONArray()
    val selected = (0 until selectedIds.length()).mapNotNull { selectedIds.optString(it).takeIf(String::isNotBlank) }.toSet()
    val applications = snapshot.optJSONArray("applications") ?: org.json.JSONArray()
    val availableApps = (0 until applications.length()).mapNotNull { applications.optJSONObject(it) }
    val selectedAppNames = availableApps.filter { it.optString("id") in selected }.map { it.optString("name", it.optString("id")) }
    val sourceSummary = if (!settingsAvailable || sourceKind == null) "unavailable"
    else if (sourceKind == "all") "All apps" else if (selected.isEmpty()) "No apps selected (audio will be silent)"
    else selectedAppNames.plus((selected - availableApps.map { it.optString("id") }.toSet()).map { "Unavailable app ($it)" }).joinToString(", ")
    host.addView(audioNote("Source: $sourceSummary"))
    val applicationsAvailable = snapshot.optBoolean("applications_available", false)
    val playersAvailable = snapshot.optBoolean("players_available", false)
    host.addView(secondary(Button(this).apply {
        text = "Choose source apps"
        isEnabled = true
        setOnClickListener {
            val rows = mutableListOf("All apps")
            val options = mutableListOf<Pair<String, String>>()
            availableApps.filter { applicationsAvailable || it.optString("id") in selected }.forEach { app ->
                options.add(app.optString("id") to app.optString("name", app.optString("id")))
            }
            val unavailable = selected - options.map { it.first }.toSet()
            unavailable.forEach { options.add(it to "Unavailable app ($it)") }
            rows.addAll(options.map { option ->
                val app = availableApps.firstOrNull { it.optString("id") == option.first }
                option.second + if (app != null && !app.optBoolean("available", true)) " (unavailable)" else ""
            })
            val checked = BooleanArray(rows.size) { index -> if (index == 0) sourceKind == "all" else options[index - 1].first in selected }
            AlertDialog.Builder(this@refreshLaptopAudioControls)
                .setTitle("Audio source")
                .setMultiChoiceItems(rows.toTypedArray(), checked) { dialog, which, isChecked ->
                    checked[which] = isChecked
                    val list = (dialog as AlertDialog).listView
                    if (which == 0 && isChecked) {
                        for (i in 1 until checked.size) { checked[i] = false; list.setItemChecked(i, false) }
                    } else if (which > 0 && isChecked) {
                        checked[0] = false; list.setItemChecked(0, false)
                    }
                }
                .setPositiveButton("Apply") { _, _ ->
                    if (checked[0]) patch(org.json.JSONObject().put("source", org.json.JSONObject().put("kind", "all")), "Source")
                    else {
                        val ids = org.json.JSONArray()
                        options.forEachIndexed { index, pair -> if (checked[index + 1]) ids.put(pair.first) }
                        patch(org.json.JSONObject().put("source", org.json.JSONObject().put("kind", "applications").put("ids", ids)), "Source")
                    }
                }.setNegativeButton("Cancel", null).show()
        }
    }))
    val appCount = availableApps.count { it.optBoolean("available", true) }
    host.addView(audioNote(when {
        !applicationsAvailable -> "App list unavailable"
        appCount == 1 -> "1 app observed"
        else -> "$appCount apps observed"
    }))

    val settings = snapshot.optJSONObject("settings")
    val output = settings?.optString("output") ?: ""
    host.addView(audioNote("Output: ${when (output) { "phone" -> "Phone only"; "laptop" -> "Laptop only"; "both" -> "Both"; else -> "unavailable" }}"))
    host.addView(buttonRow(
        *listOf("Phone only" to "phone", "Laptop only" to "laptop", "Both" to "both").map { (label, value) ->
            actionButton(label) {
                patch(org.json.JSONObject().put("output", value), "Output")
            }.apply { setAudioChoiceStyle(output == value) }
        }.toTypedArray(),
    ))
    host.addView(audioNote("Laptop only plays audio locally and sends silence to the phone while keeping the stream connected. Both plays on the laptop and phone without synchronization, so an echo may occur."))

    val playback = settings?.optJSONObject("playback")
    val playbackKind = playback?.optString("kind")
    val playerId = playback?.optString("id") ?: ""
    val players = snapshot.optJSONArray("players") ?: org.json.JSONArray()
    val playerItems = (0 until players.length()).mapNotNull { players.optJSONObject(it) }
    val selectedPlayerName = playerItems.firstOrNull { it.optString("id") == playerId }?.optString("name") ?: "Unavailable player"
    host.addView(audioNote("Player: ${if (!settingsAvailable || playbackKind == null) "unavailable" else if (playbackKind == "automatic") "Automatic" else selectedPlayerName}"))
    host.addView(secondary(Button(this).apply {
        text = "Choose player"
        isEnabled = true
        setOnClickListener {
            val choices = mutableListOf("Automatic")
            val ids = mutableListOf<String?>(null)
            if (playersAvailable) playerItems.forEach { choices.add(it.optString("name", it.optString("id"))); ids.add(it.optString("id")) }
            val selectedIndex = if (playbackKind == "automatic") 0 else ids.indexOf(playerId)
            AlertDialog.Builder(this@refreshLaptopAudioControls).setTitle("Laptop player")
                .setSingleChoiceItems(choices.toTypedArray(), selectedIndex) { dialog, which ->
                    val selectedId = ids[which]
                    val value = if (selectedId == null) org.json.JSONObject().put("kind", "automatic")
                    else org.json.JSONObject().put("kind", "player").put("id", selectedId)
                    patch(org.json.JSONObject().put("playback", value), "Player")
                    dialog.dismiss()
                }.setNegativeButton("Cancel", null).show()
        }
    }))
    host.addView(audioNote(when {
        !playersAvailable -> "Player list unavailable"
        playerItems.size == 1 -> "1 player observed"
        else -> "${playerItems.size} players observed"
    }))
    host.addView(secondary(Button(this).apply {
        text = "Refresh apps / players"
        setOnClickListener {
            val queued = HandoverForegroundService.requestLaptopAudioControls()
            android.widget.Toast.makeText(
                this@refreshLaptopAudioControls,
                if (queued) "Refresh request queued for laptop" else "Connect to your laptop first",
                android.widget.Toast.LENGTH_SHORT,
            ).show()
        }
    }))
    if (!settingsAvailable) host.addView(audioNote("Confirmed routing settings unavailable"))
}

private fun MainActivity.audioNote(message: String) = TextView(this).apply {
    text = message
    textSize = 14f
    setTextColor(palette.onSurfaceVariant)
    setPadding(0, dp(4), 0, dp(4))
}

internal fun MainActivity.buildLaptopAudioPage(): View = featurePage(
    "Laptop audio", "Control the audio stream and the laptop player separately.",
    panel(sectionTitle("Laptop status"), bodyText("Reading laptop audio status…").also { laptopAudioStatus = it }),
    panel(sectionTitle("Stream to this phone"),
        bodyText("Pausing the stream leaves the laptop player running. Laptop audio output returns when the last stream stops."),
        buttonRow(
            *listOf("Start stream" to true, "Pause stream" to false).map { (label, enabled) ->
                actionButton(label) {
                    val queued = HandoverForegroundService.setLaptopAudioStreaming(enabled)
                    toast(if (queued) "Stream request queued for laptop" else "Connect to your laptop first")
                }
            }.toTypedArray(),
        )),
    panel(sectionTitle("Playback"), actionButton("Pause / resume", primary = true) {
        val queued = HandoverForegroundService.toggleLaptopPlayback()
        toast(if (queued) "Playback request queued for laptop"
        else "Connect to your laptop and start audio streaming first")
    }),
    panel(sectionTitle("Audio routing"), LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        laptopAudioControls = this
    }),
    panel(sectionTitle("During a phone call"),
        bodyText("Optionally listen to laptop audio during the current call. Android or Bluetooth may still mute it. Phone permission is needed to detect calls. This resets when the call ends."),
        actionButton("Try listening during this call") {
            val queued = HandoverForegroundService.listenDuringCall(true)
            toast(if (queued) "Listening requested. Android may still mute audio."
            else "Start a stream during a phone call first. Check Phone permission.", long = true)
        },
        actionButton("Use normal call audio handling") {
            val queued = HandoverForegroundService.listenDuringCall(false)
            toast(if (queued) "Normal audio focus handling restored" else "No active audio stream")
        }),
    panel(sectionTitle("Streaming preset"),
        bodyText("Choose a preset. The confirmed preset changes after the laptop reports it."),
        buttonRow(
            *listOf("Music" to "music", "Balanced" to "balanced", "Low delay" to "low_delay").map { (label, value) ->
                actionButton(label) {
                    val queued = HandoverForegroundService.setLaptopAudioProfile(value)
                    toast(if (queued) "Preset request queued for laptop" else "Connect to your laptop first")
                }.also { laptopAudioProfileButtons[value] = it }
            }.toTypedArray(),
        )),
    panel(
        Switch(this).apply {
            text = "Show audio diagnostics"
            setOnCheckedChangeListener { _, show ->
                laptopAudioDiagnostics.visibility = if (show) View.VISIBLE else View.GONE
            }
        },
        bodyText("Reading audio diagnostics…").apply {
            laptopAudioDiagnostics = this
            visibility = View.GONE
        },
    ),
)
