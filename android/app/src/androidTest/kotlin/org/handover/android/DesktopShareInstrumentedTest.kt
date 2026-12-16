package org.handover.android

import android.content.ComponentName
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import androidx.core.content.FileProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.json.JSONObject
import java.io.BufferedOutputStream
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.File
import java.util.UUID
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

@RunWith(AndroidJUnit4::class)
class DesktopShareInstrumentedTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val photo = Uri.parse("content://photos.example/item/1")

    @Test fun launchOnlyResolvesInstalledLauncherActivities() {
        val intent = requireNotNull(ContinuePage.launcherIntent(context, context.packageName))
        assertEquals(Intent.ACTION_MAIN, intent.action)
        assertTrue(intent.hasCategory(Intent.CATEGORY_LAUNCHER))
        assertEquals(context.packageName, intent.component?.packageName)
        assertNull(intent.data)
        assertNull(intent.extras)
        assertEquals(context.getString(R.string.app_name), ContinuePage.launcherAppName(context, context.packageName))
        assertEquals("org.example.missing_1412", ContinuePage.launcherAppName(context, "org.example.missing_1412"))
        assertNull(ContinuePage.launcherIntent(context, "org.example.missing_1412"))
        assertNull(ContinuePage.launcherIntent(context, "intent://launch"))
        assertNull(ContinuePage.launcherIntent(context, context.packageName + "/.MainActivity"))
    }

    @Test fun chooserOffersOnlyTheReceivedFileForReading() {
        val chooser = receivedFileChooser(photo, "image/jpeg")
        assertEquals(Intent.ACTION_CHOOSER, chooser.action)
        @Suppress("DEPRECATION")
        val send = requireNotNull(chooser.getParcelableExtra<Intent>(Intent.EXTRA_INTENT))
        assertEquals(Intent.ACTION_SEND, send.action)
        assertEquals("image/jpeg", send.type)
        assertEquals(1, send.clipData!!.itemCount)
        assertEquals(photo, send.clipData!!.getItemAt(0).uri)
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, send.flags)
        assertTrue(runCatching { receivedFileChooser(Uri.parse("file:///private"), "text/plain") }.isFailure)
    }

    private fun single(uri: Uri) = Intent(Intent.ACTION_SEND)
        .setType("image/jpeg").putExtra(Intent.EXTRA_STREAM, uri)

    private fun multiple(uris: List<Uri>) = Intent(Intent.ACTION_SEND_MULTIPLE)
        .setType("image/*").putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))

    private fun picked(uris: List<Uri>) = Intent().apply {
        clipData = ClipData.newRawUri("Selected files", uris.first()).apply {
            uris.drop(1).forEach { addItem(ClipData.Item(it)) }
        }
    }

    @Test fun pageShareKeepsTitleFragmentAndRejectsStaleActions() {
        val url = "https://example.org/path#chapter"
        val intent = Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_TEXT, url)
            .putExtra(Intent.EXTRA_SUBJECT, "Chapter")
        val share = DesktopShare.fromIntent(intent) as DesktopShare.Url
        assertEquals(url, share.value)
        assertEquals("Chapter", share.serviceIntents(context).single().getStringExtra(Intent.EXTRA_TITLE))
        assertFalse(ContinuePage.isWebPage("https://username@example.org/"))
        assertFalse(ContinuePage.isWebPage("intent://launch"))
        val prefs = context.getSharedPreferences("handover_native_peers", Context.MODE_PRIVATE)
        val saved = prefs.getString(NativeTransport.PIN_KEY, null)
        try {
            prefs.edit().putString(NativeTransport.PIN_KEY, "test-peer").commit()
            ContinuePage.receive(context, "test-peer", url, "First")
            val first = ContinuePage.current(context)!!
            ContinuePage.receive(context, "test-peer", url, "Second")
            ContinuePage.dismiss(context, first.id)
            assertEquals("Second", ContinuePage.current(context)?.title)
            prefs.edit().remove(NativeTransport.PIN_KEY).commit()
            assertNull(ContinuePage.current(context))
        } finally {
            ContinuePage.clear(context)
            prefs.edit().putString(NativeTransport.PIN_KEY, saved).commit()
        }
    }

    @Test fun filePickerAllowsMultipleOpenableFilesAndSingleResultsStillWork() {
        val picker = DesktopShare.filePickerIntent()
        assertEquals(Intent.ACTION_GET_CONTENT, picker.action)
        assertEquals("*/*", picker.type)
        assertTrue(picker.hasCategory(Intent.CATEGORY_OPENABLE))
        assertTrue(picker.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false))
        assertTrue(picker.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
        assertEquals(listOf(photo), DesktopShare.fromPickerResult(Intent().setData(photo))!!.uris)
        assertEquals(listOf(photo), DesktopShare.fromPickerResult(picked(listOf(photo)))!!.uris)
        assertNull(DesktopShare.fromPickerResult(null))
        assertNull(DesktopShare.fromPickerResult(Intent()))
    }

    @Test fun pickerBatchRetainsEverySelectionWithoutRepeatingTheDataUri() {
        val second = Uri.parse("content://files.example/document/2")
        val result = picked(listOf(photo, second)).setData(photo)
        val share = DesktopShare.fromPickerResult(result)!!
        assertEquals(listOf(photo, second), share.uris)
        val names = listOf("photo.jpg", "notes.txt")
        val services = share.serviceIntents(context, "paired-desktop", names)
        services.forEachIndexed { index, service ->
            assertEquals(share.uris[index], service.getParcelableExtra<Uri>(HandoverForegroundService.EXTRA_URI))
            assertEquals(share.uris[index], service.clipData!!.getItemAt(0).uri)
            assertTrue(service.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
            assertEquals("paired-desktop", service.getStringExtra(HandoverForegroundService.EXTRA_EXPECTED_PEER))
            assertEquals(names[index], service.getStringExtra(HandoverForegroundService.EXTRA_NAME))
        }
    }

    @Test fun invalidOrOversizedPickerBatchIsRejectedAsAWhole() {
        assertNotNull(DesktopShare.fromPickerResult(picked(List(32) { photo })))
        assertNull(DesktopShare.fromPickerResult(picked(List(33) { photo })))
        assertNull(DesktopShare.fromPickerResult(picked(listOf(photo, Uri.parse("file:///private")))))
        assertNull(DesktopShare.fromPickerResult(Intent().setData(Uri.parse("content:///missing-authority"))))
        val mixed = picked(listOf(photo)).apply { clipData!!.addItem(ClipData.Item("text without a file")) }
        assertNull(DesktopShare.fromPickerResult(mixed.setData(photo)))
    }

    @Test fun selectedFilesKeepSeparateTransferIdsAndUninterleavedContents() {
        val directory = File(context.filesDir, "updates/multi-file-${UUID.randomUUID()}")
        val history = context.getSharedPreferences("handover_transfers", Context.MODE_PRIVATE)
        val previous = history.getString("records", null)
        val transport = NativeTransport(context)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val output = ByteArrayOutputStream()
        val bodies = listOf("notes from the phone".toByteArray(), ByteArray(50_000) { (it % 251).toByte() }, byteArrayOf())
        val names = listOf("notes.txt", "photo.bin", "empty.txt")
        try {
            assertTrue(directory.mkdirs())
            val uris = names.mapIndexed { index, name ->
                val file = File(directory, name).apply { writeBytes(bodies[index]) }
                FileProvider.getUriForFile(context, "${context.packageName}.updates", file)
            }
            val share = DesktopShare.fromPickerResult(picked(uris))!!
            transport.attachOutput(socket, BufferedOutputStream(output), "paired-desktop")
            transport.serverFingerprint = "paired-desktop"
            share.serviceIntents(context, "paired-desktop", names).forEach { service ->
                assertTrue(transport.shareFile(
                    service.getParcelableExtra<Uri>(HandoverForegroundService.EXTRA_URI)!!,
                    service.getStringExtra(HandoverForegroundService.EXTRA_EXPECTED_PEER)!!,
                    service.getStringExtra(HandoverForegroundService.EXTRA_NAME)!!,
                ))
            }
            transport.writerExecutor.submit {}.get(5, TimeUnit.SECONDS)
            val input = DataInputStream(ByteArrayInputStream(output.toByteArray()))
            val ids = mutableSetOf<String>()
            names.forEachIndexed { index, name ->
                val length = input.readInt()
                assertTrue(length in 1..65_536)
                val header = ByteArray(length).also(input::readFully)
                val frame = JSONObject(header.toString(Charsets.UTF_8))
                assertEquals("share_file", frame.getString("type"))
                assertEquals(name, frame.getString("name"))
                assertEquals(bodies[index].size.toLong(), frame.getLong("size"))
                val id = frame.getString("transfer_id")
                assertTrue(NativeTransport.isTransferId(id))
                assertTrue("Each file needs a distinct transfer ID", ids.add(id))
                val body = ByteArray(bodies[index].size).also(input::readFully)
                assertArrayEquals(bodies[index], body)
            }
            assertEquals(-1, input.read())
            assertEquals("Completion still requires a result from the desktop", ids, transport.pendingTransfers.keys.toSet())
            assertEquals(ids.size, transport.transferExpiry.queue.size)
            ids.forEach { transport.completeTransfer(it, "completed", null) }
            assertTrue(transport.transferExpiry.queue.isEmpty())
            val session = requireNotNull(transport.pairedOutput())
            val reused = ids.first()
            assertEquals(reused, transport.registerTransfer(session, "file", "retry", null, reused))
            val deadline = transport.pendingTransfers.getValue(reused).timeout
            (deadline as Runnable).run()
            assertTrue(transport.pendingTransfers.isEmpty())
            assertTrue(socket.isClosed)
        } finally {
            transport.stop()
            socket.close()
            directory.deleteRecursively()
            history.edit().apply {
                if (previous == null) remove("records") else putString("records", previous)
            }.commit()
        }
    }

    @Test fun unreadableAndOversizedFilesDoNotPreventLaterFilesFromSending() {
        val directory = File(context.filesDir, "updates/mixed-files-${UUID.randomUUID()}")
        val history = context.getSharedPreferences("handover_transfers", Context.MODE_PRIVATE)
        val previous = history.getString("records", null)
        val transport = NativeTransport(context)
        val socket = SSLContext.getDefault().socketFactory.createSocket() as SSLSocket
        val output = ByteArrayOutputStream()
        try {
            assertTrue(directory.mkdirs())
            TransferHistory.clear(context)
            fun uri(file: File) = FileProvider.getUriForFile(context, "${context.packageName}.updates", file)
            val large = File(directory, "large.bin")
            java.io.RandomAccessFile(large, "rw").use { it.setLength(NativeTransport.MAX_FILE_BYTES + 1) }
            val removed = File(directory, "removed.txt").apply { writeText("selected then removed") }
            val valid = File(directory, "valid.txt").apply { writeText("original bytes") }
            transport.attachOutput(socket, BufferedOutputStream(output), "paired-desktop")
            transport.serverFingerprint = "paired-desktop"
            assertFalse(transport.shareFile(uri(large), "paired-desktop", large.name))
            // Deleting after queueing leaves metadata valid but the source
            // unreadable when the serialized writer reaches it.
            val release = java.util.concurrent.CountDownLatch(1)
            transport.writerExecutor.execute { release.await(5, TimeUnit.SECONDS) }
            try {
                assertTrue(transport.shareFile(uri(removed), "paired-desktop", removed.name))
                assertTrue(removed.delete())
                assertTrue(transport.shareFile(uri(valid), "paired-desktop", valid.name))
            } finally { release.countDown() }
            transport.writerExecutor.submit {}.get(10, TimeUnit.SECONDS)
            val input = DataInputStream(ByteArrayInputStream(output.toByteArray()))
            val header = JSONObject(ByteArray(input.readInt()).also(input::readFully).toString(Charsets.UTF_8))
            assertEquals(valid.name, header.getString("name"))
            assertArrayEquals(valid.readBytes(), ByteArray(header.getInt("size")).also(input::readFully))
            assertEquals(-1, input.read())
            assertFalse("A source rejected before its frame must not disconnect other files", socket.isClosed)
            val records = TransferHistory.read(context).associateBy { it.name }
            assertEquals("size_limit", records[large.name]!!.reason)
            assertEquals("unreadable", records[removed.name]!!.reason)
            assertEquals("accepted", records[valid.name]!!.status)
            transport.handle(JSONObject().put("type", "share_result").put("protocol", 1)
                .put("transfer_id", header.getString("transfer_id")).put("status", "completed"),
                java.io.BufferedInputStream(ByteArrayInputStream(byteArrayOf())))
            val updated = TransferHistory.read(context).associateBy { it.name }
            assertEquals("completed", updated[valid.name]!!.status)
            assertEquals("failed", updated[removed.name]!!.status)
            assertEquals("failed", updated[large.name]!!.status)
        } finally {
            transport.stop()
            socket.close()
            directory.deleteRecursively()
            history.edit().apply { if (previous == null) remove("records") else putString("records", previous) }.commit()
        }
    }

    @Test fun sharesheetHasOneNamedTargetForSingleAndMultipleFilesAndLinks() {
        for (intent in listOf(single(photo), multiple(listOf(photo)),
            Intent(Intent.ACTION_SEND).setType("text/plain"))) {
            intent.setPackage(context.packageName)
            val matches = context.packageManager.queryIntentActivities(intent, PackageManager.MATCH_DEFAULT_ONLY)
            assertEquals(1, matches.size)
            assertEquals("${MainActivity::class.java.packageName}.SendToPc", matches.single().activityInfo.name)
            assertEquals(context.getString(R.string.send_to_pc), matches.single().loadLabel(context.packageManager).toString())
        }
        val launcher = context.packageManager.getActivityInfo(
            ComponentName(context, MainActivity::class.java), 0)
        assertEquals(context.getString(R.string.app_name), launcher.loadLabel(context.packageManager).toString())
    }

    @Test fun streamsTakePrecedenceOverAccompanyingTextAndKeepReadGrants() {
        val intent = single(photo).putExtra(Intent.EXTRA_TEXT, "https://example.com")
        val share = DesktopShare.fromIntent(intent) as DesktopShare.Files
        assertEquals(listOf(photo), share.uris)
        val service = share.serviceIntents(context).single()
        assertEquals(HandoverForegroundService.ACTION_SHARE_FILE, service.action)
        assertEquals(photo, service.getParcelableExtra<Uri>(HandoverForegroundService.EXTRA_URI))
        assertEquals(photo, service.clipData!!.getItemAt(0).uri)
        assertTrue(service.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
        assertEquals(ComponentName(context, HandoverForegroundService::class.java), service.component)
    }

    @Test fun multipleFilesRetainOrderAndRejectInvalidBatchBeforeSending() {
        val second = Uri.parse("content://files.example/document/2")
        val share = DesktopShare.fromIntent(multiple(listOf(photo, second))) as DesktopShare.Files
        assertEquals(listOf(photo, second), share.serviceIntents(context).map {
            it.getParcelableExtra<Uri>(HandoverForegroundService.EXTRA_URI)
        })
        assertNotNull(DesktopShare.fromIntent(multiple(List(32) { photo })))
        assertNull(DesktopShare.fromIntent(multiple(List(33) { photo })))
        assertNull(DesktopShare.fromIntent(multiple(emptyList())))
        assertNull(DesktopShare.fromIntent(multiple(listOf(photo, Uri.parse("file:///data/user/0/private")))))
        assertNull(DesktopShare.fromIntent(single(Uri.parse("content:///missing-authority"))))
        assertNull(DesktopShare.fromIntent(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, "bad")))
    }

    @Test fun urlsUseExistingProtocolAndUnsupportedTextIsRejected() {
        fun text(value: CharSequence) = Intent(Intent.ACTION_SEND)
            .setType("text/plain").putExtra(Intent.EXTRA_TEXT, value)
        val share = DesktopShare.fromIntent(text(StringBuilder(" https://example.com/path?q=1 ")))!!
        val service = share.serviceIntents(context).single()
        assertEquals(HandoverForegroundService.ACTION_SHARE_URL, service.action)
        assertEquals("https://example.com/path?q=1", service.getStringExtra(HandoverForegroundService.EXTRA_URL))
        assertNull(DesktopShare.fromIntent(text("some plain text")))
        assertNull(DesktopShare.fromIntent(text("javascript:alert(1)")))
        assertNull(DesktopShare.fromIntent(Intent(Intent.ACTION_VIEW).setData(photo)))
    }
}
