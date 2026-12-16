package org.handover.android

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.Settings
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest
import java.util.concurrent.Executors

data class PendingUpdate(val uri: Uri, val versionCode: Long, val versionName: String)

/** Verifies an APK using Android's package parser and the certificate already
 * trusted for this installed app. Verified updates are copied into app-private
 * storage so public download folders cannot be swapped before installation. */
object AppUpdater {
    private const val PREFS = "handover_updates"
    private const val URI = "uri"
    private const val SHA256 = "sha256"
    private const val VERSION_CODE = "version_code"
    private const val VERSION_NAME = "version_name"
    private const val RECONNECT = "reconnect_after_update"
    private const val MAX_APK_BYTES = 100L * 1024 * 1024
    private const val STAGED_APK_NAME = "pending-update.apk"
    private val worker = Executors.newSingleThreadExecutor { r ->
        Thread(r, "handover-app-updater").apply { isDaemon = true }
    }
    private val mainHandler = Handler(Looper.getMainLooper())

    fun inspectAsync(context: Context, uri: Uri, onResult: (PendingUpdate?) -> Unit) {
        val appContext = context.applicationContext
        worker.execute {
            val result = runCatching { inspectAndRemember(appContext, uri) }.getOrNull()
            onResult(result)
        }
    }

    fun pendingAsync(context: Context, onResult: (PendingUpdate?) -> Unit) {
        val appContext = context.applicationContext
        worker.execute {
            val result = runCatching { pending(appContext) }.getOrNull()
            mainHandler.post { onResult(result) }
        }
    }

    fun inspectAndInstallAsync(context: Context, uri: Uri, onResult: (Boolean) -> Unit) {
        val appContext = context.applicationContext
        worker.execute {
            val verified = runCatching { inspectAndRemember(appContext, uri) }.getOrNull()
            mainHandler.post {
                if (verified == null) {
                    onResult(false)
                } else {
                    val launched = runCatching {
                        requestInstall(context, verified)
                        true
                    }.getOrDefault(false)
                    onResult(launched)
                }
            }
        }
    }

    private fun stagedApkFile(context: Context): File =
        File(File(context.filesDir, "updates"), STAGED_APK_NAME)

    private fun deleteManagedPackage(context: Context, rawUri: String?) {
        runCatching { stagedApkFile(context).delete() }
        val uri = rawUri?.let(Uri::parse) ?: return
        runCatching { context.contentResolver.delete(uri, null, null) }
    }

    private fun sha256(file: File): String? = runCatching {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(64 * 1024)
            while (true) {
                val read = input.read(buffer)
                if (read < 0) break
                if (read > 0) digest.update(buffer, 0, read)
            }
        }
        digest.digest().toHexString()
    }.getOrNull()

    private fun copyBoundedAndHash(input: java.io.InputStream, output: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(64 * 1024)
        var total = 0L
        output.outputStream().use { out ->
            while (true) {
                val read = input.read(buffer)
                if (read < 0) break
                if (read == 0) continue
                total += read
                if (total > MAX_APK_BYTES) throw IOException("APK exceeds maximum size")
                out.write(buffer, 0, read)
                digest.update(buffer, 0, read)
            }
        }
        if (total == 0L) throw IOException("Empty APK")
        return digest.digest().toHexString()
    }

    @Suppress("DEPRECATION")
    private fun packageInfo(context: Context, path: String) =
        context.packageManager.getPackageArchiveInfo(
            path,
            if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES
            else PackageManager.GET_SIGNATURES,
        )

    @Suppress("DEPRECATION")
    private fun certificates(info: android.content.pm.PackageInfo): Set<String> =
        if (Build.VERSION.SDK_INT >= 28) {
            val signing = info.signingInfo ?: return emptySet()
            val signatures = if (signing.hasMultipleSigners()) signing.apkContentsSigners
                else signing.signingCertificateHistory
            signatures.map { it.toCharsString() }.toSet()
        } else info.signatures.orEmpty().map { it.toCharsString() }.toSet()

    @Suppress("DEPRECATION")
    private fun versionCode(info: android.content.pm.PackageInfo): Long =
        if (Build.VERSION.SDK_INT >= 28) info.longVersionCode else info.versionCode.toLong()

    @Synchronized
    fun inspectAndRemember(context: Context, uri: Uri): PendingUpdate? {
        val updatesDir = File(context.filesDir, "updates")
        if (!updatesDir.isDirectory && !updatesDir.mkdirs()) return null
        val temporary = File.createTempFile("handover-update-", ".apk", updatesDir)
        return try {
            val digest = runCatching {
                context.contentResolver.openInputStream(uri)?.use { input ->
                    copyBoundedAndHash(input, temporary)
                }
            }.getOrNull() ?: return null
            val candidate = packageInfo(context, temporary.absolutePath) ?: return null
            val installed = context.packageManager.getPackageInfo(
                context.packageName,
                if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES
                else PackageManager.GET_SIGNATURES,
            )
            if (candidate.packageName != context.packageName ||
                versionCode(candidate) <= versionCode(installed) ||
                certificates(candidate) != certificates(installed)
            ) return null
            val candidateCode = versionCode(candidate)
            val preferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            val existingCode = preferences.getLong(VERSION_CODE, 0)
            if (existingCode > candidateCode && stagedApkFile(context).isFile) {
                return pending(context)
            }
            val staged = stagedApkFile(context)
            Files.move(temporary.toPath(), staged.toPath(), StandardCopyOption.REPLACE_EXISTING)
            val privateUri = FileProvider.getUriForFile(context, "${context.packageName}.updates", staged)
            PendingUpdate(privateUri, candidateCode, candidate.versionName.orEmpty()).also { update ->
                val previous = preferences.getString(URI, null)
                if (previous != null && previous != privateUri.toString()) {
                    runCatching { context.contentResolver.delete(Uri.parse(previous), null, null) }
                }
                preferences.edit()
                    .putString(URI, privateUri.toString())
                    .putString(SHA256, digest)
                    .putLong(VERSION_CODE, update.versionCode)
                    .putString(VERSION_NAME, update.versionName)
                    // Package-replaced broadcasts are not reliable on every
                    // OEM. Preserve this marker across installation; while the
                    // APK remains pending it is suppressed by reconnectNeeded.
                    .putBoolean(RECONNECT, true)
                    .apply()
            }
        } finally {
            temporary.delete()
        }
    }

    private var lastVerifiedDownload: Map<String, Pair<String, Long>>? = null

    /** Recover detection if the transfer notification was dismissed or the
     * app was closed when the APK arrived. Only scans Handover's directory. */
    @Synchronized
    fun scanDownloads(context: Context, automatic: Boolean = false): PendingUpdate? {
        if (Build.VERSION.SDK_INT < 29) return null
        // A MediaStore reset invalidates generation numbers. Never bypass
        // private-file verification or suppress a user-requested rescan.
        val generation = if (Build.VERSION.SDK_INT >= 30 && automatic) runCatching {
            MediaStore.getExternalVolumeNames(context).associateWith { volume ->
                MediaStore.getVersion(context, volume) to MediaStore.getGeneration(context, volume)
            }.takeIf { it.isNotEmpty() }
        }.getOrNull() else null
        if (generation != null && generation == lastVerifiedDownload) {
            pending(context)?.let { return it }
        }
        val projection = arrayOf(MediaStore.Downloads._ID)
        var best: PendingUpdate? = null
        var inspected = 0
        context.contentResolver.query(
            MediaStore.Downloads.EXTERNAL_CONTENT_URI, projection,
            "${MediaStore.Downloads.RELATIVE_PATH}=? AND ${MediaStore.Downloads.DISPLAY_NAME} LIKE ?",
            arrayOf("${android.os.Environment.DIRECTORY_DOWNLOADS}/Handover/", "%.apk"),
            "${MediaStore.Downloads.DATE_ADDED} DESC",
        )?.use { cursor ->
            val idIndex = cursor.getColumnIndexOrThrow(MediaStore.Downloads._ID)
            while (cursor.moveToNext() && inspected < 8) {
                inspected++
                val uri = Uri.withAppendedPath(MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                    cursor.getLong(idIndex).toString())
                val candidate = inspectAndRemember(context, uri)
                if (candidate != null && (best == null || candidate.versionCode > best.versionCode)) {
                    best = candidate
                }
            }
        }
        lastVerifiedDownload = if (best != null) generation else null
        return best
    }

    fun pending(context: Context): PendingUpdate? {
        val preferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val rawUri = preferences.getString(URI, null) ?: return null
        val uri = Uri.parse(rawUri)
        val expectedSha = preferences.getString(SHA256, null)
        val staged = stagedApkFile(context)
        val update = PendingUpdate(uri, preferences.getLong(VERSION_CODE, 0),
            preferences.getString(VERSION_NAME, "").orEmpty())
        @Suppress("DEPRECATION")
        val installed = context.packageManager.getPackageInfo(context.packageName, 0)
        val installedCode = if (Build.VERSION.SDK_INT >= 28) installed.longVersionCode
            else installed.versionCode.toLong()
        if (update.versionCode <= installedCode) {
            deleteManagedPackage(context, rawUri)
            preferences.edit().remove(URI).remove(SHA256).remove(VERSION_CODE).remove(VERSION_NAME).apply()
            return null
        }
        val expectedUri = runCatching {
            FileProvider.getUriForFile(context, "${context.packageName}.updates", staged)
        }.getOrNull()
        if (expectedSha == null || !staged.isFile || expectedUri != uri || sha256(staged) != expectedSha) {
            preferences.edit().remove(URI).remove(SHA256).remove(VERSION_CODE).remove(VERSION_NAME).apply()
            runCatching { staged.delete() }
            return null
        }
        return update
    }

    fun installIntent(context: Context, update: PendingUpdate): Intent =
        Intent(Intent.ACTION_VIEW).setDataAndType(update.uri, "application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)

    fun requestInstall(context: Context, update: PendingUpdate) {
        if (!context.packageManager.canRequestPackageInstalls()) {
            context.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${context.packageName}")))
        } else {
            context.startActivity(installIntent(context, update))
        }
    }

    fun markReconnectNeeded(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(RECONNECT, true).apply()
    }

    fun reconnectNeeded(context: Context): Boolean {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        if (!prefs.getBoolean(RECONNECT, false)) return false
        if (!prefs.contains(URI)) return true
        // Status refreshes must not hash an entire staged APK on the UI thread.
        // Installation still requires full verification through pending().
        @Suppress("DEPRECATION")
        val installed = context.packageManager.getPackageInfo(context.packageName, 0)
        return prefs.getLong(VERSION_CODE, 0) <= versionCode(installed)
    }

    fun clearReconnectNeeded(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(RECONNECT, false).apply()
    }
}
