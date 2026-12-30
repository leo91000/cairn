package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class QuotaCardTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun `every provider name stays whole beside an offline account`() {
        // What the page leaves the card on 320, 360 and 412 dp screens.
        val widths = listOf(288, 328, 380)
        val scales = listOf(1f, 1.3f, 2f)
        var width by mutableStateOf(widths.first())
        var scale by mutableStateOf(scales.first())
        val offline = codingAgents.map {
            Account(id = it.provider, name = "A", provider = it.provider, state = "error")
        }
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(
                    LocalDensity provides Density(LocalDensity.current.density, scale)
                ) {
                    Box(Modifier.width(width.dp)) {
                        QuotaCard(ConnectionSummary(emptySet(), AccountsView(accounts = offline)))
                    }
                }
            }
        }
        for (w in widths) for (s in scales) {
            width = w
            scale = s
            compose.waitForIdle()
            for (name in listOf("Codex", "Claude", "OpenCode", "Antigravity", "ACP")) {
                val layouts = mutableListOf<TextLayoutResult>()
                compose.onNodeWithText(name, useUnmergedTree = true).performSemanticsAction(
                    SemanticsActions.GetTextLayoutResult
                ) {
                    it(layouts)
                }
                assertFalse("$name at $w dp, text x$s", layouts.single().isLineEllipsized(0))
            }
        }
    }

    @Test
    fun `two providers share a line on a phone`() {
        val accounts =
            listOf("codex", "claude").map {
                Account(id = it, name = "A", provider = it, state = "ready", enabled = true)
            }
        compose.setContent {
            CairnTheme {
                Box(Modifier.width(328.dp)) {
                    QuotaCard(ConnectionSummary(emptySet(), AccountsView(accounts = accounts)))
                }
            }
        }
        fun top(name: String) =
            compose.onNodeWithText(name, useUnmergedTree = true).getUnclippedBoundsInRoot().top
        assertEquals(top("Codex"), top("Claude"))
    }
}
