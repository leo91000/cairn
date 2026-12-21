package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.*
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [28, 36], qualifiers = "w412dp-h915dp-mdpi")
class FloatingComposerTest {
    @get:Rule val compose = createComposeRule()

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun headerFadeEndsAtTheFirstReadableLine() {
        compose.setContent {
            val list = rememberLazyListState(initialFirstVisibleItemScrollOffset = 120)
            val gesture = rememberHistoryFollowGesture(list, false) {}
            CairnTheme("light") {
                Box(Modifier.width(200.dp).height(360.dp).testTag("viewport")) {
                    ConversationHistory(
                        Modifier.padding(top = 60.dp),
                        list,
                        gesture,
                        overlap = 0.dp,
                        bottomSpacing = 0.dp,
                        header = 60.dp,
                    ) {
                        item("solid") {
                            Box(Modifier.width(160.dp).height(800.dp).background(Color.Black))
                        }
                    }
                }
            }
        }

        val pixels = compose.onNodeWithTag("viewport").captureToImage().toPixelMap()
        // The tint is stronger without hardware blur. Both paths should fade within the header.
        val top = pixels[80, 5].red
        val lower = pixels[80, 50].red
        assertTrue("Header tint: $top", top > .2f)
        assertTrue("Fade: $top to $lower", lower > .05f && lower < top * .8f)
        assertTrue(pixels[80, 65].red < .05f)
    }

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
                    header = 60.dp,
                ) {
                    items((0..30).toList(), key = { it }) { index ->
                        val focus = if (index == 4) Modifier.focusRequester(target) else Modifier
                        Box(focus.width(200.dp).height(38.dp).testTag("row-$index").focusable())
                    }
                }
            }
        }
        // Row 4 starts at 216 dp, behind the composer.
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

    @Test
    fun coveredRowsCannotBeTappedBelowTheField() {
        var tapped = -1
        compose.setContent {
            val list = rememberLazyListState()
            val gesture = rememberHistoryFollowGesture(list, false) {}
            CairnTheme {
                Box(Modifier.width(360.dp).height(340.dp)) {
                    ConversationHistory(
                        Modifier.width(360.dp).height(200.dp),
                        list,
                        gesture,
                        overlap = 120.dp,
                        bottomSpacing = 4.dp,
                    ) {
                        items((0..30).toList(), key = { it }) { index ->
                            Box(Modifier.width(250.dp).height(38.dp).clickable { tapped = index })
                        }
                    }
                }
            }
        }
        // Row 5 lies entirely in the backdrop, while row 2 is visible.
        compose.onRoot().performTouchInput { click(Offset(120f, 280f)) }
        compose.runOnIdle { assertEquals(-1, tapped) }
        compose.onRoot().performTouchInput { click(Offset(120f, 130f)) }
        compose.runOnIdle { assertEquals(2, tapped) }
    }

    @Test
    fun theInlineEditorReceivesPageKeysBeforeTheHistory() {
        lateinit var list: LazyListState
        var receivedPageKey = false
        var value by mutableStateOf(TextFieldValue("Line of text\n".repeat(30)))
        compose.setContent {
            list = rememberLazyListState()
            val gesture = rememberHistoryFollowGesture(list, false) {}
            CairnTheme {
                ConversationHistory(
                    Modifier.width(360.dp).height(200.dp),
                    list,
                    gesture,
                    overlap = 120.dp,
                    bottomSpacing = 4.dp,
                ) {
                    item("editor") {
                        BasicTextField(
                            value,
                            { value = it },
                            Modifier.width(250.dp)
                                .height(110.dp)
                                .testTag("editor")
                                .onPreviewKeyEvent {
                                    if (it.key == Key.PageDown && it.type == KeyEventType.KeyDown)
                                        receivedPageKey = true
                                    false
                                },
                        )
                    }
                    item("more") { Box(Modifier.height(800.dp)) }
                }
            }
        }
        val editor = compose.onNodeWithTag("editor")
        editor.performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.RequestFocus)
        editor.assertIsFocused()
        editor.performKeyInput {
            keyDown(Key.ShiftLeft)
            pressKey(Key.PageDown)
            keyUp(Key.ShiftLeft)
        }
        compose.runOnIdle {
            assertTrue("The field must receive the key before the history", receivedPageKey)
            assertEquals(0, list.firstVisibleItemScrollOffset)
            assertEquals(0, list.firstVisibleItemIndex)
        }
    }
}
