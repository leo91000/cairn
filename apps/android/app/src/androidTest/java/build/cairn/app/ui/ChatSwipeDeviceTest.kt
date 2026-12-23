package build.cairn.app.ui

import android.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.util.concurrent.atomic.AtomicBoolean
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
        awaitDrawnFrame()
        val before = root.captureToImage().asAndroidBitmap()
        history.performScrollToIndex(12)
        compose.waitForIdle()
        // A change in the floating header's height shifts the text baseline. The strip
        // below the composer can land entirely between two lines. Sample it again half
        // a line further into the same long reply, keeping the contrast threshold.
        fun sharpPixelsBelowComposer(): Int {
            val after = root.captureToImage().asAndroidBitmap()
            val bottom = composer.fetchSemanticsNode().boundsInRoot.bottom.toInt()
            val left = after.width / 4
            val right = after.width - left
            var count = 0
            for (y in bottom + 1 until after.height) {
                for (x in left until right step 4) {
                    val contrast =
                        abs(Color.green(after.getPixel(x, y)) - Color.green(before.getPixel(x, y)))
                    if (contrast > 100) count++
                }
            }
            return count
        }

        val first = sharpPixelsBelowComposer()
        history.performSemanticsAction(SemanticsActions.ScrollBy) {
            assertTrue(it(0f, 12f * compose.density.density))
        }
        compose.waitForIdle()
        val sharpPixels = maxOf(first, sharpPixelsBelowComposer())
        assertTrue(
            "Expected unblurred text below the field, found $sharpPixels high-contrast pixels",
            sharpPixels > 10,
        )
    }

    /**
     * The first frame of a conversation compiles its shaders, which can take over two seconds on an
     * emulator without a GPU. A screenshot gives up after two, so let that frame reach the screen.
     */
    private fun awaitDrawnFrame() {
        val drawn = AtomicBoolean()
        val view = (compose.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        compose.runOnUiThread {
            view.viewTreeObserver.registerFrameCommitCallback { drawn.set(true) }
            view.invalidate()
        }
        compose.waitUntil(15_000) { drawn.get() }
    }
}
