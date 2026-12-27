package build.cairn.app.ui

import android.content.ActivityNotFoundException
import android.content.ContextWrapper
import android.content.Intent
import android.os.Bundle
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowToast

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class ComponentsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun pollUsesTheUpdatedIntervalWithTheSameKey() {
        val interval = mutableLongStateOf(4000L)
        var calls = 0
        compose.setContent { Poll("accounts", interval.longValue) { calls++ } }
        compose.runOnIdle {
            assertEquals(1, calls)
            interval.longValue = 1500L
        }

        val before = compose.runOnIdle { calls }
        compose.mainClock.advanceTimeBy(1600)
        compose.runOnIdle { assertEquals(before + 1, calls) }
    }

    @Test
    fun externalButtonReportsAMissingBrowser() {
        compose.setContent {
            val base = LocalContext.current
            val context =
                object : ContextWrapper(base) {
                    override fun startActivity(intent: Intent, options: Bundle?) {
                        throw ActivityNotFoundException()
                    }
                }
            CompositionLocalProvider(LocalContext provides context) {
                ExternalButton("Ouvrir", "https://example.test/")
            }
        }
        compose.onNodeWithText("Ouvrir").performClick()
        assertEquals(
            "Aucune application disponible pour ouvrir ce lien.",
            ShadowToast.getTextOfLatestToast(),
        )
    }
}
