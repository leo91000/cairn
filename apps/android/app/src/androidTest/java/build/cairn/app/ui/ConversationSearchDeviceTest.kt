package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class ConversationSearchDeviceTest : ConversationSearchCases() {
    override fun captureReader() {
        compose.waitForIdle()
        saveDeviceScreenshot("search/reader.png")
    }
}
