package build.cairn.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RowArrivalsTest {
    private val opened = 1_000L
    private val open = opened + OPENING_GRACE_MS
    private val duration = ARRIVAL_MS.toLong()

    @Test
    fun rowsThatJoinWhileTheConversationOpensStayStill() {
        val arrivals = RowArrivals(opened)
        arrivals.update(listOf("message:a"), opened, still = false)
        // The stream's first snapshot completes a restored copy.
        arrivals.update(listOf("message:a", "event:1"), opened + 300, still = false)

        assertNull(arrivals.startedAt("event:1", opened + 300, duration))
        arrivals.update(listOf("message:a", "event:1"), open, still = false)
        assertNull(arrivals.startedAt("event:1", open, duration))
    }

    @Test
    fun onlyTheRowJoiningTheEndArrives() {
        val arrivals = RowArrivals(opened)
        arrivals.update(listOf("message:b"), opened, still = false)
        // An older page joins the start while two rows join the end at once.
        arrivals.update(listOf("message:a", "message:b", "event:1", "event:2"), open, still = false)

        assertNull(arrivals.startedAt("message:a", open, duration))
        assertNull(arrivals.startedAt("event:1", open, duration))
        assertEquals(open, arrivals.startedAt("event:2", open, duration))
    }

    @Test
    fun aRowAheadOfAPendingMessageStaysStill() {
        val arrivals = RowArrivals(opened)
        arrivals.update(listOf("message:a", "message:sent"), opened, still = false)
        arrivals.update(listOf("message:a", "event:1", "message:sent"), open, still = false)

        assertNull(arrivals.startedAt("event:1", open, duration))
    }

    @Test
    fun anArrivalContinuesUnderTheSameKeyAndEndsWithItsDuration() {
        val arrivals = RowArrivals(opened)
        arrivals.update(listOf("message:a"), opened, still = false)
        arrivals.update(listOf("message:a", "message:sent"), open, still = false)
        // Delivered: the sending row becomes a history row with the same key.
        arrivals.update(listOf("message:a", "message:sent"), open + 100, still = false)

        assertEquals(open, arrivals.startedAt("message:sent", open + 100, duration))
        // Reached by scrolling after its arrival ended, the row stays still.
        assertNull(arrivals.startedAt("message:sent", open + duration, duration))
    }

    @Test
    fun noRowArrivesWhileAFirstMessageRisesOrWithAnimationsOff() {
        val arrivals = RowArrivals(opened)
        arrivals.update(listOf("message:first"), open, still = true)
        assertNull(arrivals.startedAt("message:first", open, duration))

        arrivals.update(listOf("message:first", "event:1"), open, still = false)
        assertNull(arrivals.startedAt("event:1", open, 0))
    }
}
