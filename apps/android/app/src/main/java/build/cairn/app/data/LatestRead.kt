package build.cairn.app.data

import java.util.concurrent.atomic.AtomicLong

/**
 * Orders the overlapping reads of one list: a slow answer never replaces what a later read, such as
 * the one after an edit or a deletion, already showed.
 */
internal class LatestRead {
    private val started = AtomicLong()
    private var shown = 0L

    /** Call before sending the request. */
    fun start(): Long = started.incrementAndGet()

    /** Runs [apply] unless a later read was shown or [current] refuses, which leaves the order. */
    @Synchronized
    fun show(request: Long, current: () -> Boolean, apply: () -> Unit) {
        if (request <= shown || !current()) return
        shown = request
        apply()
    }
}
