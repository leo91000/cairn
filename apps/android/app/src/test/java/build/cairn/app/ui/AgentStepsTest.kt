package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import build.cairn.app.data.ChatEvent
import java.io.File
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class AgentStepsTest {
    @get:Rule val compose = createComposeRule()

    private fun item(
        id: Long,
        type: String,
        started: Boolean = false,
        body: JsonObjectBuilder.() -> Unit,
    ) =
        ChatEvent(
            id = id,
            createdAt = 1000 + id,
            type = if (started) "item.started" else "item.completed",
            text = "",
            payload =
                kotlinx.serialization.json.JsonObject(
                    mapOf(
                        "item" to
                            buildJsonObject {
                                put("type", type)
                                put("id", "i$id")
                                body()
                            }
                    )
                ),
        )

    private fun command(id: Long, command: String, exit: Int = 0, output: String = "") =
        item(id, "command_execution") {
            put("command", command)
            put("exit_code", exit)
            if (output.isNotEmpty()) put("aggregated_output", output)
        }

    private val events =
        listOf(
            item(1, "reasoning") { put("text", "Je regarde comment l’en-tête est construit.") },
            command(
                2,
                "sed -n 1,80p apps/android/app/src/main/java/build/cairn/app/ui/ChatsScreen.kt",
            ),
            command(3, "sed -n 1,60p apps/android/app/src/main/java/build/cairn/app/ui/Signal.kt"),
            command(4, "rg -n \"ConversationHeader\" apps/android/app/src"),
            item(5, "file_change") {
                put(
                    "changes",
                    buildJsonArray {
                        add(
                            buildJsonObject {
                                put("path", "ui/ConversationPresentation.kt")
                                put("kind", "update")
                            }
                        )
                        add(
                            buildJsonObject {
                                put("path", "ui/ChatsScreen.kt")
                                put("kind", "update")
                            }
                        )
                    },
                )
            },
            command(
                6,
                "./gradlew testDebugUnitTest",
                exit = 1,
                output = "ChatJourneyTest > header FAILED\n1 failed",
            ),
            item(7, "command_execution", started = true) {
                put("command", "./gradlew testDebugUnitTest")
                put("status", "in_progress")
            },
        )

    private val presentations = events.map(::presentActivity)

    @Test
    fun `a short timeline offers one action for the next step`() {
        val calls = (1L..5L).map { presentActivity(command(it, "pnpm test suite-$it")) }
        var count by mutableStateOf(4)
        compose.setContent {
            CairnTheme("dark") {
                Box(
                    Modifier.width(360.dp)
                        .background(MaterialTheme.colorScheme.background)
                        .padding(16.dp)
                ) {
                    AgentActions("short", calls.take(count), hideRunning = false)
                }
            }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        compose.runOnIdle { count = 5 }
        compose.onNodeWithText("1–4 sur 5").assertIsDisplayed()
        compose.onNodeWithContentDescription("Dernières étapes (1)").assertDoesNotExist()
        compose.onNodeWithText("Suivantes (1)").assertDoesNotExist()
        capture("short-timeline")
        compose.onNodeWithContentDescription("Suivantes (1)").assertIsDisplayed().performClick()
        compose.onAllNodesWithTag("agent-step").assertCountEquals(5)
        compose.onNodeWithTag("agent-actions").performClick()
        compose.onAllNodesWithTag("agent-step").assertCountEquals(0)
    }

    @Test
    fun `a parallel completion does not push a visible call off the open page`() {
        val calls = (1L..33L).map { presentActivity(command(it, "echo task-$it")) }
        var phase by mutableStateOf(0)
        compose.setContent {
            val items =
                if (phase == 0) calls.take(30)
                else
                    calls.map {
                        if ((it.eventId == 31L && phase < 2) || (it.eventId == 32L && phase < 3))
                            it.copy(state = "En cours")
                        else it
                    }
            CairnTheme { AgentActions("parallel", items, hideRunning = true) }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        fun top() = compose.onNodeWithText("echo task-5").fetchSemanticsNode().boundsInRoot.top
        val initial = top()
        compose.runOnIdle { phase = 1 }
        assertEquals(initial, top(), 1f)
        compose.onNodeWithContentDescription("Suivantes (1)").performClick()
        val advanced = top()
        compose.runOnIdle { phase = 2 }
        assertEquals(advanced, top(), 1f)
        compose.onNodeWithText("echo task-2").assertExists()
        compose.onNodeWithContentDescription("Actualiser (1)").performClick()
        compose.onNodeWithText("echo task-2").assertDoesNotExist()
        compose.runOnIdle { phase = 3 }
        compose.onNodeWithText("echo task-3").assertExists()
        compose.onNodeWithContentDescription("Actualiser (1)").performClick()
        compose.onNodeWithText("echo task-3").assertDoesNotExist()
        compose.onNodeWithText("echo task-32").assertExists()
    }

    @Test
    fun `closing an older page keeps its rows and disables them during the exit`() {
        val calls = (1L..31L).map { presentActivity(command(it, "echo task-$it")) }
        compose.setContent {
            CairnTheme { AgentActions("closing", calls, hideRunning = false) }
        }
        val toggle = compose.onNodeWithTag("agent-actions")
        toggle.performClick()
        compose.onNodeWithContentDescription("Précédentes").performClick()
        compose.onNodeWithText("echo task-1").assertExists()
        compose.mainClock.autoAdvance = false
        toggle.performClick()
        compose.mainClock.advanceTimeBy(48)
        compose.onNodeWithText("echo task-1").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Suivantes (30)").assertIsNotEnabled()
        compose.onNodeWithText("echo task-2").assertDoesNotExist()
        compose.mainClock.advanceTimeBy(BASE_MS + 100L)
        compose.onNodeWithText("echo task-1").assertDoesNotExist()
        compose.mainClock.autoAdvance = true
        toggle.performClick()
        compose.onNodeWithText("echo task-2").assertIsEnabled()
    }

    @Test
    fun `a stopped read cannot show a completed group`() {
        val reads = (1L..2L).map { presentActivity(command(it, "cat file$it")) }
        val stopped = listOf(reads.first(), reads.last().copy(state = SubagentState.STOPPED.label))
        // A stopped call keeps its own row. An already grouped detail still reports interruption.
        assertEquals(2, agentSteps(stopped).size)
        val step = agentSteps(reads).single().copy(items = stopped)
        compose.setContent { CairnTheme { StepRow(step, last = true) {} } }
        compose.onNodeWithText("Arrêté").assertExists()
    }

    @Test
    fun `refresh shows a newly failed call before the visible page`() {
        val calls = (1L..32L).map { presentActivity(command(it, "echo task-$it")) }
        var failed by mutableStateOf(false)
        compose.setContent {
            val first =
                calls.first().copy(state = if (failed) "Échec" else "En cours", failed = failed)
            CairnTheme {
                AgentActions("earlier", listOf(first) + calls.drop(1), hideRunning = true)
            }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        val success = compose.onNodeWithTag("agent-actions-success", useUnmergedTree = true)
        success.assertExists()
        compose.runOnIdle { failed = true }
        success.assertDoesNotExist()
        compose.onNodeWithText("echo task-1").assertDoesNotExist()
        compose.onNodeWithContentDescription("Actualiser (1)").performClick()
        compose.onNodeWithText("echo task-1").assertIsDisplayed()
    }

    @Test
    fun `a running call discovered by a prepend signals its later failure`() {
        val calls = (3L..32L).map { command(it, "echo task-$it") }
        val earlier = calls.first().copy(id = 1, type = "item.started")
        val parallel = command(33, "echo late", exit = 1)
        val start =
            item(2, "command_execution", started = true) {
                put("id", "i33")
                put("command", "echo late")
            }
        var phase by mutableStateOf(0)
        val cache = ActivityPresentationCache()
        compose.setContent {
            val events =
                when (phase) {
                    0 -> calls
                    1 -> listOf(earlier, start) + calls
                    else -> listOf(earlier, start) + calls + parallel
                }
            val row = timelineEntries(events, chat = true).single()
            CairnTheme { AgentActions("prepended", cache.present(row), hideRunning = true) }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        compose.runOnIdle { phase = 1 }
        compose.waitForIdle()
        compose.runOnIdle { phase = 2 }
        compose.onNodeWithText("echo task-3").assertIsDisplayed()
        compose.onNodeWithContentDescription("Actualiser (1)").performClick()
        compose.onNodeWithText("echo late").assertIsDisplayed()
    }

    @Test
    fun `an older read cannot displace any card of the open step`() {
        val reads = (1L..31L).map { presentActivity(command(it, "cat file$it.kt")) }
        val groups = pageMembers(agentSteps(reads.drop(1)))
        assertEquals(reads.drop(1), agentSteps(reads, groups).last().items)
    }

    @Test
    fun `parallel reads stay together when the older start reverses their order`() {
        val reads = (1L..2L).map { presentActivity(command(it, "cat file$it.kt")) }
        val groups = pageMembers(agentSteps(reads))
        assertEquals(reads.reversed(), agentSteps(reads.reversed(), groups).single().items)
    }

    @Test
    fun `a read arriving after the open page is a newer step`() {
        val reads = (1L..2L).map { presentActivity(command(it, "cat file$it.kt")) }
        val steps = agentSteps(reads, pageMembers(agentSteps(reads.take(1))))
        assertEquals(listOf(reads.first()), steps.first().items)
        assertEquals(listOf(reads.last()), steps.last().items)
    }

    @Test
    fun `a folded first step stays anchored before and after unfolding`() {
        val earlier = (1L..30L).map { presentActivity(command(it, "echo $it")) }
        val run = FoldedRun(100, 103, 3, null, mapOf("command_execution" to 3L), first = 101)
        val placeholder =
            ActivityPresentation(ActivityKind.FOLDED, "3 actions", eventId = 103, folded = run)
        val failure = presentActivity(command(104, "false", 1))
        val calls = (101L..103L).map { presentActivity(command(it, "echo $it")) }
        assertEquals(30, agentSteps(earlier + placeholder + failure).indexOfEvent(run.first))
        assertEquals(30, agentSteps(earlier + calls + failure).indexOfEvent(run.first))
        val members = pageMembers(agentSteps(listOf(placeholder)))
        val reads = (101L..103L).map { presentActivity(command(it, "cat file$it")) }
        assertTrue(pendingCalls(reads, members, false).isEmpty())
        assertEquals(reads, agentSteps(reads, members).single().items)
        val extended =
            listOf(presentActivity(command(99, "cat before"))) +
                reads +
                presentActivity(command(105, "cat after"))
        val steps = agentSteps(extended, members)
        assertEquals(listOf(1, 3, 1), steps.map { it.items.size })
        assertEquals(StepRange(1, 2), pageRange(steps, members))

        val restored =
            readingOrder(
                listOf(failure) + reads,
                mapOf(103L to 0, 104L to 1),
                mapOf(run.first to run.to),
            )
        assertEquals(reads + failure, restored)
        assertEquals(listOf(3, 1), agentSteps(restored, members).map { it.items.size })
    }

    @Test
    fun `the open sheet keeps its ordered cards when earlier starts split the step`() {
        val reads = (1L..2L).map { presentActivity(command(it, "cat file$it.kt")) }
        val selected = agentSteps(reads).single()
        val reordered =
            listOf(reads.last(), presentActivity(command(3, "echo done")), reads.first())
        assertEquals(reads, sheetStep(selected, agentSteps(reordered).last(), reordered).items)
    }

    @Test
    fun `a hidden wait failure arrives after the open read step`() {
        fun wait(id: Long, started: Boolean) =
            item(id, "mcp_tool_call", started) {
                put("id", "wait")
                put("server", "cairn_workspace")
                put("tool", "wait_for")
                put("status", if (started) "in_progress" else "failed")
            }
        val events = listOf(command(1, "cat a"), wait(2, true), command(3, "cat b"))
        var failed by mutableStateOf(false)
        val cache = ActivityPresentationCache()
        compose.setContent {
            val current = if (failed) events + wait(4, false) else events
            val row = timelineEntries(current, chat = true).single()
            CairnTheme { AgentActions(row.key, cache.present(row), hideRunning = true) }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        compose.onNodeWithText("Lire 2 fichiers").assertExists()
        compose.runOnIdle { failed = true }
        compose.onNodeWithText("Lire 2 fichiers").assertExists()
        compose.onNodeWithContentDescription("Suivantes (1)").performClick()
        compose.onNodeWithText("Échec").assertExists()
    }

    @Test
    fun `a late start moving the last call to the front preserves the whole page`() {
        val calls = (2L..31L).map { command(it, "echo $it") }
        val cache = ActivityPresentationCache()
        fun steps(events: List<ChatEvent>) =
            agentSteps(cache.present(timelineEntries(events, chat = true).single()))
        val members = pageMembers(steps(calls))
        val earlier = calls.last().copy(id = 1, type = "item.started")
        val extended = steps(listOf(earlier) + calls + command(32, "echo next"))
        assertEquals(31L, extended.first().lead.eventId)
        assertEquals(StepRange(0, 30), pageRange(extended, members))
    }

    private val presentationCache = ActivityPresentationCache()

    private fun show(events: List<ChatEvent>) =
        presentationCache.present(timelineEntries(events, chat = true).single())

    @Test
    fun `an already failed parallel call inserted by a prepend waits for refresh`() {
        val calls = (3L..32L).map { command(it, "echo task-$it") }
        val page = pageMembers(agentSteps(show(calls)))
        val earlier = calls.first().copy(id = 1, type = "item.started")
        val extended = show(listOf(earlier, command(2, "false", 1)) + calls)
        assertEquals(listOf(2L), pendingCalls(extended, page, false))
    }

    @Test
    fun `a late failure stays pending when its older start moves before the page`() {
        val calls = (2L..61L).map { command(it, "echo task-$it") }
        val page = pageMembers(agentSteps(show(calls)).takeLast(30))
        val failed = command(62, "echo failed", 1)
        val earlier = failed.copy(id = 1, type = "item.started")
        val extended = show(listOf(earlier) + calls + failed)
        assertEquals(
            listOf(1L),
            pendingCalls(extended, page, false, seenThrough = 61L),
        )
    }

    @Test
    fun `an older start keeps earlier pages out of the update count`() {
        val calls = (2L..101L).map { command(it, "echo task-$it") }
        val initial = show(calls)
        val members = pageMembers(agentSteps(initial.takeLast(30)))
        val order = initial.mapIndexed { index, item -> item.eventId to index }.toMap()
        val earlier = calls.last().copy(id = 1, type = "item.started")
        val restored = readingOrder(show(listOf(earlier) + calls), order)
        assertEquals(initial.map { it.eventId }, restored.map { it.eventId })
        assertTrue(pendingCalls(restored, members, false).isEmpty())
        assertEquals(StepRange(70, 100), pageRange(agentSteps(restored, members), members))
    }

    @Test
    fun `restoring an expanded page preserves order after an older start`() {
        val calls = (2L..101L).map { command(it, "echo task-$it") }
        val earlier = calls.last().copy(id = 1, type = "item.started")
        val cache = ActivityPresentationCache()
        var window by mutableStateOf(calls)
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            val row = timelineEntries(window, chat = true).single()
            CairnTheme { AgentActions("saved", cache.present(row), hideRunning = true) }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        compose.runOnIdle { window = listOf(earlier) + calls }
        compose.onNodeWithText("71–100 sur 100").assertExists()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("71–100 sur 100").assertExists()
        compose.onNodeWithText("echo task-72").assertIsDisplayed()
    }

    @Test
    fun `a thousand reads split into steps of at most thirty calls`() {
        val items = (1L..1001L).map { presentActivity(command(it, "cat file$it.kt")) }
        val steps = agentSteps(items)
        assertEquals(34, steps.size)
        assertTrue(steps.all { it.items.size <= 30 })
        assertEquals(items, steps.flatMap { it.items })
    }

    @Test
    fun `the sentence summarises finished actions by kind`() {
        val finished = presentations.filter { !it.isRunning() }
        assertEquals(
            "A lu 2 fichiers, cherché 1 fois, modifié 2 fichiers, lancé 1 commande",
            actionSentence(finished),
        )
        assertEquals("A réfléchi", actionSentence(presentations.take(1)))
        assertEquals(
            "A parcouru les fichiers",
            actionSentence(listOf(presentActivity(command(90, "rg --files src/components")))),
        )
        val notice =
            presentActivity(
                ChatEvent(
                    id = 1,
                    createdAt = 1,
                    type = "run.started",
                    text = "Le worker démarre",
                )
            )
        assertEquals("Suivi de l’exécution", actionSentence(listOf(notice)))
    }

    @Test
    fun `consecutive reads fold into one step and edits name their files`() {
        val steps = agentSteps(presentations)
        assertEquals(
            listOf(
                "Réflexion",
                "Lire 2 fichiers",
                "Rechercher dans les fichiers",
                "Fichiers modifiés",
                "Exécuter les tests",
                "Exécuter les tests",
            ),
            steps.map { it.title },
        )
        assertEquals("ChatsScreen.kt · Signal.kt", steps[1].detail)
        assertEquals(2, steps[1].items.size)
        assertEquals("ConversationPresentation.kt · ChatsScreen.kt", steps[3].detail)
        assertTrue(steps[4].failed)
        assertTrue(steps[5].running)
        // A failed read stays on its own line.
        val failedRead = presentActivity(command(9, "cat missing.md", exit = 1))
        assertEquals(2, agentSteps(listOf(presentations[1], failedRead)).size)
    }

    @Test
    fun `grouped reads distinguish matching names and deduplicate only the same path`() {
        val first = presentActivity(command(1, "cat a/index.ts"))
        val second = presentActivity(command(2, "cat b/index.ts"))
        val distinct = agentSteps(listOf(first, second)).single()
        assertEquals("Lire 2 fichiers", distinct.title)
        assertEquals("a/index.ts · b/index.ts", distinct.detail)

        val repeated =
            agentSteps(listOf(first, presentActivity(command(3, "cat a/index.ts")))).single()
        assertEquals("Lire index.ts", repeated.title)
        assertEquals("index.ts", repeated.detail)
    }

    @Test
    fun `actions expand into a timeline and open the full detail of a step`() {
        var dark by mutableStateOf(false)
        compose.setContent {
            CairnTheme(if (dark) "dark" else "light") {
                Column(
                    Modifier.fillMaxSize()
                        .background(MaterialTheme.colorScheme.background)
                        .padding(16.dp)
                ) {
                    AgentActions("activity:1", presentations, hideRunning = true)
                }
            }
        }
        compose
            .onNodeWithTag("agent-actions")
            .assert(
                hasText("A lu 2 fichiers, cherché 1 fois, modifié 2 fichiers, lancé 1 commande")
            )
            .assert(hasText("5 étapes"))
            .assert(hasText(" 1 échec"))
        capture("agent-actions-collapsed")
        compose.onNodeWithTag("agent-actions").performClick()
        // The running command is left to the working indicator.
        compose.onAllNodesWithTag("agent-step").assertCountEquals(5)
        compose.onNodeWithText("Lire 2 fichiers").assertIsDisplayed()
        compose.onNodeWithText("Code 1").assertIsDisplayed()
        capture("agent-actions-expanded")
        compose.onNodeWithText("Code 1").performClick()
        compose.onNodeWithTag("agent-step-sheet").assertExists()
        compose.onNodeWithText("Échec · code 1 · étape 5 sur 5").assertExists()
        compose.onNodeWithText("Copier la sortie").assertExists()
        capture("agent-step-sheet")
        compose.onNodeWithContentDescription("Fermer").performClick()
        compose.waitUntil(10000) {
            compose.onAllNodesWithTag("agent-step-sheet").fetchSemanticsNodes().isEmpty()
        }
        compose.runOnIdle { dark = true }
        compose.waitForIdle()
        capture("agent-actions-expanded-dark")
        compose.onNodeWithTag("agent-actions").performClick()
        compose.onAllNodesWithTag("agent-step").assertCountEquals(0)
    }

    @Test
    fun `an unfinished command is stopped on the page and in the sheet after the run ends`() {
        var active by mutableStateOf(true)
        val command = presentations.last()
        compose.setContent {
            CairnTheme {
                AgentActions("activity:7", listOf(command), hideRunning = active, active = active)
            }
        }
        compose.onNodeWithTag("agent-actions").assertDoesNotExist()
        compose.runOnIdle { active = false }
        compose.onNodeWithTag("agent-actions").performClick()
        compose.onNodeWithTag("agent-actions-success", useUnmergedTree = true).assertDoesNotExist()
        compose.onNodeWithText("Arrêté").performClick()
        compose.onNodeWithText("Arrêté · étape 1 sur 1").assertExists()
        assertTrue(command.isRunning())
    }

    @Test
    fun `another turn cannot hide a stopped command or close its sheet`() {
        val done = command(1, "echo done")
        val unfinished =
            item(2, "command_execution", started = true) {
                put("command", "pnpm test")
                put("status", "in_progress")
            }
        val cancelled =
            ChatEvent(id = 3, createdAt = 3, type = "status", text = "cancelled", timeline = true)
        val next =
            ChatEvent(id = 4, createdAt = 4, type = "turn.started", text = "", timeline = true)
        val alone = timelineEntries(listOf(unfinished, cancelled, next), chat = true).single()
        assertTrue(!alone.hiddenByWorkingIndicator())
        val indicator = workingStep(listOf(unfinished, cancelled, next), "Cairn", 500L)
        assertEquals("Cairn travaille", indicator.title)
        assertEquals("", indicator.detail)
        assertEquals(500L, indicator.since)

        val cache = ActivityPresentationCache()
        val before = timelineEntries(listOf(done, unfinished), chat = true).single()
        assertTrue(cache.present(before).last().isRunning())
        var active by mutableStateOf(false)
        compose.setContent {
            val events =
                if (active) listOf(done, unfinished, cancelled, next)
                else listOf(done, unfinished, cancelled)
            val group = timelineEntries(events, chat = true).single()
            CairnTheme {
                AgentActions(group.key, cache.present(group), hideRunning = active, active = active)
            }
        }
        compose.onNodeWithTag("agent-actions").performClick()
        compose.onNodeWithText("Arrêté").performClick()
        compose.onNodeWithText("Arrêté · étape 2 sur 2").assertExists()
        compose.runOnIdle { active = true }
        compose.onNodeWithText("Arrêté · étape 2 sur 2").assertExists()
        compose.onNodeWithContentDescription("Fermer").performClick()
        compose.onNodeWithText("Arrêté").assertExists()
        compose.onNodeWithTag("agent-actions-success", useUnmergedTree = true).assertDoesNotExist()
    }

    private fun capture(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        compose.waitForIdle()
        File(dir).mkdirs()
        val target =
            if (compose.onAllNodes(isDialog()).fetchSemanticsNodes().isNotEmpty())
                compose.onNode(isDialog())
            else compose.onRoot()
        val bitmap = target.captureToImage().asAndroidBitmap()
        File(dir, "$name.png").outputStream().use {
            assertTrue(bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it))
        }
    }
}
