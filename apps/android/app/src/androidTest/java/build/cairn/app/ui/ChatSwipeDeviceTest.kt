package build.cairn.app.ui

import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ChatSwipeDeviceTest : ChatSwipeCases() {
    @Test
    @SdkSuppress(minSdkVersion = 31)
    fun scrollingDuringWorkPaintsBehindTheWholeComposer() = withRunningChat {
        val history = compose.onNodeWithTag("conversation-history")
        val composer = compose.onNodeWithTag("conversation-composer")
        val bounds = composer.fetchSemanticsNode().boundsInRoot
        assertTrue(bounds.height > 80 * compose.density.density)
        val root = compose.onRoot()
        val before = root.captureToImage().asAndroidBitmap()
        history.performScrollToIndex(12)
        compose.waitForIdle()
        val after = root.captureToImage().asAndroidBitmap()
        // A flat navigation band would have the same pixels at the tail and in the middle.
        // Stay away from rounded corners and sample the field margin and bottom edge.
        val left = after.width / 4
        val right = after.width - left
        for (y in listOf(bounds.bottom.toInt() + 1, after.height - 4)) {
            val samples = left until right step 4
            val changed = samples.count { x -> before.getPixel(x, y) != after.getPixel(x, y) }
            assertTrue(
                "The background below the field should follow the scrolled history at $y: $changed",
                changed > samples.count() / 4,
            )
        }
    }
}
