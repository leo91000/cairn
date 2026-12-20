package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.app.data.*
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A summarized call reads its details when the person opens it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ActivityDetailsTest {
    @get:Rule val compose = createComposeRule()

    private val chatId = "7d0f3a2e-5b1c-4e8f-9a6d-2c4b8e1f0a35"

    private fun build(output: String?) =
        ChatEvent(
            id = 4,
            createdAt = 4000,
            type = "item.completed",
            text = "",
            chatId = chatId,
            payload =
                buildJsonObject {
                    put(
                        "item",
                        buildJsonObject {
                            put("id", "build")
                            put("type", "command_execution")
                            put("command", "cargo build")
                            put("status", "completed")
                            put("exit_code", 0)
                            if (output == null) {
                                put("output_tail", "Finished dev profile")
                                put("detail_omitted", true)
                            } else put("aggregated_output", output)
                        },
                    )
                },
        )

    private class Source(val read: suspend () -> ChatEvent) : ActivitySource {
        val reads = AtomicInteger()

        override suspend fun content(chatId: String, eventId: Long): ChatEvent {
            reads.incrementAndGet()
            return read()
        }

        override suspend fun activity(
            chatId: String,
            after: Long,
            before: Long,
            parentIds: List<String>?,
            finishedFrom: Long?,
        ) = error("Not opened here")
    }

    private fun show(source: ActivitySource?, presentation: ActivityPresentation) {
        compose.setContent {
            val scope = rememberCoroutineScope()
            val reader = remember { source?.let { ActivityReader(it, scope) } }
            CairnTheme {
                CompositionLocalProvider(LocalActivityReader provides reader) {
                    Column { ActivityDetails(presentation) }
                }
            }
        }
    }

    @Test
    fun anInterruptedCommandStaysStoppedAfterOpeningItsRecordedDetails() {
        val started =
            build("")
                .copy(
                    type = "item.started",
                    payload =
                        buildJsonObject {
                            putJsonObject("item") {
                                put("id", "build")
                                put("type", "command_execution")
                                put("status", "in_progress")
                                put("command", "cargo build")
                            }
                        },
                )
        val summary =
            presentActivity(started).copy(omitted = true, state = SubagentState.STOPPED.label)
        val source = Source { started }
        show(source, summary)
        compose.waitUntil(5_000) {
            compose
                .onAllNodesWithText("Cette commande n’a produit aucune sortie.")
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithText("En attente du résultat…").assertDoesNotExist()
        assertEquals(1, source.reads.get())
        assertEquals(presentActivity(started).raw, summary.raw)
    }

    @Test
    fun aRunningCallReadsOneSnapshotAtATime() {
        val inFlight = AtomicInteger()
        val most = AtomicInteger()
        val gate = CompletableDeferred<Unit>()
        val source = Source {
            most.accumulateAndGet(inFlight.incrementAndGet(), ::maxOf)
            gate.await()
            inFlight.decrementAndGet()
            build("done")
        }
        val running = { id: Long ->
            presentActivity(build(null).copy(id = id))
        }
        var shown by mutableStateOf(running(4))
        compose.setContent {
            val scope = rememberCoroutineScope()
            val reader = remember { ActivityReader(source, scope) }
            CairnTheme {
                CompositionLocalProvider(LocalActivityReader provides reader) {
                    Column { ActivityDetails(shown) }
                }
            }
        }
        compose.waitUntil { source.reads.get() == 1 }
        // Newer snapshots arrive while the first read is still under way.
        for (id in 5L..9L) {
            shown = running(id)
            compose.mainClock.advanceTimeBy(600)
            compose.waitForIdle()
        }
        assertEquals(1, source.reads.get())
        gate.complete(Unit)
        compose.waitUntil(5_000) { source.reads.get() >= 2 }
        assertEquals(1, most.get())
    }

    @Test
    fun aFailedReadOfANewerSnapshotShowsBesideTheEarlierDetails() {
        val reads = AtomicInteger()
        val source = Source {
            if (reads.incrementAndGet() == 1) build("first output") else error("Hors ligne")
        }
        var shown by mutableStateOf(presentActivity(build(null)))
        compose.setContent {
            val scope = rememberCoroutineScope()
            val reader = remember { ActivityReader(source, scope) }
            CairnTheme {
                CompositionLocalProvider(LocalActivityReader provides reader) {
                    Column { ActivityDetails(shown) }
                }
            }
        }
        compose.waitUntil(5_000) {
            compose
                .onAllNodesWithText("first output", substring = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        shown = presentActivity(build(null).copy(id = 5))
        compose.waitUntil(5_000) {
            compose.onAllNodesWithText("Réessayer").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onAllNodesWithText("first output", substring = true).assertCountEquals(1)
    }

    @Test
    fun aSummarizedChangeCountsItsLines() {
        val change =
            ChatEvent(
                id = 5,
                createdAt = 5000,
                type = "item.completed",
                text = "",
                chatId = chatId,
                payload =
                    Json.parseToJsonElement(
                            """{"item":{"id":"edit","type":"file_change","status":"completed","detail_omitted":true,
                            "changes":[{"path":"a.rs","kind":"update","added":2,"removed":1}]}}"""
                        )
                        .jsonObject,
            )
        assertEquals("1 fichier(s) · +2 −1", presentActivity(change).subtitle)
    }

    @Test
    fun `an opened summary shows a loading state then its whole output`() {
        val gate = CompletableDeferred<Unit>()
        val source =
            Source({
                gate.await()
                build("Compiling cairn\nFinished dev profile")
            })
        show(source, presentActivity(build(null)))
        compose.onNodeWithTag("activity-details-loading").assertExists()
        compose.onNodeWithText("Compiling cairn", substring = true).assertDoesNotExist()

        gate.complete(Unit)
        compose.waitUntil(5000) {
            compose
                .onAllNodesWithText("Compiling cairn", substring = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithTag("activity-details-loading").assertDoesNotExist()
        assertEquals(1, source.reads.get())
    }

    @Test
    fun `a failed read offers a retry`() {
        val attempts = AtomicInteger()
        val source =
            Source({
                if (attempts.incrementAndGet() == 1) error("Hors ligne")
                build("Compiling cairn")
            })
        show(source, presentActivity(build(null)))
        compose.waitUntil(5000) {
            compose.onAllNodesWithText("Réessayer").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Hors ligne", substring = true).assertExists()
        compose.onNodeWithText("Réessayer").performClick()
        compose.waitUntil(5000) {
            compose
                .onAllNodesWithText("Compiling cairn", substring = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    @Test
    fun `without a reader the summary renders on its own`() {
        show(null, presentActivity(build(null)))
        compose.onNodeWithText("Finished dev profile").assertExists()
        compose.onNodeWithTag("activity-details-loading").assertDoesNotExist()
    }
}
