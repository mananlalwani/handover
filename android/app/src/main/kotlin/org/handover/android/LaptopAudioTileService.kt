package org.handover.android

import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService

class LaptopAudioTileService : TileService() {
    override fun onStartListening() {
        super.onStartListening()
        refreshTile()
    }

    override fun onClick() {
        super.onClick()
        if (HandoverForegroundService.connectionState() != "connected") {
            refreshTile()
            return
        }
        val active = isStreamingActive()
        HandoverForegroundService.setLaptopAudioStreaming(!active)
        refreshTile(overrideActive = !active)
    }

    private fun isStreamingActive(): Boolean {
        val status = HandoverForegroundService.laptopAudioStatus() ?: return false
        val state = status.optString("state")
        return status.optBoolean("enabled", false) ||
            state in listOf("starting", "streaming", "standby", "reconnecting")
    }

    private fun refreshTile(overrideActive: Boolean? = null) {
        val tile = qsTile ?: return
        val connected = HandoverForegroundService.connectionState() == "connected"
        if (!connected) {
            tile.state = Tile.STATE_UNAVAILABLE
            if (Build.VERSION.SDK_INT >= 29) tile.subtitle = "Offline"
            tile.updateTile()
            return
        }
        val active = overrideActive ?: isStreamingActive()
        val state = HandoverForegroundService.laptopAudioStatus()?.optString("state")
        tile.state = if (active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        if (Build.VERSION.SDK_INT >= 29) {
            tile.subtitle = when {
                !active -> "Off"
                state == "standby" -> "Standby"
                else -> "Streaming"
            }
        }
        tile.updateTile()
    }
}
