package build.cairn.app.ui

import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class FloatingComposerTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun focusAndPagingUseOnlyTheVisibleHistory() {
        lateinit var list: LazyListState
        val target = FocusRequester()
        compose.setContent {
            val input = LocalInputModeManager.current
            LaunchedEffect(Unit) { input.requestInputMode(InputMode.Keyboard) }
            list = rememberLazyListState()
            val gesture = rememberHistoryFollowGesture(list, false) {}
            CairnTheme {
                ConversationHistory(
                    Modifier.width(360.dp)
                        .height(200.dp)
                        .testTag("feed")
                        .historyFollowGesture(gesture),
                    list,
                    gesture,
                    overlap = 120.dp,
                    bottomSpacing = 4.dp,
                ) {
                    items((0..30).toList(), key = { it }) { index ->
                        val focus = if (index == 4) Modifier.focusRequester(target) else Modifier
                        Box(focus.width(200.dp).height(38.dp).testTag("row-$index").focusable())
                    }
                }
            }
        }
        // Row 4 starts at 216 dp, inside the blurred strip.
        compose.runOnIdle { target.requestFocus() }
        compose.waitForIdle()
        val feed = compose.onNodeWithTag("feed")
        val row = compose.onNodeWithTag("row-4")
        row.assertIsFocused()
        assertTrue(row.getUnclippedBoundsInRoot().bottom <= feed.getUnclippedBoundsInRoot().bottom)

        fun position() = compose.runOnIdle {
            list.firstVisibleItemIndex * 50 + list.firstVisibleItemScrollOffset
        }
        val start = position()
        row.performKeyInput { pressKey(Key.PageDown) }
        assertEquals(start + 200, position())
        feed.performKeyInput { pressKey(Key.PageUp) }
        assertEquals(start, position())
    }
}
