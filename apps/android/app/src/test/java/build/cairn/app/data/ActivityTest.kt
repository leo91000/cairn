package build.cairn.app.data

import build.cairn.contracts.TimelineChange
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

/** Folded runs of calls, and conversations read ahead of opening them. */
class ActivityTest {
    private fun call(id: Long, command: String = "ls") =
        ChatEvent(
            id = id,
            createdAt = id * 1000,
            type = "item.completed",
            text = "",
            chatId = "c",
            payload =
                buildJsonObject {
                    put(
                        "item",
                        buildJsonObject {
                            put("id", "call-$id")
                            put("type", "command_execution")
                            put("command", command)
                            put("status", "completed")
                            put("exit_code", 0)
                            put("detail_omitted", true)
                        },
                    )
                },
        )

    private fun folded(from: Long, to: Long) =
        ChatEvent(
            id = to,
            createdAt = to * 1000,
            type = FOLDED_ACTIVITY,
            text = "",
            chatId = "c",
            payload =
                buildJsonObject {
                    put("from", from)
                    put("to", to)
                    put("count", to - from + 1)
                    put("startedAt", from * 1000)
                    put("kinds", buildJsonObject { put("command_execution", to - from + 1) })
                },
        )

    private fun user(id: Long) =
        ChatEvent(id = id, createdAt = id * 1000, type = "chat.user", text = "Go", chatId = "c")

    private fun usage(id: Long) =
        ChatEvent(id = id, createdAt = id * 1000, type = "context.usage", text = "", chatId = "c")

    @Test
    fun `an expanded folded run is replaced by its calls in event order`() {
        // A usage measurement inside the run was delivered before the folded event.
        val events = listOf(user(1), usage(3), folded(2, 5), user(6))
        val calls = listOf(call(2), usage(3), call(4), call(5))
        val spliced = spliceFolded(events, mapOf(5L to calls))
        assertEquals(listOf(1L, 2L, 3L, 4L, 5L, 6L), spliced.map { it.id })
        assertTrue(spliced.none { it.type == FOLDED_ACTIVITY })
        // Nothing expanded leaves the history as it is.
        assertSame(events, spliceFolded(events, emptyMap()))
        assertSame(events, spliceFolded(events, mapOf(42L to calls)))
    }

    @Test
    fun `unfolding a tail past the page size keeps one summary and one history revision`() {
        val pages = OlderPages()
        val snapshot = LiveSnapshot(events = listOf(call(1), folded(2, 31)), history = "chat")
        val expanded = checkNotNull(pages.expand(31, (2L..31L).map { call(it) }, snapshot))
        val rows = build.cairn.app.ui.timelineEntries(expanded.events, chat = true)
        assertEquals((1L..31L).toList(), rows.single().events.map { it.id })
        assertEquals(1L, pages.historyRevision)
        pages.display(snapshot)
        assertEquals(1L, pages.historyRevision)
    }

    @Test
    fun `prepending calls preserves one summary across the page boundary and marks a history revision`() {
        for (count in listOf(1, 29)) {
            val pages = OlderPages()
            val current =
                LiveSnapshot(events = listOf(call(30), call(31)), history = "chat", oldest = 30)
            val first = 30L - count
            val page =
                HistoryPage(
                    events = (first..29L).map { call(it) },
                    history = "chat",
                    oldest = first,
                    hasOlder = false,
                )
            val merged = checkNotNull(pages.apply(page, current, current))
            val rows = build.cairn.app.ui.timelineEntries(merged.events, chat = true)
            assertEquals((first..31L).toList(), rows.single().events.map { it.id })
            assertEquals(1L, pages.historyRevision)
        }
    }

    @Test
    fun `older pages keep an expanded run expanded across stream snapshots and pages`() {
        val pages = OlderPages()
        val snapshot =
            LiveSnapshot(
                events = listOf(user(10), folded(11, 14), user(15)),
                history = "h",
                epoch = 1,
                oldest = 10,
                hasOlder = true,
                cursor = 15,
            )
        val calls = (11L..14L).map { call(it) }
        // A folded run that is not loaded cannot be expanded.
        assertNull(pages.expand(99, calls, snapshot))

        val expanded = checkNotNull(pages.expand(14, calls, snapshot))
        assertEquals(listOf(10L, 11L, 12L, 13L, 14L, 15L), expanded.events.map { it.id })
        assertEquals(FOLDED_ACTIVITY, snapshot.events[1].type)

        // The stream's next snapshot still carries the folded event; the reader keeps its calls.
        val next = snapshot.copy(events = snapshot.events + user(16), cursor = 16)
        assertEquals(
            listOf(10L, 11L, 12L, 13L, 14L, 15L, 16L),
            pages.display(next).events.map { it.id },
        )
        // An older page joins without folding the run again.
        val older =
            HistoryPage(events = listOf(user(5)), history = "h", oldest = 5, hasOlder = false)
        assertEquals(
            listOf(5L, 10L, 11L, 12L, 13L, 14L, 15L, 16L),
            checkNotNull(pages.apply(older, next, next)).events.map { it.id },
        )
        // A replaced history forgets what the reader opened in the previous one.
        val replaced = next.copy(epoch = 2)
        assertEquals(next.events, pages.display(replaced).events)
    }

    @Test
    fun `opening batches apply to a fresh reader and resume from their cursor`() = runBlocking {
        val execution = ConversationExecution(chatId = "c", status = "running")
        val page =
            OpeningPage(
                listOf(
                    LiveBatch(
                        events = listOf(user(1), folded(2, 4)),
                        state = LiveState(execution = execution, chat = Chat(id = "c")),
                        reset = true,
                        more = true,
                        history = "v2:r:1",
                        oldest = 1,
                        hasOlder = true,
                    ),
                    LiveBatch(
                        events = listOf(call(5)),
                        reset = false,
                        more = false,
                        history = "v2:r:1",
                        entries = emptyList<TimelineChange>(),
                    ),
                ),
                cursor = 7,
            )
        val copy = checkNotNull(openingCopy(page))
        assertEquals(7L, copy.cursor)
        assertEquals("v2:r:1", copy.history)
        assertEquals(listOf(1L, 4L, 5L), copy.events.map { it.id })
        assertEquals("c", copy.state.chat?.id)
        assertEquals(1L, copy.oldest)
        assertTrue(copy.hasOlder)

        // A window without a history or state is not a copy to open on.
        assertNull(openingCopy(OpeningPage(emptyList(), 0)))
        // Nor one cut short of its last batch: it would resume after cards it never received.
        assertNull(openingCopy(page.copy(batches = page.batches.take(1))))
    }
}
