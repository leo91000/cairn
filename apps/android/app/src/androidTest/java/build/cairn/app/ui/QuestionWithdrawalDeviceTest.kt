package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class QuestionWithdrawalDeviceTest : QuestionWithdrawalCases() {
    override fun screenshot(name: String) {
        compose.waitForIdle()
        saveDeviceScreenshot("question-screenshots/$name.png")
    }
}
