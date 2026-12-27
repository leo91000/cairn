package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class PluginsDeviceTest : PluginsCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        // Let the render thread draw the last composed frame before the system screenshot.
        android.os.SystemClock.sleep(700)
        saveDeviceScreenshot("plugin-screenshots/$name.png")
    }
}
