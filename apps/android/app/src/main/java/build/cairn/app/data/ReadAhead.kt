package build.cairn.app.data

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * Conversations read ahead of opening them, saved as their copy so they open at once: one read at a
 * time. A press on another conversation abandons the read a previous press started; the pager's
 * neighbours wait their turn.
 */
internal class ReadAhead(private val cache: HistoryCache, private val scope: CoroutineScope) {
    private val turn = Mutex()
    private val reads = mutableMapOf<String, Deferred<CachedHistory?>>()
    /** Reads under way rather than queued behind another one. */
    private val started = mutableSetOf<String>()
    private var pressed: Deferred<CachedHistory?>? = null

    /**
     * The read under way for a saved conversation, which its reader can wait for. A read still
     * queued behind others is not worth waiting for: the reader opens its stream instead.
     */
    fun pending(key: String): Deferred<CachedHistory?>? =
        synchronized(reads) { reads[key]?.takeIf { key in started } }

    /**
     * Reads the conversation saved under [key] when it has no saved copy, and saves what [read]
     * returns. A saved copy, even an outdated one, resumes from its own cursor and keeps its loaded
     * pages and position. Returns the copy, or null when it was not needed or could not be read.
     */
    fun start(
        key: String,
        press: Boolean = false,
        read: suspend () -> CachedHistory?,
    ): Deferred<CachedHistory?> =
        synchronized(reads) {
            reads[key]?.let {
                return@synchronized it
            }
            if (press) pressed?.cancel()
            val generation = cache.generation
            val ahead = scope.async {
                turn.withLock {
                    // One read per conversation at a time: the key names this one.
                    synchronized(reads) { started += key }
                    try {
                        if (cache.read(key) != null) return@withLock null
                        val copy = read() ?: return@withLock null
                        // A reader that saved the conversation meanwhile keeps its own copy.
                        if (cache.read(key) != null) return@withLock null
                        cache.save(key, copy, expectedGeneration = generation)
                        copy
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        // Reading ahead is best effort: the reader still opens on its stream.
                        null
                    }
                }
            }
            reads[key] = ahead
            if (press) pressed = ahead
            ahead.invokeOnCompletion {
                synchronized(reads) {
                    if (reads[key] === ahead) {
                        reads.remove(key)
                        started -= key
                    }
                    if (pressed === ahead) pressed = null
                }
            }
            ahead
        }

    fun cancel() =
        synchronized(reads) {
            reads.values.forEach { it.cancel() }
            reads.clear()
            started.clear()
            pressed = null
        }
}

/** The copy a read ahead produced, or null when it was abandoned, skipped or failed. */
internal suspend fun Deferred<CachedHistory?>.copyOrNull(): CachedHistory? =
    try {
        await()
    } catch (e: CancellationException) {
        // Abandoned by a later press: the caller itself was not cancelled.
        kotlinx.coroutines.currentCoroutineContext().let { context ->
            if (context[kotlinx.coroutines.Job]?.isActive == false) throw e
        }
        null
    }
