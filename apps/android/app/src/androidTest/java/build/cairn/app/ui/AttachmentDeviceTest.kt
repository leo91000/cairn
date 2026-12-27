package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.runner.RunWith

/** Real rendering of the attachment journey; screenshots land in `attachments/`. */
@RobolectricTwin
@RunWith(AndroidJUnit4::class)
class AttachmentDeviceTest : AttachmentCases() {
    override fun capture(name: String) {
        compose.waitForIdle()
        // Let sheets, the viewer and image decoding settle before the frame is taken.
        Thread.sleep(800)
        compose.waitForIdle()
        saveDeviceScreenshot("attachments/$name.png")
    }
}
