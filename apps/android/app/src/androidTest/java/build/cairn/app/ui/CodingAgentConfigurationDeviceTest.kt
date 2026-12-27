package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class CodingAgentConfigurationDeviceTest : CodingAgentConfigurationCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        saveDeviceScreenshot("native-configuration/$name.png")
    }
}
