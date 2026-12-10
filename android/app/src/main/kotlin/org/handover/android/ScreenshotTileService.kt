package org.handover.android

import android.Manifest
import android.content.ContentUris
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import android.widget.Toast
import java.util.concurrent.Executors

class ScreenshotTileService : TileService() {
    private val executor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())

    override fun onStartListening() {
        super.onStartListening()
        refreshTile()
    }

    override fun onClick() {
        super.onClick()
        if (HandoverForegroundService.connectionState() != "connected") {
            refreshTile()
            showToast("Handover is offline")
            return
        }
        if (!hasImageReadPermission()) {
            showToast("Grant photo access in Handover first")
            return
        }
        executor.execute {
            val latest = findLatestScreenshot()
            if (latest == null) {
                showToast("No screenshot found")
                return@execute
            }
            val (uri, name) = latest
            val intents = DesktopShare.Files(listOf(uri))
                .serviceIntents(this, names = listOf(name))
            var dispatched = false
            for (intent in intents) {
                try {
                    startService(intent)
                    dispatched = true
                } catch (_: Exception) {
                    dispatched = false
                }
            }
            showToast(if (dispatched) "Sending $name" else "Unable to send screenshot")
        }
    }

    override fun onDestroy() {
        executor.shutdownNow()
        super.onDestroy()
    }

    private fun hasImageReadPermission(): Boolean {
        val permission = if (Build.VERSION.SDK_INT >= 33) {
            Manifest.permission.READ_MEDIA_IMAGES
        } else {
            Manifest.permission.READ_EXTERNAL_STORAGE
        }
        return checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
    }

    private fun findLatestScreenshot(): Pair<Uri, String>? {
        val projection = arrayOf(
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DISPLAY_NAME,
        )
        val selection = if (Build.VERSION.SDK_INT >= 29) {
            "${MediaStore.Images.Media.RELATIVE_PATH} LIKE ?"
        } else {
            @Suppress("DEPRECATION")
            "${MediaStore.Images.Media.DATA} LIKE ?"
        }
        val selectionArgs = arrayOf("%Screenshots%")
        val sortOrder = "${MediaStore.Images.Media.DATE_ADDED} DESC"
        return try {
            contentResolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                projection,
                selection,
                selectionArgs,
                sortOrder,
            )?.use { cursor ->
                if (!cursor.moveToFirst()) return null
                val idCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media._ID)
                val nameCol = cursor.getColumnIndexOrThrow(MediaStore.Images.Media.DISPLAY_NAME)
                val id = cursor.getLong(idCol)
                val name = cursor.getString(nameCol) ?: "screenshot.png"
                val uri = ContentUris.withAppendedId(
                    MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                    id,
                )
                uri to name
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun refreshTile() {
        val tile = qsTile ?: return
        val connected = HandoverForegroundService.connectionState() == "connected"
        tile.state = if (connected) Tile.STATE_INACTIVE else Tile.STATE_UNAVAILABLE
        if (Build.VERSION.SDK_INT >= 29) {
            tile.subtitle = if (connected) "Tap to send" else "Offline"
        }
        tile.updateTile()
    }

    private fun showToast(message: String) {
        mainHandler.post {
            Toast.makeText(applicationContext, message, Toast.LENGTH_SHORT).show()
        }
    }
}
