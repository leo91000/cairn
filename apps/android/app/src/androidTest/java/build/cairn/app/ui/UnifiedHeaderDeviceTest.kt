package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class UnifiedHeaderDeviceTest : UnifiedHeaderCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        // Emulator frames can reach the screen after Compose reports idle.
        Thread.sleep(2000)
        saveDeviceScreenshot("header-screenshots/$name.png")
    }
}
