package org.handover.android

import androidx.test.core.app.ApplicationProvider
import androidx.core.content.FileProvider
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test

/** APK fixtures are injected into the Dev app's own update directory on a disposable emulator. */
class DevUpdateInstrumentedTest {
    @Test fun verifiesDevUpdatesAndPreservesTheDeviceIdentity() {
        assumeTrue(BuildConfig.BUILD_TYPE == "dev")
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val directory = java.io.File(context.filesDir, "updates")
        assumeTrue(java.io.File(directory, "candidate.apk").isFile)
        fun uri(name: String) = FileProvider.getUriForFile(context, "${context.packageName}.updates", java.io.File(directory, name))
        assertNull(AppUpdater.inspectAndRemember(context, uri("stable.apk")))
        assertNull(AppUpdater.inspectAndRemember(context, uri("wrong-key.apk")))
        assertNotNull(AppUpdater.inspectAndRemember(context, uri("candidate.apk")))
        val identity = DeviceIdentityStore(context).deviceId
        val preferences = context.getSharedPreferences("dev_update_fixture", android.content.Context.MODE_PRIVATE)
        val previous = preferences.getString("identity", null)
        if (previous != null) assertEquals(previous, identity)
        preferences.edit().putString("identity", identity).commit()
    }
    @Test fun identitySurvivesAnInPlaceUpdate() {
        assumeTrue(BuildConfig.BUILD_TYPE == "dev")
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val previous = context.getSharedPreferences("dev_update_fixture", android.content.Context.MODE_PRIVATE).getString("identity", null)
        assumeTrue(previous != null)
        assertEquals(previous, DeviceIdentityStore(context).deviceId)
    }
}
