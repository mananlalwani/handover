package org.handover.android

import android.content.Context
import android.os.Environment
import android.provider.MediaStore
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean

/** Quota for files Handover receives into its Downloads and private legacy locations. */
internal class ReceivedDownloadQuota(private val context: Context) {
    enum class Destination { DOWNLOADS, CLIPBOARD }

    internal data class Usage(val entries: Int, val bytes: Long)

    internal class Reservation internal constructor(
        private val owner: ReceivedDownloadQuota,
        val destination: Destination,
        val bytes: Long,
    ) : AutoCloseable {
        private val finished = AtomicBoolean()

        /** Release the in-flight reservation after the destination is visible on disk. */
        fun commit() {
            if (finished.compareAndSet(false, true)) owner.release(bytes)
        }

        override fun close() {
            if (finished.compareAndSet(false, true)) owner.release(bytes)
        }
    }

    private var reservedEntries = 0
    private var reservedBytes = 0L

    @Synchronized
    fun reserve(bytes: Long, destination: Destination): Reservation? {
        if (bytes < 0) return null
        val usage = usageOnDisk()
        val free = Environment.getExternalStorageDirectory().usableSpace
        if (!ReceivedDownloadQuotaPolicy.canReserve(
                usage,
                reservedEntries,
                reservedBytes,
                bytes,
                free,
            )
        ) return null
        reservedEntries++
        reservedBytes += bytes
        return Reservation(this, destination, bytes)
    }

    @Synchronized
    private fun release(bytes: Long) {
        reservedEntries = (reservedEntries - 1).coerceAtLeast(0)
        reservedBytes = (reservedBytes - bytes).coerceAtLeast(0)
    }

    private fun usageOnDisk(): Usage {
        var entries = 0
        var bytes = 0L
        // The pre-MediaStore receiver stored public downloads here.
        val legacyRoot = File(
            context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS),
            "Handover",
        )
        runCatching {
            legacyRoot.walkTopDown().filter { it.isFile }.forEach { file ->
                entries++
                bytes = saturatedAdd(bytes, file.length())
                if (entries > ReceivedDownloadQuotaPolicy.MAX_ENTRIES ||
                    bytes > ReceivedDownloadQuotaPolicy.MAX_BYTES
                ) return Usage(entries, bytes)
            }
        }.getOrElse {
            return Usage(Int.MAX_VALUE, Long.MAX_VALUE)
        }

        if (android.os.Build.VERSION.SDK_INT >= 29) {
            val projection = arrayOf(MediaStore.MediaColumns._ID, MediaStore.MediaColumns.SIZE)
            val paths = listOf("Download/Handover/", "Download/Handover clipboard/")
            paths.forEach { path ->
                val cursor = runCatching {
                    context.contentResolver.query(
                        MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                        projection,
                        "${MediaStore.Downloads.RELATIVE_PATH}=?",
                        arrayOf(path),
                        null,
                    )
                }.getOrNull() ?: return Usage(Int.MAX_VALUE, Long.MAX_VALUE)
                cursor.use {
                    val sizeColumn = it.getColumnIndex(MediaStore.MediaColumns.SIZE)
                    while (it.moveToNext()) {
                        entries++
                        val rowBytes = if (sizeColumn >= 0) it.getLong(sizeColumn).coerceAtLeast(0) else 0
                        bytes = saturatedAdd(bytes, rowBytes)
                        if (entries > ReceivedDownloadQuotaPolicy.MAX_ENTRIES ||
                            bytes > ReceivedDownloadQuotaPolicy.MAX_BYTES
                        ) return Usage(entries, bytes)
                    }
                }
            }
        }
        return Usage(entries, bytes)
    }

    private fun saturatedAdd(left: Long, right: Long): Long =
        if (right > Long.MAX_VALUE - left) Long.MAX_VALUE else left + right
}

internal object ReceivedDownloadQuotaPolicy {
    const val MAX_ENTRIES = 128
    const val MAX_BYTES = 2L * 1024 * 1024 * 1024
    const val FREE_SPACE_RESERVE_BYTES = 256L * 1024 * 1024

    fun canReserve(
        usage: ReceivedDownloadQuota.Usage,
        reservedEntries: Int,
        reservedBytes: Long,
        requestedBytes: Long,
        freeBytes: Long,
    ): Boolean {
        if (usage.entries < 0 || usage.bytes < 0 || reservedEntries < 0 || reservedBytes < 0 || requestedBytes < 0) {
            return false
        }
        val entries = usage.entries.toLong() + reservedEntries + 1
        val bytes = saturatedAdd(saturatedAdd(usage.bytes, reservedBytes), requestedBytes)
        return entries <= MAX_ENTRIES && bytes <= MAX_BYTES &&
            freeBytes >= FREE_SPACE_RESERVE_BYTES &&
            saturatedAdd(reservedBytes, requestedBytes) <= freeBytes - FREE_SPACE_RESERVE_BYTES
    }

    private fun saturatedAdd(left: Long, right: Long): Long =
        if (right > Long.MAX_VALUE - left) Long.MAX_VALUE else left + right
}
