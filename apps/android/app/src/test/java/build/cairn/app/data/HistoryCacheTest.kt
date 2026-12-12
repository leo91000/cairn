package build.cairn.app.data

import java.io.File
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class HistoryCacheTest {
    @get:Rule val directory = TemporaryFolder()

    private fun cache(root: File = directory.root) =
        HistoryCache(root, { _, bytes -> bytes }, { _, bytes -> bytes })

    private fun record() =
        CachedHistory(
            2,
            "v2:r:1",
            LiveState(),
            listOf(
                RunEvent(
                    id = 2,
                    createdAt = 1,
                    type = "item.completed",
                    text = "saved",
                )
            ),
        )

    @Test
    fun `run logs of the session go while conversations, the list and other sessions stay`() =
        runBlocking {
            val run = Run(id = "r", status = "succeeded", taskId = "")
            val cache = cache()
            val conversation = cache.key("origin", "session", "/chats/c/stream")
            val list = cache.key("origin", "session", "/chats/stream")
            val log = cache.key("origin", "session", "/runs/r/stream")
            val retained = cache.key("origin", "session", "/runs/s/stream")
            val other = cache.key("origin", "other", "/runs/r/stream")
            cache.save(
                conversation,
                record().copy(state = LiveState(run = run, chat = Chat(id = "c"))),
                true,
            )
            cache.save(list, record().copy(state = LiveState(chats = listOf(Chat(id = "c")))), true)
            cache.save(log, record().copy(state = LiveState(run = run)), true)
            cache.save(other, record().copy(state = LiveState(run = run)), true)
            cache.save(retained, record().copy(state = LiveState(run = run)), false)
            cache.removeRunLogs("origin", "session")
            assertNull(cache.read(retained))
            val reopened = cache()
            assertNull(reopened.read(log))
            assertNotNull(reopened.read(conversation))
            assertNotNull(reopened.read(list))
            assertNotNull(reopened.read(other))
        }

    @Test
    fun `previous cached shapes are discarded for conversation details lists and run logs`() =
        runBlocking {
            val cache = cache()
            val expiredChat = Chat(id = "c")
            val run = Run(id = "r", status = "succeeded", taskId = "c")
            val states =
                mapOf(
                    "/chats/c/stream" to LiveState(chat = expiredChat, run = run),
                    "/chats/stream" to LiveState(chats = listOf(expiredChat)),
                    "/runs/r/stream" to LiveState(run = run),
                )
            for ((path, state) in states) {
                val oldShape =
                    wireJson
                        .encodeToString(record().copy(version = 2, state = state))
                        .replace("\"environmentExpired\":false", "\"environmentState\":\"expired\"")
                val key = cache.key("origin", "session", path)
                val file = File(directory.root, key)
                file.writeText(oldShape)
                assertNull(cache.read(key))
                assertFalse(file.exists())
            }
        }

    @Test
    fun `copies saved with whole events before summarized activity are rejected`() = runBlocking {
        assertEquals(4, SAVED_HISTORY_SHAPE)
        val previous = record().copy(version = SAVED_HISTORY_SHAPE - 1)
        val key = cache().key("origin", "session", "/chats/c/stream")
        val file = File(directory.root, key)
        file.writeText(wireJson.encodeToString(previous))
        assertNull(cache().read(key))
        assertFalse(file.exists())

        // The current format reads back.
        cache().save(key, record(), true)
        assertEquals(SAVED_HISTORY_SHAPE, cache().read(key)?.version)
    }

    @Test
    fun `a forgotten conversation is never saved again until the cache is cleared`() = runBlocking {
        val cache = cache()
        cache.save("gone", record(), true)
        cache.forget("gone")
        cache.save("gone", record(), true)
        assertNull(cache.read("gone"))
        assertNull(cache().read("gone"))
        cache.clear()
        cache.save("gone", record(), true)
        assertNotNull(cache.read("gone"))
    }

    @Test
    fun `a saved conversation stores its chat run once and reads it back`() = runBlocking {
        val run = Run(id = "r", status = "succeeded", taskId = "")
        val saved = record().copy(state = LiveState(run = run, chat = Chat(id = "c", run = run)))
        cache().save("run", saved, true)
        val file = directory.root.listFiles()!!.single { it.name == "run" }
        assertEquals(1, Regex("\"id\":\"r\"").findAll(file.readText()).count())
        assertEquals(run, cache().read("run")!!.state.chat?.run)
    }

    @Test
    fun `warm reads and neighboring saves reuse retained payload sizes`() = runBlocking {
        val traversals = AtomicInteger()
        val contents = mapOf<String, JsonElement>("output" to JsonPrimitive("retained output"))
        val payload =
            object : Map<String, JsonElement> by contents {
                override val entries: Set<Map.Entry<String, JsonElement>>
                    get() {
                        traversals.incrementAndGet()
                        return contents.entries
                    }
            }
        val cache = cache()
        cache.save(
            "retained",
            record()
                .copy(
                    events =
                        listOf(
                            RunEvent(
                                id = 2,
                                createdAt = 1,
                                type = "output",
                                text = "",
                                payload =
                                    (payload)?.let { kotlinx.serialization.json.JsonObject(it) },
                            )
                        )
                ),
            true,
        )
        val initial = traversals.get()
        assertTrue(initial > 0)
        repeat(10) {
            assertNotNull(cache.read("retained"))
            cache.save("neighbor", record())
        }
        assertEquals(
            "Unchanged payloads must not be traversed for each cache access",
            initial,
            traversals.get(),
        )
    }

    @Test
    fun `previously loaded pages and reading position survive on disk beyond the initial window`() =
        runBlocking {
            val events =
                (1L..1250L).map {
                    RunEvent(
                        id = it,
                        createdAt = it,
                        type = "chat.user",
                        text = "Message $it",
                    )
                }
            val original =
                CachedHistory(
                    1250,
                    "v2:r:1",
                    LiveState(),
                    events,
                    position = ReadingPosition(5, 10, false),
                )
            val first = cache()
            first.save("window", original, true)
            val restored = cache().read("window")!!
            assertEquals(events.map { it.id }, restored.events.map { it.id })
            assertEquals(0L, restored.oldest)
            assertFalse(restored.hasOlder)
            assertEquals(ReadingPosition(5, 10, false), restored.position)
            assertEquals(1250L, restored.cursor)
        }

    @Test
    fun `the byte budget evicts only the oldest prefix and clears its reading position`() =
        runBlocking {
            val events =
                (1L..4L).map {
                    RunEvent(
                        id = it,
                        createdAt = it,
                        type = "output",
                        text = "x".repeat(1200 * 1024),
                    )
                }
            val first = cache()
            first.save(
                "bytes",
                CachedHistory(
                    4,
                    "v2:r:1",
                    LiveState(),
                    events,
                    position = ReadingPosition(5, 10, false),
                ),
                true,
            )
            val restored = cache().read("bytes")!!
            assertEquals(listOf(3L, 4L), restored.events.map { it.id })
            assertEquals(3L, restored.oldest)
            assertTrue(restored.hasOlder)
            assertNull(restored.position)
        }

    @Test
    fun `timeline cards and source events are trimmed together to a bounded suffix`() =
        runBlocking {
            val events =
                (1L..4L).map { RunEvent(id = it, createdAt = it, type = "output", text = "") }
            val cards =
                (1L..4L).map {
                    TimelineCard(
                        id = "reply:$it",
                        runId = "r",
                        position = if (it == 4L) 1 else it,
                        source = it,
                        revision = it,
                        turn = 1,
                        attempt = 1,
                        createdAt = it,
                        updatedAt = it,
                        content =
                            build.cairn.contracts.TimelineContent.B(
                                itemId = "reply:$it",
                                state = "done",
                                text = "x".repeat(1200 * 1024),
                            ),
                    )
                }
            cache()
                .save(
                    "cards",
                    CachedHistory(
                        4,
                        "v2:r:1",
                        LiveState(),
                        events,
                        entries = cards,
                        position = ReadingPosition(5, 10, false),
                    ),
                    true,
                )
            val restored = cache().read("cards")!!
            assertEquals(listOf(3L, 4L), restored.events.map { it.id })
            assertEquals(listOf(3L, 4L), restored.entries.map { it.source })
            assertEquals(3L, restored.oldest)
            assertTrue(restored.hasOlder)
            assertNull(restored.position)
        }

    @Test
    fun `an older active background wait survives suffix trimming`() = runBlocking {
        val events =
            (1L..4L).map {
                RunEvent(id = it, createdAt = it, type = "output", text = "x".repeat(1200 * 1024))
            }
        val wait =
            TimelineCard(
                id = "wait:1",
                runId = "r",
                position = 1,
                source = 1,
                revision = 1,
                turn = 1,
                attempt = 1,
                createdAt = 1,
                updatedAt = 1,
                content =
                    build.cairn.contracts.TimelineContent.C(
                        build.cairn.contracts.TimelineNotice(
                            code = "backgroundTasks",
                            state = "info",
                            prominent = false,
                            tasks = listOf("Build"),
                            taskIds = listOf("one"),
                            waitingSince = 1,
                        )
                    ),
            )
        cache()
            .save(
                "wait",
                CachedHistory(4, "v2:r:1", LiveState(), events, entries = listOf(wait)),
                true,
            )
        val restored = cache().read("wait")!!
        assertEquals(listOf(3L, 4L), restored.events.map { it.id })
        assertEquals(listOf(wait), restored.entries)
        assertEquals(3L, restored.oldest)
        assertTrue(restored.hasOlder)
    }

    @Test
    fun `disk restores complete snapshots and position across instances and isolates sessions`() =
        runBlocking {
            val first = cache()
            val key = first.key("https://cairn.example", "session", "/chats/a/stream")
            first.save(key, record())
            first.position(key, ReadingPosition(12, 30, false))
            first.flush(key)
            val second = cache()
            assertEquals(record().events, second.read(key)?.events)
            assertEquals(ReadingPosition(12, 30, false), second.read(key)?.position)
            assertNull(second.read(second.key("https://cairn.example", "other", "/chats/a/stream")))
            second.save(key, record().copy(history = "v2:r:2"), true)
            assertNull(second.read(key)?.position)
            val previousGeneration = second.generation
            second.clear()
            second.save(key, record(), true, previousGeneration)
            assertNull(cache().read(key))
        }

    @Test
    fun `corruption expiry and oversized records fall back to an empty cache`() = runBlocking {
        val cache = cache()
        File(directory.root, "corrupt").writeText("broken")
        assertNull(cache.read("corrupt"))
        cache.save("expired", record().copy(savedAt = 1), true)
        assertNull(cache.read("expired"))
        cache.save("bad", record().copy(cursor = 1), true)
        assertNull(cache.read("bad"))
        cache.save(
            "huge",
            record()
                .copy(
                    events =
                        listOf(
                            RunEvent(
                                id = 2,
                                createdAt = 1,
                                type = "item.completed",
                                text = "x".repeat(4 * 1024 * 1024),
                            )
                        )
                ),
            true,
        )
        assertNotNull(cache.read("huge"))
        assertTrue(cache.read("huge")!!.hasOlder)
        assertEquals(3L, cache.read("huge")!!.oldest)
        for (i in 0..61) cache.save("key$i", record(), true)
        assertTrue(directory.root.listFiles()!!.size <= 60)
        assertNull(cache.read("key0"))
        assertNotNull(cache.read("key61"))
    }

    @Test
    fun `disk eviction breaks timestamp ties by successful write order`() = runBlocking {
        val sameTime = System.currentTimeMillis() / 1000 * 1000
        val root =
            object : File(directory.root.path) {
                override fun listFiles(): Array<File> {
                    val files = super.listFiles()!!
                    files.forEach { assertTrue(it.setLastModified(sameTime)) }
                    assertEquals(1, files.map { it.lastModified() }.distinct().size)
                    return files.sortedBy { it.name }.toTypedArray()
                }
            }
        val cache = cache(root)

        val keys = (0..60).map { "key-${it.toString().padStart(2, '0')}" }
        for (key in keys.take(60)) cache.save(key, record(), force = true)
        cache.save(keys[0], record(), force = true)
        assertNotNull(cache.read(keys[1]))
        cache.save(keys[60], record(), force = true)

        val reopened = cache()
        assertNull(reopened.read(keys[1]))
        assertNotNull(reopened.read(keys[0]))
        assertNotNull(reopened.read(keys[60]))
        assertEquals(60, directory.root.listFiles()!!.size)
    }

    @Test
    fun `disk eviction preserves timestamp priority across cache instances`() = runBlocking {
        val previous = cache()
        val time = System.currentTimeMillis() / 1000 * 1000 - 10_000
        repeat(59) {
            val key = "previous-$it"
            previous.save(key, record(), force = true)
            assertTrue(directory.root.resolve(key).setLastModified(time))
        }

        val cache = cache()
        cache.save("older", record(), force = true)
        assertTrue(directory.root.resolve("older").setLastModified(time - 10_000))
        cache.save("newest", record(), force = true)

        val reopened = cache()
        assertNull(reopened.read("older"))
        assertNotNull(reopened.read("newest"))
        repeat(59) { assertNotNull(reopened.read("previous-$it")) }
    }
}
