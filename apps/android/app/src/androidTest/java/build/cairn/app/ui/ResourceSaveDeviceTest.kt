package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class ResourceSaveDeviceTest : ResourceSaveCases() {
    override fun captureFailure(name: String) {
        compose.waitForIdle()
        saveDeviceScreenshot("resource-save/$name.png")
    }
}
