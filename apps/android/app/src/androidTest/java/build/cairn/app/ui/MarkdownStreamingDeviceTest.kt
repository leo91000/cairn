package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Surface
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MarkdownStreamingDeviceTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun wideReplyTableRetainsItsPositionAndExportsTheLatestVersion() {
        var source by
            mutableStateOf(
                "| Trip | Departure | Arrival | Via | Seats | Price |\n|---|---|---|---|---|---|\n| T01 | 10:00 | 11:50 | Lyon | 12 | =1 |\n"
            )
        compose.setContent {
            CairnTheme("dark") {
                Surface(Modifier.width(320.dp)) { Markdown(source, streaming = true, reply = true) }
            }
        }
        val table = compose.onNodeWithTag("markdown-table")
        val key = androidx.compose.ui.semantics.SemanticsProperties.HorizontalScrollAxisRange
        // The first view ends on a column boundary, never on a sliver of the next column.
        val right = table.fetchSemanticsNode().boundsInRoot.right
        val edges =
            compose
                .onAllNodesWithTag("table-heading", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .map { kotlin.math.abs(it.boundsInRoot.right - right) }
        org.junit.Assert.assertTrue("$edges", edges.min() <= 1.5f)
        table.performTouchInput { swipeLeft() }
        compose.waitForIdle()
        val left = table.fetchSemanticsNode().config[key].value()
        org.junit.Assert.assertTrue(left > 0f)
        compose.onNodeWithText("T01", useUnmergedTree = true).assertIsDisplayed()
        compose.runOnIdle { source += "| T02 | 11:00 | 12:00 | Nice | 13 | 20 |\n" }
        compose.waitUntil(10000) {
            compose
                .onAllNodesWithText("T02", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        org.junit.Assert.assertEquals(left, table.fetchSemanticsNode().config[key].value(), 1f)
        compose.onNodeWithContentDescription("Agrandir le tableau").performClick()
        compose.onNodeWithContentDescription("Fermer le tableau").assertIsDisplayed().performClick()
        compose.onNodeWithText("Copier CSV").performClick()
        val app =
            androidx.test.core.app.ApplicationProvider.getApplicationContext<
                android.app.Application
            >()
        val clipboard = app.getSystemService(android.content.ClipboardManager::class.java)
        val csv = clipboard.primaryClip!!.getItemAt(0).text.toString()
        org.junit.Assert.assertTrue(csv.contains("\"'=1\"") && csv.contains("\"T02\""))
    }

    @Test
    fun clipboardContainsOnlyTheLatestCode() {
        var source by mutableStateOf("[Documentation](https://example.com)\n\n```kotlin\nval a = 1")
        compose.setContent {
            CairnTheme("dark") { Surface { Markdown(source, streaming = true, reply = true) } }
        }
        compose.onNodeWithText("kotlin").assertIsDisplayed()
        compose.onNodeWithText("Copier").performClick()
        compose.onNodeWithText("Copié").assertIsDisplayed()

        // CopyButton resets its confirmation when its code changes. The Markdown
        // text itself lives in a selectable Android TextView outside Compose semantics.
        compose.runOnIdle { source += "\nval b = 2\n```\n\nFin." }
        compose.waitUntil(10000) {
            compose.onAllNodesWithText("Copier").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Copier").performClick()
        compose.onNodeWithText("Copié").assertIsDisplayed()
        val context =
            androidx.test.core.app.ApplicationProvider.getApplicationContext<
                android.app.Application
            >()
        val clipboard = context.getSystemService(android.content.ClipboardManager::class.java)
        org.junit.Assert.assertEquals(
            "val a = 1\nval b = 2",
            clipboard.primaryClip!!.getItemAt(0).text.toString(),
        )
    }

    @Test
    fun lastFragmentReachesTheSameContrastAsSavedText() {
        val complete = "Une réponse en direct."
        var source by mutableStateOf("Une réponse")
        compose.setContent {
            CairnTheme("dark") {
                Surface {
                    Column {
                        Box(Modifier.testTag("saved")) { Markdown(complete) }
                        Box(Modifier.testTag("live")) { Markdown(source, streaming = true) }
                    }
                }
            }
        }

        val saved = compose.onNodeWithTag("saved").captureToImage().asAndroidBitmap()
        compose.runOnIdle { source = complete }

        // TextView can cache the first translucent draw even after the animator finishes.
        // Compare the actual pixels while the stream is still open, before another update.
        compose.waitUntil(5000) {
            saved.sameAs(compose.onNodeWithTag("live").captureToImage().asAndroidBitmap())
        }
    }
}
