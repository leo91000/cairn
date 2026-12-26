package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.app.data.newAgent
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class AgentDetailSectionsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun removingTheLastMissingProjectDropsBothHiddenFilters() {
        val available = List(7) { ChoiceItem("$it", "Project $it") }
        val missing = ChoiceItem("gone", "Missing", missing = true)
        compose.setContent {
            var selected by remember { mutableStateOf(listOf(missing.id)) }
            val items = if (selected.isEmpty()) available else available + missing
            CairnTheme {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    ChooseList(items, selected, "Search", { selected = it })
                }
            }
        }

        compose.onNode(hasSetTextAction()).performTextReplacement("Missing")
        compose.onNodeWithText("Indisponibles").performClick()
        compose.onNodeWithText("Retirer").performScrollTo().performClick()
        compose.onNode(hasSetTextAction()).assertDoesNotExist()
        compose.onNodeWithText("Indisponibles").assertDoesNotExist()
        compose.onNodeWithText("Project 0").assertExists()
    }

    @Test
    fun explicitAccessNeverExceedsTheLimitAndCanStillBeReduced() {
        val items = List(101) { ChoiceItem("$it", "Project $it") }
        val initial = newAgent().access.copy(projects = items.drop(1).map { it.id })
        compose.setContent {
            var access by remember { mutableStateOf(initial) }
            CairnTheme {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    ChooseList(
                        items,
                        access.projects.orEmpty(),
                        "Search",
                        {
                            access = access.copy(projects = it)
                        },
                    )
                }
            }
        }

        compose.onNodeWithText("Tout sélectionner (filtrés)").assertIsNotEnabled()
        compose.onNodeWithText("Project 0").assertIsNotEnabled()
        compose.onNodeWithText("Project 1").performScrollTo().performClick().assertIsOff()
        compose.onNodeWithText("Tout sélectionner (filtrés)").assertIsNotEnabled()
        compose.onNode(hasSetTextAction()).performTextReplacement("ject 0")
        compose.onNodeWithText("Tout sélectionner (filtrés)").performClick()
        compose.onNodeWithText("Project 0").assertIsOn()
        compose.onNodeWithText("100 sur 101").assertExists()
    }

    @Test
    fun disablingTimeoutEditingAlsoDisablesTheUnlimitedSwitch() {
        compose.setContent { CairnTheme { Column { AdvancedSection("90", enabled = false) {} } } }
        compose.onNodeWithText("Sans limite de temps").assertIsNotEnabled()
        compose.onNodeWithText("Limite en minutes (1–720)").assertIsNotEnabled()
    }
}
