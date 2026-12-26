package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeRight
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class PageDragsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun `a running page keeps its drags and the thread around it still opens the conversations`() {
        var pulls = 0
        var opened = 0
        compose.setContent {
            Box(
                Modifier.fillMaxSize().testTag("thread").conversationNavigation(
                    { pulls++ },
                    { opened++ },
                ) {
                    0..2000
                },
                contentAlignment = Alignment.Center,
            ) {
                Box(Modifier.size(300.dp).testTag("page").keepsItsDrags())
            }
        }

        compose.onNodeWithTag("page").performTouchInput { swipeRight() }
        compose.runOnIdle { assertEquals(0 to 0, pulls to opened) }

        // The page lets go of the finger: the next drag beside it is the thread's.
        compose.onNodeWithTag("thread").performTouchInput {
            down(Offset(width * .4f, 40f))
            repeat(8) { moveBy(Offset(20f, 0f)) }
            up()
        }
        compose.runOnIdle { assertEquals(1 to 1, pulls to opened) }

        // A mouse selects text instead.
        compose.onNodeWithTag("thread").performMouseInput {
            moveTo(Offset(width * .4f, 40f))
            press()
            repeat(8) { moveBy(Offset(20f, 0f)) }
            release()
        }
        compose.runOnIdle { assertEquals(1 to 1, pulls to opened) }
    }
}
