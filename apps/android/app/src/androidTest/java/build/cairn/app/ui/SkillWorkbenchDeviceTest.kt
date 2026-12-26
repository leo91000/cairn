package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

/** Real rendering of the skill workbench journeys; screenshots land in `skill-workbench/`. */
@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class SkillWorkbenchDeviceTest : SkillWorkbenchCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        // Let sheets and async image decoding settle before the frame is taken.
        Thread.sleep(600)
        compose.waitForIdle()
        saveDeviceScreenshot("skill-workbench/$name.png")
    }
}
