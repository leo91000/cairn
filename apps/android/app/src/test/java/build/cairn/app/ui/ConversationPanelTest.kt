package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import build.cairn.app.data.TimelineCard
import build.cairn.contracts.TimelineContent
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ConversationPanelTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun fullContextKeepsItsMeasureAndActionAtDoubleFontScale() {
        var compactions = 0
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(1f, 2f)) {
                CairnTheme {
                    // A 320dp phone with 16dp padding on either side.
                    Box(Modifier.width(288.dp)) {
                        Column(Modifier.verticalScroll(rememberScrollState())) {
                            PanelContext(
                                ContextSummary(
                                    "150 k / 200 k · 75 %",
                                    "150 000 jetons",
                                    listOf("Mesure du modèle"),
                                    75,
                                ),
                                PanelCompaction(true, false, null) { compactions++ },
                            )
                        }
                    }
                }
            }
        }
        val context = compose.onNodeWithTag("menu-context").assertIsDisplayed()
        context.assertTextEquals("Contexte · 150 k / 200 k · 75 %")
        // Compacting is its own target inside the card that opens the details.
        val card = context.fetchSemanticsNode().boundsInRoot
        val compact = compose.onNodeWithText("Compacter").fetchSemanticsNode().boundsInRoot
        assertTrue(compact.right <= card.right && compact.left >= card.left)
        compose.onNodeWithText("Compacter").performClick()
        compose.runOnIdle { assertEquals(1, compactions) }
        compose.onNodeWithText("150 000 jetons").assertDoesNotExist()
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

    private fun prompt(position: Int, text: String, sentAt: Long): TimelineEntry {
        val card =
            TimelineCard(
                id = "message:$position",
                chatId = "chat",
                position = position + 1L,
                revision = 1,
                source = 1,
                turn = 1,
                attempt = 0,
                createdAt = 86401000,
                updatedAt = 86401000,
                content =
                    TimelineContent.A(attachments = emptyList(), sentAt = sentAt, text = text),
            )
        return TimelineEntry(card.id, emptyList(), message = true, card = card)
    }

    private fun prompts() =
        listOf("Première demande", "Dernier message").mapIndexed { i, text ->
            prompt(i, text, 1000L + i * 60000L)
        }

    private fun show(
        timeline: List<TimelineEntry> = prompts(),
        more: Boolean = false,
        failed: Boolean = false,
        load: () -> Unit = {},
        close: () -> Unit = {},
        jump: (String) -> Unit = {},
        latest: () -> Unit = {},
    ) = compose.setContent {
        MaterialTheme {
            ConversationPanel(
                title = "Notes de version",
                status = "Prêt · Nova",
                agent = "Nova",
                agentKey = "nova",
                working = false,
                failed = false,
                timeline = timeline,
                more = more,
                loading = false,
                loadFailed = failed,
                oldest = 0,
                load = load,
                close = close,
                jump = jump,
                latest = latest,
                fileCount = 3,
                files = { Text("Les fichiers") },
            ) {
                Text("Le résumé")
            }
        }
    }

    @Test
    fun eachTabShowsItsOwnContentUnderTheSameHeader() {
        show()
        compose.onNodeWithText("Le résumé").assertIsDisplayed()
        compose.openPanelTab("Fichiers 3")
        compose.onNodeWithText("Les fichiers").assertIsDisplayed()
        compose.onNodeWithText("Le résumé").assertDoesNotExist()
        compose.openPanelTab("Messages 2")
        compose.onNodeWithText("Première demande").assertIsDisplayed()
        compose.onNodeWithText("Les fichiers").assertDoesNotExist()
        compose.onNodeWithText("Prêt · Nova").assertIsDisplayed()
        compose.openPanelTab("Résumé")
        compose.onNodeWithText("Le résumé").assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "w640dp-h220dp-land-mdpi")
    fun filteredPromptRemainsReachableAboveALandscapeKeyboard() {
        show()
        compose.openPanelTab("Messages")
        val list = compose.onNodeWithTag("conversation-messages")
        list.performScrollToNode(hasSetTextAction())
        compose.onNode(hasSetTextAction()).performTextInput("DEMANDE")
        list.performScrollToNode(hasText("Première demande"))
        compose.onNodeWithText("Première demande").assertIsDisplayed()
        // The shortcut scrolls with the messages rather than taking their height.
        list.performScrollToNode(hasText("Aller au dernier message"))
        compose.onNodeWithText("Aller au dernier message").assertIsDisplayed()
    }

    @Test
    fun searchByDisplayedTimeAndReturnToLatest() {
        val events = mutableListOf<String>()
        show(close = { events += "close" }, latest = { events += "latest" })
        compose.openPanelTab("Messages")
        val time = DateTimeFormatter.ofPattern("HH:mm").withZone(ZoneId.systemDefault())
        compose.onNode(hasSetTextAction()).performTextInput(time.format(Instant.ofEpochMilli(1000)))
        compose.onNodeWithText("Première demande").assertExists()
        compose.onNodeWithText("Dernier message").assertDoesNotExist()
        compose.onNodeWithText("Aller au dernier message").performClick()
        compose.waitForIdle()
        assertEquals(listOf("close", "latest"), events)
    }

    @Test
    fun filterAndJumpAfterThePanelCloses() {
        val events = mutableListOf<String>()
        show(close = { events += "close" }, jump = { events += it })
        compose.openPanelTab("Messages")
        // The queued messages arrived a day later. Group them by the day they were sent.
        val zone = ZoneId.systemDefault()
        compose.onNodeWithText(messageDay(1000, LocalDate.now(zone), zone)).assertExists()
        compose.onNode(hasSetTextAction()).performTextInput("DEMANDE")
        compose.onNodeWithText("Dernier message").assertDoesNotExist()
        compose.onNodeWithText("Première demande").performClick()
        compose.waitForIdle()
        assertEquals(listOf("close", "message:0"), events)
    }

    @Test
    fun olderMessagesLoadAsTheEndOfTheListComesNear() {
        var loads = 0
        var timeline by mutableStateOf((30..59).map { prompt(it, "Demande $it", it * 1000L) })
        compose.setContent {
            var more by remember { mutableStateOf(true) }
            MaterialTheme {
                ConversationPanel(
                    "Titre",
                    "Prêt",
                    "Nova",
                    "nova",
                    false,
                    false,
                    timeline = timeline,
                    more = more,
                    loading = false,
                    loadFailed = false,
                    oldest = timeline.first().card!!.position,
                    load = {
                        loads++
                        timeline = (0..29).map { prompt(it, "Demande $it", it * 1000L) } + timeline
                        more = false
                    },
                    close = {},
                    jump = {},
                )
            }
        }
        compose.openPanelTab("Messages 30+")
        compose.waitForIdle()
        assertEquals("Nothing loads while the end is far", 0, loads)
        val list = compose.onNodeWithTag("conversation-messages")
        list.performScrollToNode(hasText("Demande 30"))
        compose.waitForIdle()
        assertEquals(1, loads)
        list.performScrollToNode(hasText("Demande 0"))
        compose.onNodeWithText("Demande 0").assertIsDisplayed()
        assertEquals(1, loads)
    }

    @Test
    fun pagesWithoutAnyMessageKeepLoadingEvenWhenTheirLoadingStateNeverShows() {
        var oldest by mutableStateOf(100L)
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Titre",
                    "Prêt",
                    "Nova",
                    "nova",
                    false,
                    false,
                    timeline = prompts(),
                    more = oldest > 0,
                    loading = false,
                    loadFailed = false,
                    oldest = oldest,
                    load = { oldest -= 25 },
                    close = {},
                    jump = {},
                )
            }
        }
        compose.openPanelTab("Messages")
        compose.waitUntil(5000) { compose.runOnIdle { oldest == 0L } }
        compose.onNodeWithContentDescription("Chargement des messages").assertDoesNotExist()
    }

    @Test
    fun aLongRunWithoutAnyMessageWaitsToBeAsked() {
        var oldest by mutableStateOf(100L)
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Titre",
                    "Prêt",
                    "Nova",
                    "nova",
                    false,
                    false,
                    timeline = prompts(),
                    more = true,
                    loading = false,
                    loadFailed = false,
                    oldest = oldest,
                    load = { oldest-- },
                    close = {},
                    jump = {},
                )
            }
        }
        compose.openPanelTab("Messages")
        compose.waitForIdle()
        assertEquals(95L, oldest)
        compose.onNodeWithText("Chercher plus loin").performClick()
        compose.waitForIdle()
        // One page asked for, then as many again on its own.
        assertEquals(89L, oldest)
        compose.onNodeWithText("Chercher plus loin").assertExists()
    }

    @Test
    @Config(qualifiers = "w800dp-h400dp-land-mdpi")
    fun largeTextInLandscapeLeavesRoomForTheTabs() = largeTextLeavesRoom(120f)

    @Test
    @Config(qualifiers = "w360dp-h740dp-port-mdpi")
    fun largeTextInPortraitLeavesRoomForTheTabs() = largeTextLeavesRoom(240f)

    private fun largeTextLeavesRoom(room: Float) {
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(1f, 2f)) {
                CairnTheme {
                    ConversationPanel(
                        "Un titre très long ".repeat(5).trim(),
                        "Échec · Agent principal · Projet au nom long",
                        "Nova",
                        "nova",
                        false,
                        false,
                        timeline = prompts(),
                        more = false,
                        loading = false,
                        loadFailed = false,
                        oldest = 0,
                        load = {},
                        close = {},
                        jump = {},
                    ) {
                        Text("Le résumé")
                    }
                }
            }
        }
        compose.onNodeWithText("Le résumé").assertIsDisplayed()
        val height =
            compose.onNodeWithTag("conversation-panel").fetchSemanticsNode().boundsInRoot.height
        assertTrue("The summary keeps only $height dp", height > room)
    }

    @Test
    fun aJumpUsesTheHistoryLoadedWhileThePanelCloses() {
        var generation by mutableStateOf(1)
        val jumps = mutableListOf<String>()
        compose.setContent {
            val current = generation
            MaterialTheme {
                ConversationPanel(
                    "Titre",
                    "Prêt",
                    "Nova",
                    "nova",
                    false,
                    false,
                    timeline = prompts(),
                    more = false,
                    loading = false,
                    loadFailed = false,
                    oldest = 0,
                    load = {},
                    close = {},
                    jump = { jumps += "$it@$current" },
                )
            }
        }
        compose.openPanelTab("Messages")
        compose.waitForIdle()
        compose.mainClock.autoAdvance = false
        compose.onNodeWithText("Première demande").performClick()
        compose.mainClock.advanceTimeByFrame()
        generation = 2
        compose.mainClock.advanceTimeBy(1000)
        compose.mainClock.autoAdvance = true
        compose.runOnIdle { assertEquals(listOf("message:0@2"), jumps) }
    }

    @Test
    fun aSearchSurvivesAVisitToAnotherTab() {
        show()
        compose.openPanelTab("Messages")
        compose.onNode(hasSetTextAction()).performTextInput("demande")
        compose.openPanelTab("Résumé")
        compose.openPanelTab("Messages")
        compose.onNode(hasSetTextAction() and hasText("demande")).assertExists()
        compose.onNodeWithText("Dernier message").assertDoesNotExist()
    }

    @Test
    fun aSearchLooksFurtherBackOnlyWhenAsked() {
        var loads = 0
        // Enough messages for the end of the unfiltered list to stay out of sight.
        show((0..39).map { prompt(it, "Demande $it", it * 1000L) }, more = true, load = { loads++ })
        compose.openPanelTab("Messages")
        compose.onNode(hasSetTextAction()).performTextInput("introuvable")
        compose.onNodeWithText("Aucun résultat dans les messages chargés.").assertIsDisplayed()
        compose.waitForIdle()
        assertEquals(0, loads)
        compose.onNodeWithText("Chercher plus loin").performClick()
        assertEquals(1, loads)
    }

    @Test
    fun nothingLoadsBeforeTheReadersPlaceIsRestored() {
        var ready by mutableStateOf(false)
        var loads = 0
        compose.setContent {
            MaterialTheme {
                ConversationPanel(
                    "Titre",
                    "Prêt",
                    "Nova",
                    "nova",
                    false,
                    false,
                    timeline = listOf(prompt(1, "Demande 1", 1000L)),
                    more = loads == 0,
                    loading = false,
                    loadFailed = false,
                    oldest = 1,
                    load = { loads++ },
                    ready = ready,
                    close = {},
                    jump = {},
                )
            }
        }
        compose.openPanelTab("Messages 1+")
        compose.waitForIdle()
        assertEquals(0, loads)
        compose.runOnIdle { ready = true }
        compose.waitForIdle()
        assertTrue("Nothing loads once ready", loads > 0)
    }

    @Test
    fun aFailedLoadWaitsForARetry() {
        var loads = 0
        show(more = true, failed = true, load = { loads++ })
        compose.openPanelTab("Messages")
        compose.waitForIdle()
        assertEquals(0, loads)
        compose.onNodeWithText("Réessayer le chargement").performClick()
        assertEquals(1, loads)
    }

    @Test
    fun daysReadAsTheReaderWouldSayThem() {
        val zone = ZoneId.of("Europe/Paris")
        val today = LocalDate.of(2026, 3, 30)
        fun day(value: LocalDate) =
            messageDay(value.atTime(0, 30).atZone(zone).toInstant().toEpochMilli(), today, zone)
        assertEquals("Aujourd’hui", day(today))
        // The clocks changed the night before.
        assertEquals("Hier", day(LocalDate.of(2026, 3, 29)))
        assertEquals("Vendredi 27 mars", day(LocalDate.of(2026, 3, 27)))
        assertEquals("31 décembre 2025", day(LocalDate.of(2025, 12, 31)))
    }

    @Test
    @Config(qualifiers = "w360dp-h740dp-port-mdpi")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun namesOfTilesAndTabsStayWholeAtEveryTextSize() {
        val tiles = listOf("Partager", "Forker", "Reprendre", "Arrêter")
        val tabs = listOf("Résumé", "Fichiers", "Messages")
        var scale by mutableStateOf(1f)
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(1f, scale)) {
                CairnTheme {
                    // The drawer's own width on this screen, with its padding.
                    Column(Modifier.width(295.dp)) {
                        SignalTabs(tabs.map { SignalTab(it, it) }, "Résumé") {}
                        SignalTiles(buildList { tiles.forEach { addTile(it, CairnIcons.Stop) {} } })
                    }
                }
            }
        }
        listOf(1f, 1.15f, 1.29f, 1.5f, 2f).forEach { size ->
            compose.runOnIdle { scale = size }
            compose.waitForIdle()
            (tiles + tabs).forEach { name ->
                val layouts = mutableListOf<TextLayoutResult>()
                compose.onNodeWithText(name, useUnmergedTree = true).performSemanticsAction(
                    SemanticsActions.GetTextLayoutResult
                ) {
                    it(layouts)
                }
                assertEquals("$name breaks at $size", 1, layouts.single().lineCount)
            }
        }
    }
}
