package org.handover.android

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Environment
import android.os.SystemClock
import android.provider.DocumentsContract
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.File
import java.util.UUID
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

/** Opt-in because this drives the English system folder picker on a disposable Dev emulator. */
class PhotoImportInstrumentedTest {
    private fun await(description: String, ready: () -> Boolean) {
        val deadline = SystemClock.uptimeMillis() + 8000
        while (!ready()) {
            if (SystemClock.uptimeMillis() >= deadline) fail(description)
            SystemClock.sleep(50)
        }
    }

    @Test fun importRetriesAfterMissingReceiptAndStopsWhenFolderAccessIsLost() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("photoPicker") == "true")
        assumeTrue(Build.HARDWARE in setOf("ranchu", "goldfish") && BuildConfig.BUILD_TYPE == "dev")
        assumeTrue(hasAllPhoneFilesAccess())
        val context = ApplicationProvider.getApplicationContext<Context>()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        val name = "Import-" + UUID.randomUUID().toString().take(8)
        val dir = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), name)
        val authority = "com.android.externalstorage.documents"
        val id = "primary:Download/$name"
        val tree = DocumentsContract.buildTreeDocumentUri(authority, id)
        val document = DocumentsContract.buildDocumentUriUsingTree(tree, "$id/fixture.jpg")
        val resolver = context.contentResolver
        val transport = NativeTransport(context)
        val prefs = transport.preferences
        val originalTree = prefs.getString("photo_import_tree", null)
        val originalPeer = prefs.getString("photo_import_peer", null)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val output = ByteArrayOutputStream()
        val peer = UUID.randomUUID().toString()
        val imports = transport.photoImports
        fun click(text: String, requireFolder: Boolean = false) {
            await("Picker did not show $text for the fixture folder") {
                val root = automation.rootInActiveWindow ?: return@await false
                if (requireFolder && root.findAccessibilityNodeInfosByText(name).isEmpty()) return@await false
                root.findAccessibilityNodeInfosByText(text).any {
                    it.text?.toString().equals(text, ignoreCase = true) && it.isEnabled &&
                        it.performAction(AccessibilityNodeInfo.ACTION_CLICK)
                }
            }
        }
        val bytes = ByteArray(8192) { it.toByte() }
        fun readUpload(): String {
            await("Missing photo upload") { output.size() > bytes.size }
            val frame = DataInputStream(output.toByteArray().inputStream())
            val header = JSONObject(String(ByteArray(frame.readInt()).also(frame::readFully), Charsets.UTF_8))
            assertEquals("photo_import", header.getString("type"))
            assertArrayEquals(bytes, frame.readBytes())
            return header.getString("transfer_id")
        }
        try {
            check(dir.mkdir())
            val photo = File(dir, "fixture.jpg")
            photo.writeBytes(bytes)
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity {
                    it.startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                        .putExtra(DocumentsContract.EXTRA_INITIAL_URI, DocumentsContract.buildDocumentUri(authority, id)), 991)
                }
                click("Use this folder", true)
                click("Allow")
                await("Folder permission missing") {
                    runCatching { resolver.takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION) }.isSuccess
                }
            }
            prefs.edit().putString("photo_import_tree", tree.toString()).putString("photo_import_peer", peer).apply()
            transport.attachOutput(socket, BufferedOutputStream(output), peer)
            transport.serverFingerprint = peer
            imports.supported = true
            imports.refresh()
            val first = readUpload()
            imports.disconnect()
            output.reset()
            imports.refresh()
            val retry = readUpload()
            assertNotEquals(first, retry)
            assertFalse(imports.acknowledge(first, true))
            assertTrue(imports.acknowledge(retry, true))
            await("Receipt missing") { imports.status.contains("1 confirmed") }
            output.reset()
            imports.refresh(verify = true)
            await("Duplicate photo") { imports.status.contains("0 confirmed") }
            assertEquals(0, output.size())
            // A provider can reuse both size and modification time for an edit.
            imports.disconnect()
            val modified = photo.lastModified()
            bytes[42] = 0
            photo.writeBytes(bytes)
            assertTrue(photo.setLastModified(modified))
            assertEquals(modified, photo.lastModified())
            imports.refresh(verify = true)
            val edit = readUpload()
            assertTrue(imports.acknowledge(edit, true))
            await("Edited photo not confirmed") { imports.status.contains("1 confirmed") }
            output.reset()
            resolver.releasePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            imports.refresh(verify = true)
            await("Lost folder access was not reported") { imports.status.startsWith("Access lost") }
            assertEquals(0, output.size())
        } finally {
            transport.stop()
            socket.close()
            context.getSharedPreferences("photo_import_receipts", Context.MODE_PRIVATE)
                .edit().remove(receiptHash(peer, document.toString(), null)).commit()
            prefs.edit().putString("photo_import_tree", originalTree).putString("photo_import_peer", originalPeer).commit()
            runCatching { resolver.releasePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
            dir.deleteRecursively()
        }
    }
}
