package org.handover.android

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.ContactsContract
import android.util.Base64
import androidx.core.content.FileProvider
import java.io.File
import org.json.JSONArray
import org.json.JSONObject

/** Explicit developer diagnostic. The caller chooses where to share the transient dump. */
object ContactsDump {
    fun export(context: Context): Uri? = runCatching {
        val root = JSONObject()
        root.put("contacts", query(context.contentResolver, ContactsContract.Contacts.CONTENT_URI))
        root.put("data", query(context.contentResolver, ContactsContract.Data.CONTENT_URI))
        val directory = File(context.cacheDir, "diagnostics")
        if (!directory.isDirectory && !directory.mkdirs()) return@runCatching null
        val file = File(directory, "handover-contact-provider-dump.json")
        file.writeBytes(root.toString(2).toByteArray(Charsets.UTF_8))
        FileProvider.getUriForFile(context, "${context.packageName}.updates", file)
    }.getOrNull()

    private fun query(resolver: ContentResolver, uri: Uri): JSONArray {
        val rows = JSONArray()
        resolver.query(uri, null, null, null, null)?.use { cursor ->
            val columns = cursor.columnNames
            while (cursor.moveToNext()) {
                val row = JSONObject()
                for (index in columns.indices) {
                    if (cursor.isNull(index)) {
                        row.put(columns[index], JSONObject.NULL)
                    } else when (cursor.getType(index)) {
                        android.database.Cursor.FIELD_TYPE_BLOB -> row.put(
                            columns[index], Base64.encodeToString(cursor.getBlob(index), Base64.NO_WRAP),
                        )
                        android.database.Cursor.FIELD_TYPE_FLOAT -> row.put(columns[index], cursor.getDouble(index))
                        android.database.Cursor.FIELD_TYPE_INTEGER -> row.put(columns[index], cursor.getLong(index))
                        else -> row.put(columns[index], cursor.getString(index))
                    }
                }
                rows.put(row)
            }
        }
        return rows
    }
}
