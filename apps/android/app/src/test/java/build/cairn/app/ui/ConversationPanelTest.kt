package build.cairn.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.app.data.TimelineCard
import build.cairn.contracts.TimelineContent
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ConversationPanelTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun editorUsesOnlyGitHubRemotes() {
        for (origin in
            listOf(
                "https://github.com/team/tool.git",
                "http://github.com/team/tool.git",
                "github.com:team/tool",
                "ssh://github.com/team/tool/",
            )) assertEquals("https://vscode.dev/github/team/tool", projectEditorUrl(origin))
        for (origin in
            listOf(
                "/workspace/tool",
                "https://other.example/team/tool",
                "https://name@github.com/team/tool",
                "https://github.com/team/tool?ref=dev",
                "github.com:team/..",
            )) assertNull(projectEditorUrl(origin))
    }

    @Test
    fun filterAndJumpAfterSheetCloses() {
        val prompts =
            listOf("Première demande", "Dernier message").mapIndexed { i, text ->
                val card =
                    TimelineCard(
                        id = "message:$i",
                        chatId = "chat",
                        position = i + 1L,
                        revision = 1,
                        source = 1,
                        turn = 1,
                        attempt = 0,
                        createdAt = 86401000,
                        updatedAt = 86401000,
                        content =
                            TimelineContent.A(
                                attachments = emptyList(),
                                sentAt = 1000,
                                text = text,
                            ),
                    )
                TimelineEntry(card.id, emptyList(), message = true, card = card)
            }
        val events = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Projet",
                    "github.com:team/tool",
                    emptyList(),
                    prompts,
                    more = true,
                    loading = false,
                    failed = false,
                    load = { events += "load" },
                    close = { events += "close" },
                    openFiles = { events += "gallery" },
                    jump = { events += it },
                )
            }
        }
        compose.onNodeWithText("VS Code Web ↗").assertExists()
        compose.onNodeWithText("Dernier message").assertDoesNotExist()
        compose.onNodeWithText("Aller à un message").performClick()
        // The queued messages arrived a day later. Group them by the day they were sent.
        val sent = DateTimeFormatter.ofPattern("d MMM yyyy").withZone(ZoneId.systemDefault())
        compose.onNodeWithText(sent.format(Instant.ofEpochMilli(1000))).assertExists()
        compose.onNodeWithText("Charger les messages précédents").performClick()
        compose.onNode(hasSetTextAction()).performTextInput("DEMANDE")
        compose.onNodeWithText("Dernier message").assertDoesNotExist()
        compose.onNodeWithText("Première demande").performClick()
        compose.waitForIdle()
        assertEquals(listOf("load", "close", "message:0"), events)
    }
}
