package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Surface
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MarkdownStreamingDeviceTest {
    @get:Rule val compose = createComposeRule()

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
