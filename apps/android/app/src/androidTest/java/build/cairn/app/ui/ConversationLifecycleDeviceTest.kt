package build.cairn.app.ui

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ConversationLifecycleDeviceTest : ConversationLifecycleCases() {
    override fun captureSwipe() = capture("swipe-fil.png")

    private fun capture(name: String) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        // The mid-gesture frame must reach the display before the system screenshot.
        instrumentation.waitForIdleSync()
        Thread.sleep(500)
        saveDeviceScreenshot("conversation-lifecycle/$name")
    }
}
