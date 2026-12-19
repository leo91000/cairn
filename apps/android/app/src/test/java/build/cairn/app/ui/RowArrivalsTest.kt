package build.cairn.app.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RowArrivalsTest {
    @Test
    fun rowsShownAtOpeningNeverArrive() {
        val arrivals = RowArrivals(listOf("message:a", "event:1"))

        assertFalse(arrivals.arrives("message:a"))
        assertFalse(arrivals.arrives("event:1"))
    }

    @Test
    fun aNewRowArrivesOnlyOnce() {
        val arrivals = RowArrivals(listOf("message:a"))

        assertTrue(arrivals.arrives("message:b"))
        // Scrolled out of view and composed again, or moved from sending to the history.
        assertFalse(arrivals.arrives("message:b"))
    }
}
