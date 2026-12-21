package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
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
    fun fullContextDoesNotSqueezeTheAgentOutAtDoubleFontScale() {
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(1f, 2f)) {
                CairnTheme {
                    // A 320dp phone with 16dp padding on either side.
                    Box(Modifier.width(288.dp)) {
                        PanelStatus(
                            "Agent principal",
                            "En attente",
                            false,
                            ConnectionRoute.DIRECT,
                            "Maison",
                            ContextSummary(
                                "150 k / 200 k · 75 %",
                                "150 000 jetons",
                                listOf("Mesure du modèle"),
                                75,
                            ),
                        )
                    }
                }
            }
        }
        val state = compose.onNodeWithText("Agent principal · En attente").assertIsDisplayed()
        val context = compose.onNodeWithTag("menu-context").assertIsDisplayed()
        assertTrue(state.fetchSemanticsNode().boundsInRoot.width > 0f)
        assertTrue(context.getBoundsInRoot().top >= state.getBoundsInRoot().bottom)
        context.performClick()
        compose.onNodeWithText("150 000 jetons").assertExists()
        compose.onNodeWithContentDescription("Fermer Contexte").performClick()
        context.assertIsDisplayed()
    }

    @Test
    fun linkUsesOnlyGitHubRemotes() {
        for (origin in
            listOf(
                "https://github.com/team/tool.git",
                "http://github.com/team/tool.git",
                "github.com:team/tool",
                "ssh://github.com/team/tool/",
            )) assertEquals("https://github.com/team/tool", githubRepositoryUrl(origin))
        for (origin in
            listOf(
                "/workspace/tool",
                "https://other.example/team/tool",
                "https://name@github.com/team/tool",
                "https://github.com/team/tool?ref=dev",
                "github.com:team/..",
            )) assertNull(githubRepositoryUrl(origin))
    }

    private fun prompts() =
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
                            sentAt = 1000L + i * 60000L,
                            text = text,
                        ),
                )
            TimelineEntry(card.id, emptyList(), message = true, card = card)
        }

    @Test
    @Config(qualifiers = "w640dp-h220dp-land-mdpi")
    fun filteredPromptRemainsReachableAboveALandscapeKeyboard() {
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Projet",
                    null,
                    emptyList(),
                    prompts(),
                    more = true,
                    loading = false,
                    failed = false,
                    load = {},
                    close = {},
                    openFiles = {},
                    jump = {},
                    node = { Spacer(Modifier.height(118.dp)) },
                    management = {},
                )
            }
        }
        val list = compose.onNodeWithTag("conversation-panel")
        compose.onNodeWithText("Aller à un message").performClick()
        list.performScrollToNode(hasSetTextAction())
        compose.onNode(hasSetTextAction()).performTextInput("DEMANDE")
        list.performScrollToNode(hasText("Première demande"))
        compose.onNodeWithText("Première demande").assertIsDisplayed()
        compose.onNodeWithText("Gérer la conversation").assertDoesNotExist()
        compose.onNodeWithContentDescription("Retour au panneau").performClick()
        list.performScrollToNode(hasText("Gérer la conversation"))
        compose.onNodeWithText("Gérer la conversation").performScrollTo().assertIsDisplayed()
    }

    @Test
    fun searchByDisplayedTimeAndReturnToLatest() {
        val events = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Projet",
                    null,
                    emptyList(),
                    prompts(),
                    more = false,
                    loading = false,
                    failed = false,
                    load = {},
                    close = { events += "close" },
                    openFiles = {},
                    jump = {},
                    latest = { events += "latest" },
                )
            }
        }
        compose.onNodeWithText("GitHub ↗").assertDoesNotExist()
        compose.onNodeWithText("Aller à un message").performClick()
        val time = DateTimeFormatter.ofPattern("HH:mm").withZone(ZoneId.systemDefault())
        compose.onNode(hasSetTextAction()).performTextInput(time.format(Instant.ofEpochMilli(1000)))
        compose.onNodeWithText("Première demande").assertExists()
        compose.onNodeWithText("Dernier message").assertDoesNotExist()
        compose.onNodeWithText("Revenir en bas du fil").performClick()
        compose.waitForIdle()
        assertEquals(listOf("close", "latest"), events)
    }

    @Test
    fun filterAndJumpAfterSheetCloses() {
        val events = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Projet",
                    "github.com:team/tool",
                    emptyList(),
                    prompts(),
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
        compose.onNodeWithText("GitHub ↗").assertExists()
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
