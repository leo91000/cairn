package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModelStore
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.McpTools
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class AgentsScreenTest {
    @get:Rule val compose = createComposeRule()

    private fun agentId(index: Int) =
        "00000000-0000-4000-8000-${index.toString().padStart(12, '0')}"

    @Test
    fun anAgentThatStartsWorkingShowsWithoutScrolling() {
        val agents =
            List(20) {
                Agent(
                    id = agentId(it),
                    name = "Agent $it",
                    revision = "",
                    createdAt = 0,
                    exclusiveNodes = emptyList(),
                    plugins = emptyList(),
                    access =
                        AccessPolicy(
                            mcpTools = McpTools(emptyMap()),
                            skills = null,
                            mcps = null,
                            projects = null,
                        ),
                )
            }
        var chats by mutableStateOf(emptyList<Chat>())
        val vm =
            CairnViewModel(
                ApplicationProvider.getApplicationContext(),
                MemoryVault(),
                beaconOrigin = "",
            )
        val models = ViewModelStore().apply { put("fixture", vm) }
        try {
            compose.setContent {
                val live = LiveSnapshot(state = LiveState(chats = chats))
                CompositionLocalProvider(LocalFilSnapshot provides FilSnapshot(live)) {
                    CairnTheme {
                        Box(Modifier.size(320.dp, 470.dp)) {
                            AgentsScreen(
                                vm,
                                Workspace(ready = true, agents = agents),
                                openAgent = {},
                                chat = {},
                                search = {},
                                openAccount = {},
                                openSettings = {},
                                project = null,
                                chooseProject = {},
                            )
                        }
                    }
                }
            }
            compose.onNodeWithText("Disponibles").assertIsDisplayed()
            chats =
                listOf(
                    Chat(
                        id = agentId(99),
                        agentId = agentId(19),
                        title = "Refonte",
                        status = "running",
                        updatedAt = 1_700_000_000_000,
                    )
                )
            compose.waitForIdle()
            compose.onNodeWithText("Au travail").assertIsDisplayed()
            compose.onNodeWithText("Agent 19").assertIsDisplayed()
        } finally {
            models.clear()
        }
    }
}
