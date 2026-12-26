package build.cairn.app.ui

import build.cairn.app.data.ChatEvent
import build.cairn.app.data.TimelineCard
import build.cairn.contracts.TimelineChange
import build.cairn.contracts.TimelineContent
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class TimelineTest {
    @Test
    fun `run log retains a changed notice whose source is outside the loaded window`() {
        val (events, cards) = timelineCorpus().first()
        val card = cards.first { it.content is TimelineContent.C }
        val entries = timelineEntries(events.filter { it.id != card.source }, cards = listOf(card))
        assertEquals(1, entries.count { it.card?.id == card.id })
    }

    @Test
    fun `the conversation and run log present the server's cards for the shared corpus`() {
        val runs = timelineCorpus()
        fun shown(index: Int) =
            timelineEntries(runs[index].first, chat = true, cards = runs[index].second)
                .mapNotNull { entry ->
                    when {
                        entry.message -> entry.card!!.messageText()
                        entry.notice ->
                            presentNotice((entry.card!!.content as TimelineContent.C).notice).title
                        entry.events.isNotEmpty() -> "group"
                        else -> null
                    }
                }
        assertEquals(
            listOf(
                "Fix the build",
                "Looking at the build. Fixed.",
                "group",
                "And the tests?",
                "Tests pass.",
                "Deploy it",
                "L’agent a rencontré une erreur après 1 nouvelle tentative automatique",
            ),
            shown(0),
        )
        assertEquals(
            listOf(
                "(private answer)",
                "Ce tour passe en vitesse Standard",
                "Working on it",
                "Avertissement de Claude Code",
                "Exécution annulée",
            ),
            shown(1),
        )
        // Plain process output remains an activity step, not a timeline card.
        assertEquals(
            listOf("Partial", "group", "L’exécuteur a échoué", "Exécution interrompue"),
            shown(2),
        )
        val via =
            timelineEntries(runs[0].first, chat = true, cards = runs[0].second).mapNotNull {
                (it.card?.content as? TimelineContent.B)?.via
            }
        assertEquals(listOf("OpenRouter"), via)

        // The run log keeps every lifecycle card among the activity, presented by its card.
        val log = timelineEntries(runs[0].first, cards = runs[0].second)
        val rows =
            log.filter { it.events.isNotEmpty() }
                .flatMap { entry ->
                    entry.events.map { e ->
                        entry.notices[e.id]?.let(::presentNotice) ?: presentActivity(e)
                    }
                }
        val connections = rows.filter { it.title == "Connexion interrompue" }
        assertEquals(2, connections.size)
        assertTrue(connections.all { it.state == RECOVERED_STATE && !it.failed })
        assertTrue(
            rows.any { it.title == "Erreur temporaire — nouvelle tentative automatique 1/3" }
        )
        val diagnostic = rows.last()
        assertEquals("Diagnostic de l’agent", diagnostic.title)
        assertTrue(diagnostic.verbatim)
        assertTrue(diagnostic.output.startsWith("{\"type\":\"turn.completed\"}"))
        // No lifecycle event renders twice: one command is the only tool step.
        assertEquals(
            1,
            rows.count { it.kind != ActivityKind.NOTICE && it.kind != ActivityKind.OUTPUT },
        )
    }

    @Test
    fun `chat counts folded visible tools despite diagnostics and gaps in global event ids`() {
        val events =
            (0L..64L).flatMap { index ->
                val id = 1000L + index * 100L
                listOf(
                    event(id, "item.started", "tool$index"),
                    event(id + 1, "diagnostic").copy(text = "heartbeat"),
                    event(id + 2, "item.updated", "tool$index"),
                    event(id + 3, "item.completed", "tool$index", status = "completed"),
                )
            }
        val groups = fixtureEntries(events, chat = true)
        assertEquals(listOf(65), groups.map { it.events.size })
        assertEquals(65, groups.flatMap { it.events }.size)
    }

    @Test
    fun `a group keeps its key when older pages arrive or tools append`() {
        val events = (1L..191L).map { event(it, "item.completed", "tool$it") }
        for (chat in listOf(false, true)) {
            val keys = TimelineKeys()
            val loaded = keys.stabilize("h", fixtureEntries(events.subList(100, 160), chat))
            val extended = keys.stabilize("h", fixtureEntries(events, chat))
            assertEquals(loaded.single().key, extended.single().key)
            assertEquals(events, extended.single().events)
        }
    }

    @Test
    fun `full groups remain stable when tool ids repeat in later turns`() {
        val events =
            (0L..29L).map { event(it + 1, "item.completed", "tool$it") } +
                listOf(event(31, "chat.user"), event(32, "turn.started")) +
                (0L..29L).map { event(it + 33, "item.completed", "tool${it - 5}") }
        val keys = TimelineKeys()
        val first = keys.stabilize("h", fixtureEntries(events, chat = true))
        // The person's message is its card's row, between the two full groups.
        assertEquals(listOf(30, 0, 30), first.map { it.events.size })
        assertEquals(first, keys.stabilize("h", fixtureEntries(events, chat = true)))
    }

    @Test
    fun `folded older starts preserve full group membership and key`() {
        val older = (0L..29L).map { event(it + 1, "item.started", "tool$it") }
        val loaded = (0L..59L).map { event(it + 100, "item.completed", "tool$it") }
        val keys = TimelineKeys()
        val first = keys.stabilize("h", fixtureEntries(loaded, chat = true))
        val extended = keys.stabilize("h", fixtureEntries(older + loaded, chat = true))
        assertEquals(first.map { it.key }, extended.map { it.key })
        assertEquals(listOf(60), extended.map { it.events.size })
        assertEquals(
            first.map { entry -> entry.events.map { it.item().string("id") } },
            extended.map { entry -> entry.events.map { it.item().string("id") } },
        )
    }

    @Test
    fun `a moved tool keeps the group key and every other call`() {
        val tools = (0L..89L).map { event(it + 3, "item.completed", "tool$it") }
        val notice = event(2, "diagnostic")
        val start = event(1, "item.started", "tool0")
        val keys = TimelineKeys()
        val first = keys.stabilize("h", fixtureEntries(listOf(notice) + tools))
        val extended = keys.stabilize("h", fixtureEntries(listOf(start, notice) + tools))
        assertEquals(first.map { it.key }, extended.map { it.key })
        assertEquals(tools.drop(1), extended.flatMap { it.events }.filter { it.id > 3 })
        assertEquals(extended.size, extended.map { it.key }.distinct().size)
    }

    @Test
    fun `the largest part keeps its row when a call moves across a message`() {
        val keys = TimelineKeys()
        val window =
            listOf(event(2, "chat.user")) + (3L..67L).map { event(it, "item.completed", "tool$it") }
        val original = keys.stabilize("h", fixtureEntries(window, chat = true))
        val earlier = listOf(event(1, "item.started", "tool3")) + window
        val extended = keys.stabilize("h", fixtureEntries(earlier, chat = true))
        assertEquals(64, extended.last().events.size)
        assertEquals(original.last().key, extended.last().key)
        assertNotEquals(extended.first().key, extended.last().key)

        val focused = TimelineKeys()
        val open = focused.stabilize("h", fixtureEntries(window, chat = true)).last().key
        focused.anchor(open, 3L)
        val split = focused.stabilize("h", fixtureEntries(earlier, chat = true))
        assertEquals(open, split.first().key)
        assertNotEquals(open, split.last().key)
    }

    @Test
    fun `a selected call wins when two open groups compete for one row`() {
        val keys = TimelineKeys()
        val events =
            listOf(
                event(2, "item.completed", "a"),
                event(3, "item.completed", "b"),
                event(4, "chat.user"),
                event(5, "item.completed", "c"),
                event(6, "item.completed", "d"),
            )
        val before = keys.stabilize("h", fixtureEntries(events, chat = true))
        keys.anchor(before.first().key, 2, sheet = true)
        keys.anchor(before.last().key, 6)

        val start = event(1, "item.started", "d")
        val after = keys.stabilize("h", fixtureEntries(listOf(start) + events, chat = true))
        assertEquals(listOf(1L, 2L, 3L), after.first().events.map { it.id })
        assertEquals(before.map { it.key }, after.map { it.key })
    }

    @Test
    fun `a thousand tools share one summary after folding updates`() {
        val events = (1L..1001L).map { event(it, "item.completed", "tool$it") }
        for (chat in listOf(false, true)) {
            val rows = fixtureEntries(events, chat)
            assertEquals(1, rows.size)
            assertEquals(events.map { it.id }, rows.flatMap { it.events }.map { it.id })
            assertEquals(rows.size, rows.map { it.key }.distinct().size)
        }
    }

    @Test
    fun `cached calls refresh their status and detail source without rebuilding the other calls`() {
        val cache = ActivityPresentationCache()
        val events = listOf(event(1, "item.started", "first"), event(2, "item.started", "second"))
        fun show(items: List<ChatEvent>) =
            cache.present(timelineEntries(items, chat = true).single())
        val initial = show(events)
        val changed = show(events + event(3, "item.completed", "first", status = "completed"))
        assertSame(initial[1], changed[1])
        assertNotSame(initial[0], changed[0])
        assertEquals(3L, changed[0].eventId)
        assertEquals(listOf(1L, 3L), changed[0].sourceIds)
        assertFalse(changed[0].isRunning())
    }

    private fun event(
        id: Long,
        type: String,
        itemId: String = "",
        itemType: String = "command_execution",
        status: String = "in_progress",
    ) =
        ChatEvent(
            id = id,
            createdAt = id * 1000,
            type = type,
            text = "",
            payload =
                (if (itemId.isEmpty()) null
                    else
                        mapOf(
                            "item" to
                                buildJsonObject {
                                    put("id", itemId)
                                    put("type", itemType)
                                    put("status", status)
                                }
                        ))
                    ?.let { kotlinx.serialization.json.JsonObject(it) },
        )

    @Test
    fun `assistant key survives appended text, cache restoration and reused ids`() {
        val accumulator = build.cairn.app.data.LiveAccumulator()
        fun reply(position: Long, revision: Long, text: String, turn: Long = 1) =
            TimelineCard(
                attempt = 0,
                content = TimelineContent.B(itemId = "answer", state = "running", text = text),
                createdAt = position,
                id = "message:$turn:answer",
                position = position,
                revision = revision,
                chatId = "",
                source = revision,
                turn = turn,
                updatedAt = revision,
            )
        accumulator.append(emptyList(), listOf(TimelineChange.A(reply(1, 1, "Hel"))), 1)
        val key = timelineEntries(emptyList(), cards = accumulator.entries).single().key
        accumulator.append(
            emptyList(),
            listOf(
                TimelineChange.B(
                    id = "message:1:answer",
                    revision = 9,
                    source = 9,
                    text = "lo",
                    updatedAt = 9,
                )
            ),
            9,
        )
        assertEquals("Hello", accumulator.entries.single().messageText())
        assertEquals(key, timelineEntries(emptyList(), cards = accumulator.entries).single().key)
        val restored = build.cairn.app.data.LiveAccumulator()
        val encoded = build.cairn.app.data.wireJson.encodeToString(accumulator.entries)
        restored.restore(emptyList(), 9, build.cairn.app.data.wireJson.decodeFromString(encoded))
        assertEquals(key, timelineEntries(emptyList(), cards = restored.entries).single().key)
        restored.append(
            listOf(event(11, "turn.started").copy(timeline = true)),
            listOf(TimelineChange.A(reply(12, 12, "Next", 2))),
            12,
        )
        val keys =
            timelineEntries(restored.events, cards = restored.entries)
                .filter { it.message }
                .map { it.key }
        assertEquals(2, keys.distinct().size)
        assertEquals(key, keys.first())
        // An appended text without the baseline this stream delivered is refused.
        assertThrows(IllegalArgumentException::class.java) {
            build.cairn.app.data
                .LiveAccumulator()
                .append(
                    emptyList(),
                    listOf(
                        TimelineChange.B(
                            id = "missing",
                            revision = 2,
                            source = 2,
                            text = "x",
                            updatedAt = 2,
                        )
                    ),
                )
        }
    }

    @Test
    fun `tool updates stay in their original group across assistant messages`() {
        val rows =
            fixtureEntries(
                listOf(
                    event(1, "item.started", "tool"),
                    event(2, "item.completed", "answer", "agent_message"),
                    event(3, "item.completed", "tool", status = "completed"),
                )
            )
        assertEquals(2, rows.size)
        assertFalse(rows[0].message)
        assertEquals(1, rows[0].events.size)
        assertEquals("completed", rows[0].events.single().item().string("status"))
        assertEquals("activity:1", rows[0].key)
        assertTrue(rows[1].message)
    }

    @Test
    fun `reused tool ids in later turns remain independent`() {
        val rows =
            fixtureEntries(
                listOf(
                    event(1, "item.completed", "tool", status = "failed"),
                    event(2, "turn.started"),
                    event(3, "item.started", "tool"),
                )
            )
        assertEquals(3, rows.single().events.size)
        assertEquals("failed", rows.single().events.first().item().string("status"))
    }

    @Test
    fun `reused proposal ids after completion and failure stay in separate turns`() {
        val rows =
            fixtureEntries(
                listOf(
                    event(1, "item.completed", "proposal", "proposed_plan"),
                    event(2, "turn.completed"),
                    event(3, "item.completed", "proposal", "proposed_plan"),
                    event(4, "turn.failed"),
                    event(5, "item.completed", "proposal", "proposed_plan"),
                )
            )

        val proposals = rows.flatMap { row ->
            row.events.filter { it.item().string("type") == "proposed_plan" }
        }
        assertEquals(listOf(1L, 3L, 5L), proposals.map { it.id })
    }

    @Test
    fun `user messages separate action groups without losing errors`() {
        val rows =
            fixtureEntries(
                listOf(
                    event(1, "turn.failed"),
                    event(2, "chat.user"),
                    event(3, "item.started", "tool"),
                )
            )
        assertEquals(listOf(false, true, false), rows.map { it.message })
        assertEquals("turn.failed", rows.first().events.single().type)
    }

    @Test
    fun `files stay with their response and keep latest version per message`() {
        val entries =
            fixtureEntries(
                listOf(
                    event(1, "item.completed", "answer-1", "agent_message"),
                    event(3, "chat.user"),
                    event(5, "item.completed", "answer-2", "agent_message"),
                )
            )
        fun file(id: String, message: String, version: Long, time: Long) =
            build.cairn.app.data.Deliverable(
                id = id,
                chatId = "chat",
                messageId = message,
                key = "report",
                version = version,
                createdAt = time,
            )
        val result =
            deliveryTimeline(
                entries,
                listOf(
                    file("old", "a", 1, 500),
                    file("first", "a", 2, 900),
                    file("second", "b", 1, 4500),
                ),
            )
        assertEquals(
            listOf(
                "message:0:answer-1",
                "files:message:0:answer-1",
                "user:3",
                "message:0:answer-2",
                "files:message:0:answer-2",
            ),
            result.map { it.key },
        )
        assertEquals(listOf("first", "second"), result.flatMap { it.files }.map { it.id })
    }

    @Test
    fun `timestamp-only expiration returns with the page containing the previous messages`() {
        val (events, cards) = withTimeline(listOf(event(1, "chat.user"), event(4, "chat.user")))
        fun history(start: Int, end: Int = cards.size) =
            timelineEntries(
                events.subList(start, end),
                chat = true,
                cards = cards.subList(start, end),
                environmentExpiredAt = 3000,
                hasOlder = true,
            )
        // A pending send is shown separately until the first message is acknowledged.
        assertEquals(listOf("user:1", "expiration:3000"), history(0, 1).map { it.key })
        assertEquals(listOf("user:4"), history(1).map { it.key })
        val entries = history(0)
        assertEquals(listOf("user:1", "expiration:3000", "user:4"), entries.map { it.key })

        // A file published without a subsequent reply stays above the divider.
        val file =
            build.cairn.app.data.Deliverable(
                id = "file",
                chatId = "chat",
                key = "report",
                createdAt = 2000,
            )
        assertEquals(
            listOf("user:1", "files:user:1", "expiration:3000", "user:4"),
            deliveryTimeline(entries, listOf(file)).map { it.key },
        )
    }

    @Test
    fun `publication before a new user message remains before that message`() {
        val file =
            build.cairn.app.data.Deliverable(
                id = "file",
                chatId = "chat",
                key = "report",
                createdAt = 500,
            )
        val result = deliveryTimeline(fixtureEntries(listOf(event(1, "chat.user"))), listOf(file))
        assertEquals("file", result.first().files.single().id)
        assertTrue(result.last().message)
        assertEquals("file", deliveryTimeline(emptyList(), listOf(file)).single().files.single().id)
    }

    @Test
    fun `an older page extending the first activity group keeps its row key`() {
        val keys = TimelineKeys()
        val window =
            listOf(
                event(10, "item.completed", "cmd-2", status = "completed"),
                event(11, "item.completed", "cmd-3", status = "completed"),
                event(12, "item.completed", "answer", "agent_message"),
            )
        val first = keys.stabilize("v2:run:1", fixtureEntries(window, chat = true))
        val group = first.first().key
        // The page ends inside the same group and folds the start of a command already shown.
        val page =
            listOf(
                event(5, "chat.user"),
                event(6, "item.started", "cmd-1"),
                event(7, "item.started", "cmd-2"),
            )
        val extended = keys.stabilize("v2:run:1", fixtureEntries(page + window, chat = true))
        assertEquals(listOf("user:5", group, "message:0:answer"), extended.map { it.key })
        assertEquals(3, extended[1].events.size)
        assertEquals("Keys stay unique", extended.size, extended.map { it.key }.distinct().size)
        // A different history starts from natural keys again.
        assertEquals(
            fixtureEntries(page + window, chat = true).map { it.key },
            keys.stabilize("v2:other:1", fixtureEntries(page + window, chat = true)).map {
                it.key
            },
        )
    }

    @Test
    fun `a retry without a turn start keeps interrupted and reused command IDs separate`() {
        val start = event(1, "item.started", "cmd")
        val attempt =
            event(2, "status")
                .copy(
                    timeline = true,
                    text = "Preparing workspace",
                    payload = buildJsonObject { put("attempt", true) },
                )
        val failed = attempt.copy(type = "runner.failed", payload = null)
        val cache = ActivityPresentationCache()
        val failure = timelineEntries(listOf(start, failed), chat = true).single()
        assertEquals("Arrêté", cache.present(failure).single().state)
        val done =
            event(3, "item.completed", "cmd", status = "completed")
                .copy(
                    createdAt = 11000,
                    payload =
                        buildJsonObject {
                            putJsonObject("item") {
                                put("id", "cmd")
                                put("type", "command_execution")
                                put("status", "completed")
                                put("started_at", 10000)
                            }
                        },
                )
        val row = timelineEntries(listOf(start, attempt, done), chat = true).single()
        val calls = cache.present(row)
        assertEquals(listOf("Arrêté", "Terminé"), calls.map { it.state })
        assertEquals(listOf(listOf(1L), listOf(3L)), calls.map { it.sourceIds })
        assertEquals(1000L, calls.last().durationMs)
        assertEquals("", workingStep(listOf(start, attempt), "Cairn", 500L).detail)
    }

    @Test
    fun `a live call keeps its start until a later completion snapshot`() {
        val started = event(1, "item.started", "cmd", status = "in_progress").copy(createdAt = 1000)
        val finished =
            event(2, "item.completed", "cmd", status = "completed").copy(createdAt = 4000)
        val entry = timelineEntries(listOf(started, finished), chat = true).single()
        val cache = ActivityPresentationCache()
        val presentation = cache.present(entry).single()
        assertEquals(3000L, presentation.durationMs)
        assertEquals(4000L, entry.events.single().createdAt)
        assertEquals(finished.payload, entry.events.single().payload)
        assertEquals(presentActivity(finished).raw, presentation.raw)

        val revised =
            timelineEntries(listOf(started.copy(createdAt = 500), finished), chat = true).single()
        assertEquals(3500L, cache.present(revised).single().durationMs)
    }

    @Test
    fun `a folded command that was the only row of the first group keeps its key`() {
        val keys = TimelineKeys()
        val window =
            listOf(
                event(20, "item.completed", "cmd", status = "completed"),
                event(21, "item.completed", "answer", "agent_message"),
            )
        val group = keys.stabilize("h", fixtureEntries(window, chat = true)).first().key
        val extended =
            keys.stabilize(
                "h",
                fixtureEntries(listOf(event(19, "item.started", "cmd")) + window, chat = true),
            )
        assertEquals(group, extended.first().key)
    }

    @Test
    fun `the shared corpus carries calls as summaries the timeline presents`() {
        val calls =
            timelineCorpus()
                .flatMap { it.first }
                .filter { it.item().string("type") == "command_execution" }
        assertTrue(calls.isNotEmpty())
        for (call in calls) {
            val item = call.item()
            // Summaries never carry a command's whole output.
            assertNull(item?.get("aggregated_output"))
            val p = presentActivity(call)
            assertEquals(item?.get("detail_omitted") == JsonPrimitive(true), p.omitted)
            assertEquals(item.string("output_tail"), p.outputTail)
            // A summary that replaced earlier snapshots starts at the first of them.
            val startedAt = (item?.get("started_at") as? JsonPrimitive)?.longOrNull
            assertEquals(startedAt ?: call.createdAt, p.startedAt)
        }
        assertTrue(calls.any { presentActivity(it).omitted })
    }

    @Test
    fun `runtime disk notices render as conversation dividers with structured and legacy payloads`() {
        val gib = 1024L * 1024L * 1024L
        val events =
            listOf(
                ChatEvent(
                    id = 10,
                    chatId = "chat",
                    createdAt = 1000,
                    type = "status",
                    text =
                        "Cairn runtime disk notice. Cairn granted additional shared capacity and is expanding the filesystem.",
                    payload =
                        buildJsonObject {
                            put("type", "runtime.disk_notice")
                            put(
                                "capacity",
                                buildJsonObject {
                                    put("capturedAt", 1000L)
                                    put("workspaceBytes", 30L * gib)
                                    put("temporaryBytes", 64L * 1024L * 1024L)
                                    put("allowanceBytes", 44L * gib)
                                },
                            )
                        },
                ),
                ChatEvent(
                    id = 11,
                    chatId = "chat",
                    createdAt = 1000,
                    type = "status",
                    text = "Cairn runtime disk notice.",
                    payload =
                        buildJsonObject {
                            put("type", "runtime.disk_notice")
                            put("reason", "granted")
                            put(
                                "capacity",
                                buildJsonObject {
                                    put("capturedAt", 1000L)
                                    put("workspaceBytes", 30L * gib)
                                    put("temporaryBytes", 64L * 1024L * 1024L)
                                    put("allowanceBytes", 44L * gib)
                                },
                            )
                        },
                ),
                ChatEvent(
                    id = 12,
                    chatId = "chat",
                    createdAt = 2000,
                    type = "status",
                    text = "Cairn runtime disk notice.",
                    payload =
                        buildJsonObject {
                            put("type", "runtime.disk_notice")
                            put("reason", "task-limit")
                            put(
                                "capacity",
                                buildJsonObject {
                                    put("capturedAt", 2000L)
                                    put("workspaceBytes", 60L * gib)
                                    put("temporaryBytes", 0L)
                                    put("allowanceBytes", 64L * gib)
                                },
                            )
                        },
                ),
            )
        val dividers = timelineEntries(events, chat = true).mapNotNull { it.diskNotice }
        assertEquals(
            listOf(
                DiskNotice("granted", 30L * gib + 64L * 1024L * 1024L, 44L * gib),
                DiskNotice("task-limit", 60L * gib, 64L * gib),
            ),
            dividers,
        )
        assertTrue(timelineEntries(events, chat = false).none { it.diskNotice != null })
    }

    /** The server's UI events and cards for the corpus web renders too. */
    private fun timelineCorpus(): List<Pair<List<ChatEvent>, List<TimelineCard>>> {
        val corpus =
            build.cairn.app.data.wireJson
                .parseToJsonElement(
                    java.io.File(System.getProperty("cairn.timelineCorpus")).readText()
                )
                .jsonObject
        val items = (corpus["chats"] ?: corpus.getValue("runs")).jsonArray
        return items.map { item ->
            val value = item.jsonObject
            build.cairn.app.data.wireJson.decodeFromJsonElement<List<ChatEvent>>(
                value.getValue("events")
            ) to
                build.cairn.app.data.wireJson.decodeFromJsonElement<List<TimelineCard>>(
                    value.getValue("entries")
                )
        }
    }
}
