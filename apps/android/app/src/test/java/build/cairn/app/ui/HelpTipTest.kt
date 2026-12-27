package build.cairn.app.ui

import androidx.activity.compose.LocalOnBackPressedDispatcherOwner
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@OptIn(ExperimentalMaterial3Api::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class HelpTipTest {
    @get:Rule val compose = createComposeRule()
    private val tip = "Une explication plus longue."

    private fun open() =
        compose
            .onNodeWithContentDescription(helpLabel("Réglage"))
            .performSemanticsAction(SemanticsActions.OnClick)

    @Test
    fun `an explanation opens at once and closes with Back without leaving the page`() {
        var checked by mutableStateOf(false)
        var back = {}
        compose.setContent {
            back =
                LocalOnBackPressedDispatcherOwner.current!!.onBackPressedDispatcher::onBackPressed
            CairnTheme("light") {
                SwitchRow("Réglage", "", checked, help = tip) { checked = it }
            }
        }
        compose.onNodeWithText(tip).assertDoesNotExist()
        // A real touch: it goes through the row, which must not take it.
        compose.onNodeWithContentDescription(helpLabel("Réglage")).performClick()
        compose.onNodeWithText(tip).assertIsDisplayed()
        compose.runOnIdle { back() }
        compose.onNodeWithText(tip).assertDoesNotExist()

        // The "i" never presses the control it explains, and the middle of the row still does.
        assertEquals(false, checked)
        compose.onNodeWithContentDescription("Réglage").performClick()
        compose.runOnIdle { assertEquals(true, checked) }
        compose.onNodeWithText(tip).assertDoesNotExist()
    }

    @Test fun `it opens in a sheet`() = sheet(typing = false, changing = false)

    @Test fun `it opens in a sheet while a field is being written`() = sheet(true, false)

    @Test fun `it opens in a sheet after its text changed`() = sheet(true, true)

    private fun sheet(typing: Boolean, changing: Boolean) {
        compose.setContent {
            CairnTheme("light") {
                ModalBottomSheet({}) {
                    var name by remember { mutableStateOf("") }
                    Column(Modifier.verticalScroll(rememberScrollState())) {
                        Explained("Réglage", if (changing && name != "") "$tip $name" else tip) {
                            Text("Réglage")
                        }
                        Field("Nom", name, { name = it })
                    }
                }
            }
        }
        if (typing) compose.onNode(hasSetTextAction()).performTextInput("Atelier")
        open()
        compose.onNodeWithText(tip, substring = true).assertExists()
    }
}
