package build.cairn.app.ui

import android.app.Application
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.File
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class NativeUiTest {
    @get:Rule val compose = createComposeRule()

    private fun model() =
        CairnViewModel(
            ApplicationProvider.getApplicationContext<Application>(),
            beaconOrigin = "",
        )

    private val workspace =
        Workspace(
            installation =
                Installation("fixture", "Installation de test", InstallationRole.Owner, true),
            ready = true,
            agents =
                listOf(
                    Agent(
                        exclusiveNodes = emptyList(),
                        plugins = emptyList(),
                        revision = "",
                        createdAt = 0,
                        access =
                            AccessPolicy(
                                mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                                projects = null,
                                skills = null,
                                mcps = null,
                            ),
                        id = "d3153f9f-724b-59c3-9614-ab78f231c4d3",
                        name = "Reviewer",
                    )
                ),
            projects = listOf(Project(id = "46d045dd-9bce-51e3-8a99-65aa9384efc9", name = "Cairn")),
        )

    @Test
    fun `technical details section starts collapsed and reveals execution metadata without worktree cleanup`() {
        val execution =
            ConversationExecution(
                chatId = "chat-tech-1",
                status = "succeeded",
                accountName = "Pro Codex",
                createdAt = 1_789_315_200_000L,
                startedAt = 1_789_315_205_000L,
                finishedAt = 1_789_315_330_000L,
                isolated = true,
                workspace = "/workspace/cairn/chat-tech-1",
                sessionId = "session-xyz-99",
                workspaces =
                    listOf(
                        ConversationWorkspace(
                            kind = "worktree",
                            projectId = "46d045dd-9bce-51e3-8a99-65aa9384efc9",
                            path = "/workspace/cairn/chat-tech-1",
                            revision = "abcdef1234567890deadbeef",
                        )
                    ),
                snapshot =
                    Snapshot(
                        agent =
                            workspace.agents
                                .first()
                                .copy(
                                    timeoutMinutes = 45,
                                    access =
                                        AccessPolicy(
                                            sandbox = "workspace-write",
                                            mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                                            projects = null,
                                            skills = null,
                                            mcps = null,
                                        ),
                                ),
                        projects = workspace.projects,
                        skills =
                            listOf(
                                SnapshotSkill(
                                    name = "code-review",
                                    path = ".agents/skills/code-review/SKILL.md",
                                    content = "",
                                ),
                                SnapshotSkill(
                                    name = "tdd",
                                    path = ".agents/skills/tdd/SKILL.md",
                                    content = "",
                                ),
                            ),
                        task = build.cairn.contracts.ConversationTaskSnapshot(id = "chat-tech-1"),
                    ),
                usage =
                    kotlinx.serialization.json.buildJsonObject {
                        put("input_tokens", kotlinx.serialization.json.JsonPrimitive(1250))
                        put("output_tokens", kotlinx.serialization.json.JsonPrimitive(340))
                        put("zero_ignored", kotlinx.serialization.json.JsonPrimitive(0))
                    },
            )
        compose.setContent { CairnTheme { ConversationTechnicalDetailsSection(execution) } }
        compose.onNodeWithTag("conversation-technical-details-toggle").assertExists()
        compose.onNodeWithTag("conversation-technical-details").assertDoesNotExist()
        compose.onNodeWithText("Compte : Pro Codex").assertDoesNotExist()

        compose.onNodeWithTag("conversation-technical-details-toggle").performClick()

        compose.onNodeWithTag("conversation-technical-details").assertExists()
        compose.onNodeWithText("Compte : Pro Codex").assertExists()
        compose.onNodeWithText("Durée : 2m 5s").assertExists()
        compose.onNodeWithText("Exécution : workspace-write · isolé · 45 min max").assertExists()
        compose.onNodeWithText("Commit de départ").assertExists()
        compose.onNodeWithText("abcdef123456").assertExists()
        compose.onNodeWithText("Skills figés : code-review, tdd").assertExists()
        compose.onNodeWithText("input tokens : 1,250").assertExists()
        compose.onNodeWithText("output tokens : 340").assertExists()
        compose.onNodeWithText("zero ignored", substring = true).assertDoesNotExist()
        compose.onNodeWithText("/workspace/cairn/chat-tech-1").assertExists()
        compose.onNodeWithText("Conversation : chat-tech-1").assertExists()
        compose.onNodeWithText("Session : session-xyz-99").assertExists()
        compose.onNodeWithText("Nettoyer le worktree").assertDoesNotExist()
    }

    private fun screenshot(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        File(dir).mkdirs()
        (if (name == "task-editor") compose.onNode(isDialog()) else compose.onRoot())
            .captureToImage()
            .asAndroidBitmap()
            .let { bitmap ->
                File(dir, "$name.png").outputStream().use {
                    bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
                }
            }
    }
}
