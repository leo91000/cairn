package build.cairn.app.ui

import build.cairn.app.data.*
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

/** What a reader opens of summarized activity: details, folded runs and subagent steps. */
class ActivityReaderTest {
    private val chatId = "7d0f3a2e-5b1c-4e8f-9a6d-2c4b8e1f0a35"

    private fun item(
        id: Long,
        type: String = "item.completed",
        body: JsonObjectBuilder.() -> Unit,
    ) =
        ChatEvent(
            id = id,
            createdAt = id * 1000,
            type = type,
            text = "",
            chatId = chatId,
            payload = buildJsonObject { put("item", buildJsonObject(body)) },
        )

    private fun command(
        id: Long,
        itemId: String,
        command: String,
        parent: String? = null,
        output: String? = null,
        running: Boolean = false,
    ) =
        item(id, if (running) "item.started" else "item.completed") {
            put("id", itemId)
            put("type", "command_execution")
            put("command", command)
            if (parent != null) put("parent_id", parent)
            if (output == null) {
                put("detail_omitted", true)
                put("output_tail", "ok")
            } else put("aggregated_output", output)
            if (running) put("status", "in_progress") else put("exit_code", 0)
        }

    private fun subagent(
        id: Long,
        itemId: String,
        parent: String? = null,
        replaces: String? = null,
    ) =
        item(id, "item.started") {
            put("id", itemId)
            put("type", "subagent")
            put("name", itemId)
            put("status", "in_progress")
            if (parent != null) put("parent_id", parent)
            if (replaces != null) put("replaces_id", replaces)
        }

    /** Records what the reader asked for and answers from fixed events. */
    private class Source(
        val content: Map<Long, ChatEvent> = emptyMap(),
        val pages: MutableList<OpenedActivity> = mutableListOf(),
    ) : ActivitySource {
        val contentReads = mutableListOf<Long>()
        val activityReads = mutableListOf<Triple<Long, Long, List<String>?>>()
        var failing = false

        override suspend fun content(chatId: String, eventId: Long): ChatEvent {
            contentReads += eventId
            if (failing) error("Hors ligne")
            return content.getValue(eventId)
        }

        override suspend fun activity(
            chatId: String,
            after: Long,
            before: Long,
            parentIds: List<String>?,
            finishedFrom: Long?,
        ): OpenedActivity {
            activityReads += Triple(after, before, parentIds)
            if (failing) error("Hors ligne")
            return pages.removeAt(0)
        }
    }

    @Test
    fun `details read while a call runs stay bounded`() = runBlocking {
        val events =
            (1L..(MAX_DETAILS + 20)).associateWith {
                command(it, "build", "cargo build", output = "line $it")
            }
        val reader = ActivityReader(Source(events), CoroutineScope(Dispatchers.Unconfined))
        events.keys.forEach { reader.loadDetails(chatId, it) }
        // The oldest snapshots are forgotten, the latest ones kept.
        assertNull(reader.details(chatId, 1))
        assertTrue(reader.details(chatId, MAX_DETAILS + 20L) is Opened.Read)
        assertTrue(reader.details(chatId, 21) is Opened.Read)
    }

    @Test
    fun `a call arrives as a summary that renders without its details`() {
        val summary =
            item(4) {
                put("id", "build")
                put("type", "command_execution")
                put("command", "cargo build")
                put("status", "completed")
                put("exit_code", 0)
                put("output_tail", "Finished dev profile")
                put("output_bytes", 18_000)
                put("detail_omitted", true)
                // Earlier snapshots of the call were dropped: it started at the first of them.
                put("started_at", 1000)
            }
        val p = presentActivity(summary)
        assertTrue(p.omitted)
        assertEquals("cargo build", p.command)
        assertEquals("", p.output)
        assertEquals("Finished dev profile", p.outputTail)
        assertEquals(0, p.exitCode)
        assertEquals(1000L, p.startedAt)
        assertEquals(3000L, p.durationMs)
        assertEquals(chatId, p.chatId)
        assertEquals(4L, p.eventId)
        assertFalse(presentActivity(command(5, "c", "ls", output = "a\nb")).omitted)

        val folded =
            ChatEvent(
                id = 9,
                createdAt = 9000,
                type = FOLDED_ACTIVITY,
                text = "",
                chatId = chatId,
                payload =
                    buildJsonObject {
                        put("from", 5)
                        put("to", 9)
                        put("count", 4)
                        put("startedAt", 5000)
                        put(
                            "kinds",
                            buildJsonObject {
                                put("command_execution", 3)
                                put("file_change", 1)
                            },
                        )
                    },
            )
        val run = presentActivity(folded)
        assertEquals(ActivityKind.FOLDED, run.kind)
        assertEquals("4 actions", run.title)
        assertEquals("3 commandes · 1 modification de fichier", run.subtitle)
        assertEquals(
            FoldedRun(5, 9, 4, 5000, mapOf("command_execution" to 3L, "file_change" to 1L)),
            run.folded,
        )
        assertEquals("A modifié 1 fichier, lancé 3 commandes", actionSentence(listOf(run)))
        // A folded run is one row of its activity group.
        val group = fixtureEntries(listOf(folded), chat = true).single()
        assertEquals(listOf(folded), group.events)
    }

    @Test
    fun `details are read once when opened and retried after a failure`() = runBlocking {
        val full = command(4, "build", "cargo build", output = "Compiling\nFinished")
        val source = Source(content = mapOf(4L to full))
        val reader = ActivityReader(source, this)
        source.failing = true
        reader.loadDetails(chatId, 4)
        assertTrue(reader.details(chatId, 4) is Opened.Failed)

        source.failing = false
        reader.loadDetails(chatId, 4)
        reader.loadDetails(chatId, 4)
        assertEquals(listOf(4L, 4L), source.contentReads)
        val read = (reader.details(chatId, 4) as Opened.Read).value
        assertEquals("Compiling\nFinished", presentActivity(read).output)
    }

    @Test
    fun `a folded run reads the calls between its bounds and replaces itself`() = runBlocking {
        val calls = (5L..9L).map { command(it, "c$it", "ls") }
        val source = Source(pages = mutableListOf(OpenedActivity(calls, 9)))
        val expanded = mutableListOf<Pair<Long, List<ChatEvent>>>()
        val generations = mutableListOf<Long>()
        val scope = CoroutineScope(Dispatchers.Unconfined + Job())
        var generation = 3L
        val reader =
            ActivityReader(
                source,
                scope,
                { id, events, read ->
                    expanded += id to events
                    generations += read
                    true
                },
                { generation++ },
            )
        val folded =
            ActivityPresentation(
                ActivityKind.FOLDED,
                "5 actions",
                chatId = chatId,
                eventId = 9,
                folded = FoldedRun(5, 9, 5, 5000, mapOf("command_execution" to 5L)),
            )
        reader.expand(folded)
        withTimeout(5000) { while (expanded.isEmpty()) kotlinx.coroutines.delay(10) }
        assertEquals(listOf(Triple(4L, 10L, null as List<String>?)), source.activityReads)
        assertEquals(listOf(9L to calls), expanded)
        // The save carries the saved history's generation from before the read.
        assertEquals(listOf(3L), generations)
        assertNull(reader.fold(folded))

        // A history that no longer holds it, or a failed read, can be retried.
        val stale = ActivityReader(Source(pages = mutableListOf(OpenedActivity(calls, 9))), scope)
        stale.expand(folded)
        withTimeout(5000) {
            while (stale.fold(folded) !is Opened.Failed) kotlinx.coroutines.delay(10)
        }
        scope.cancel()
    }

    @Test
    fun `subagent steps load when opened and follow it while it works`() = runBlocking {
        val events =
            listOf(
                subagent(1, "spawn"),
                command(2, "early-read", "pwd", parent = "early"),
                command(3, "grep", "rg -n webhook", parent = "spawn", running = true),
                subagent(4, "nested", parent = "spawn"),
                command(5, "inner", "ls", parent = "nested"),
            )
        val agent =
            subagentTimeline(
                    listOf(
                        subagent(1, "spawn", replaces = "early"),
                        command(3, "grep", "rg -n webhook", parent = "spawn", running = true),
                    )
                )
                .anchors
                .values
                .single()
        // The history's latest step says what it does; its steps are not read yet.
        assertTrue(agent.steps.isEmpty())
        assertEquals("Rechercher dans les fichiers · rg -n webhook", agent.summary(true))
        assertEquals(listOf("spawn", "early"), agent.itemIds)

        val source =
            Source(
                pages =
                    mutableListOf(
                        OpenedActivity(events.filter { it.id in listOf(2L, 3L, 4L) }, 4),
                        // The step finished meanwhile: its later event replaces it.
                        OpenedActivity(
                            listOf(command(6, "grep", "rg -n webhook", parent = "spawn")),
                            6,
                        ),
                    )
            )
        val reader = ActivityReader(source, this)
        assertSame(agent, reader.opened(agent))
        reader.loadSteps(agent)
        assertEquals(
            Triple(0L, 9_007_199_254_740_991L, listOf("spawn", "early")),
            source.activityReads[0],
        )
        var opened = reader.opened(agent)
        assertEquals(
            listOf("pwd" to "Terminé", "rg -n webhook" to "En cours", "nested" to "agent"),
            opened.steps.map {
                when (it) {
                    is SubagentStep.Action -> it.activity.command to it.activity.state
                    is SubagentStep.Agent -> it.agent.name to "agent"
                }
            },
        )
        val nested = (opened.steps.last() as SubagentStep.Agent).agent
        assertEquals(listOf("nested"), nested.itemIds)
        assertTrue(nested.steps.isEmpty())

        reader.loadSteps(agent)
        assertEquals(4L, source.activityReads[1].first)
        opened = reader.opened(agent)
        assertEquals(
            listOf("pwd" to "Terminé", "rg -n webhook" to "Terminé"),
            opened.steps.filterIsInstance<SubagentStep.Action>().map {
                it.activity.command to it.activity.state
            },
        )
        assertEquals(6L, reader.steps(agent)?.nextAfter)
    }
}
