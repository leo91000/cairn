package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class NodePlacementDeviceTest : NodePlacementCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        saveDeviceScreenshot("node-screenshots/$name.png")
    }
}
