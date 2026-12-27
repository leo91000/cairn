package build.cairn.app.data

import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Conversations read ahead of opening them, on press-down and for the pager's neighbours. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ReadAheadTest {
    @get:Rule val directory = TemporaryFolder()

    private fun withReadAhead(test: suspend (HistoryCache, ReadAhead) -> Unit) = runBlocking {
        val cache = HistoryCache(directory.root, { _, bytes -> bytes }, { _, bytes -> bytes })
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        try {
            test(cache, ReadAhead(cache, scope))
        } finally {
            scope.cancel()
        }
    }

    private fun copy(cursor: Long) =
        CachedHistory(
            cursor,
            "v2:r:1",
            LiveState(chat = Chat(id = "c")),
            listOf(ChatEvent(id = cursor, createdAt = 1, type = "chat.user", text = "Go")),
        )

    @Test
    fun `a conversation never saved is read once and saved with its cursor`() =
        withReadAhead { cache, ahead ->
            val reads = AtomicInteger()
            val gate = CompletableDeferred<Unit>()
            val begun = CompletableDeferred<Unit>()
            val first =
                ahead.start("c") {
                    reads.incrementAndGet()
                    begun.complete(Unit)
                    gate.await()
                    copy(7)
                }
            // Pressing again while it reads joins the same read.
            assertSame(first, ahead.start("c") { error("read twice") })
            begun.await()
            assertSame(first, ahead.pending("c"))
            // A read queued behind it is not worth waiting for.
            val queued = ahead.start("q") { copy(8) }
            assertNull(ahead.pending("q"))
            gate.complete(Unit)
            assertEquals(7L, first.copyOrNull()?.cursor)
            assertEquals(1, reads.get())
            assertEquals(7L, cache.read("c")?.cursor)
            assertNull(ahead.pending("c"))
            assertEquals(8L, queued.copyOrNull()?.cursor)

            // A saved copy, even an outdated one, resumes from its own cursor instead.
            val saved =
                ahead.start("c") {
                    reads.incrementAndGet()
                    null
                }
            assertNull(saved.copyOrNull())
            assertEquals(1, reads.get())
            assertEquals(7L, cache.read("c")?.cursor)
        }

    @Test
    fun `a copy the reader saved meanwhile is kept`() = withReadAhead { cache, ahead ->
        val read =
            ahead.start("c") {
                // The reader opens the conversation and saves its own copy first.
                cache.save("c", copy(5))
                copy(5).copy(events = emptyList())
            }
        assertNull(read.copyOrNull())
        assertEquals(1, cache.read("c")?.events?.size)
    }

    @Test
    fun `a later press abandons the previous one and failures leave no copy`() =
        withReadAhead { cache, ahead ->
            val never = CompletableDeferred<CachedHistory?>()
            val abandoned = ahead.start("a", press = true) { never.await() }
            val next = ahead.start("b", press = true) { copy(3) }
            // The waiting reader is not cancelled with the read it waited for.
            assertNull(abandoned.copyOrNull())
            assertTrue(abandoned.isCancelled)
            assertEquals(3L, next.copyOrNull()?.cursor)
            assertNull(cache.read("a"))

            assertNull(ahead.start("d") { error("offline") }.copyOrNull())
            assertNull(cache.read("d"))
        }
}
