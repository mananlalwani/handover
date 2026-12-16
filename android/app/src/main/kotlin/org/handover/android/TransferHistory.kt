package org.handover.android

import android.content.Context
import android.content.Intent
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

data class TransferRecord(
    val id: String,
    val kind: String,
    val name: String,
    val uri: Uri?,
    val status: String,
    val timestamp: Long,
    val reason: String? = null,
)

object TransferHistory {
    private const val PREFS = "handover_transfers"
    private const val RECORDS = "records"
    private const val LIMIT = 64

    private val failureMessages = mapOf(
        "size_limit" to "File exceeds the 100 MiB limit.",
        "permission_required" to "Read access to this file was denied.",
        "unreadable" to "File could not be read.",
        "invalid_resource" to "File could not be read.",
        "name_changed" to "File name changed. Select the file again.",
        "source_changed" to "File changed while sending. Select it again.",
        "queue_full" to "Transfer queue is full. Try this file again.",
        "disconnected" to "Desktop disconnected before completion.",
        "peer_changed" to "Paired desktop changed. Confirm the destination again.",
        "storage" to "Desktop could not save the file.",
        "rejected" to "Desktop rejected this transfer.",
        "interrupted" to "Transfer interrupted. Completion was not confirmed.",
        "transport" to "Transfer interrupted. Completion was not confirmed.",
        "timed_out" to "Timed out before completion was confirmed.",
    )

    fun failureMessage(reason: String?): String =
        failureMessages[reason] ?: "Transfer failed. No further details were provided."

    @Synchronized
    fun add(context: Context, kind: String, name: String, uri: Uri?, status: String = "received") {
        save(context, listOf(TransferRecord(
            UUID.randomUUID().toString(), kind, name, uri, status, System.currentTimeMillis(),
        )) + read(context))
    }

    /** Adds or updates an outgoing transfer using only metadata supplied by the transport. */
    @Synchronized
    fun recordResult(
        context: Context,
        transferId: String,
        status: String,
        kind: String?,
        name: String?,
        uri: Uri?,
        reason: String? = null,
    ) {
        if (transferId.isBlank() || status !in setOf("accepted", "completed", "failed")) return
        val records = read(context).toMutableList()
        val index = records.indexOfFirst { it.id == transferId }
        val previous = records.getOrNull(index)
        if (status == "accepted" && previous?.status in setOf("completed", "failed")) return
        val record = TransferRecord(
            transferId,
            kind?.takeIf(String::isNotBlank) ?: previous?.kind ?: "transfer",
            name?.takeIf(String::isNotBlank) ?: previous?.name ?: transferId,
            uri ?: previous?.uri,
            status,
            System.currentTimeMillis(),
            if (status == "failed") reason?.takeIf(failureMessages::containsKey) ?: previous?.reason else null,
        )
        if (index >= 0) records.removeAt(index)
        save(context, listOf(record) + records)
    }

    @Synchronized
    internal fun snapshot(context: Context): String =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(RECORDS, "[]") ?: "[]"

    fun read(context: Context): List<TransferRecord> = parse(snapshot(context))

    internal fun parse(snapshot: String): List<TransferRecord> = runCatching {
        val json = JSONArray(snapshot)
        (0 until json.length()).mapNotNull { index ->
            val item = json.optJSONObject(index) ?: return@mapNotNull null
            TransferRecord(
                item.optString("id").ifEmpty { "legacy-$index-${item.optString("name").hashCode()}" },
                item.optString("kind", "file"),
                item.optString("name", "unnamed"),
                item.optString("uri").takeIf { it.isNotEmpty() && it != "null" }?.let(Uri::parse),
                item.optString("status", "received"),
                item.optLong("timestamp", 0L),
                item.optString("reason").takeIf { item.optString("status") == "failed" && it in failureMessages },
            )
        }
    }.getOrDefault(emptyList())

    @Synchronized
    fun remove(context: Context, id: String) = save(context, read(context).filterNot { it.id == id })

    @Synchronized
    fun clear(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        .edit().remove(RECORDS).apply()

    fun open(context: Context, record: TransferRecord, onComplete: ((Boolean) -> Unit)? = null): Boolean {
        val uri = record.uri ?: run { onComplete?.invoke(false); return false }
        if (record.kind == "url" && !isOpenableUrl(uri)) { onComplete?.invoke(false); return false }
        val mime = if (record.kind == "url") null else (context.contentResolver.getType(uri) ?: "application/octet-stream")
        val isApk = record.kind != "url" && (
            record.name.endsWith(".apk", ignoreCase = true) ||
                mime.equals("application/vnd.android.package-archive", ignoreCase = true)
            )
        if (isApk) {
            AppUpdater.inspectAndInstallAsync(context, uri) { launched ->
                onComplete?.invoke(launched)
            }
            return true
        }
        val flags = Intent.FLAG_ACTIVITY_NEW_TASK or
            if (record.kind == "url") 0 else Intent.FLAG_GRANT_READ_URI_PERMISSION
        val opened = runCatching {
            val intent = if (record.kind == "url") {
                Intent(Intent.ACTION_VIEW).setData(uri)
            } else {
                Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime)
            }
            context.startActivity(intent.addFlags(flags))
            true
        }.getOrDefault(false)
        onComplete?.invoke(opened)
        return opened
    }

    internal fun isOpenableUrl(uri: Uri): Boolean =
        isOpenableUrlValue(uri.scheme)

    internal fun isOpenableUrlValue(scheme: String?): Boolean =
        scheme?.lowercase() == "http" || scheme?.lowercase() == "https"

    private fun save(context: Context, records: List<TransferRecord>) {
        val json = JSONArray()
        records.take(LIMIT).forEach { record ->
            json.put(JSONObject().put("id", record.id).put("kind", record.kind)
                .put("name", record.name).put("status", record.status)
                .put("timestamp", record.timestamp).apply {
                    record.uri?.let { put("uri", it.toString()) }
                    record.reason?.let { put("reason", it) }
                })
        }
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString(RECORDS, json.toString()).apply()
    }
}
