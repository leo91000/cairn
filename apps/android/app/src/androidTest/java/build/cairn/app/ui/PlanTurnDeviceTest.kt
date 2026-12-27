package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

/** The same Plan wire/approval/marker interactions run on a real emulator. */
@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class PlanTurnDeviceTest : PlanTurnCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        saveDeviceScreenshot("plan-turns/$name.png")
    }
}
