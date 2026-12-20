package build.cairn.app.ui

import android.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.math.abs
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ChatSwipeDeviceTest : ChatSwipeCases() {
    @Test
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
        // Sample an area instead of one scanline, which may fall between lines of text.
        // Sharp glyphs have high contrast against the empty margin at the end of the chat.
        val left = after.width / 4
        val right = after.width - left
        var sharpPixels = 0
        for (y in bounds.bottom.toInt() + 1 until after.height) {
            for (x in left until right step 4) {
                val contrast =
                    abs(Color.green(after.getPixel(x, y)) - Color.green(before.getPixel(x, y)))
                if (contrast > 100) sharpPixels++
            }
        }
        assertTrue(
            "Expected unblurred text below the field, found $sharpPixels high-contrast pixels",
            sharpPixels > 10,
        )
    }
}
