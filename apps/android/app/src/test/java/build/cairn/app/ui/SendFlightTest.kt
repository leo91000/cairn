package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class SendFlightTest {
    @get:Rule val compose = createComposeRule()

    private val duration = ARRIVAL_MS.toLong()

    private fun clock() = compose.mainClock.currentTime

    /** An open conversation in which the sent row is the one joining its end. */
    private fun arriving(): RowArrivals {
        val arrivals = RowArrivals(clock = ::clock)
        arrivals.update(listOf("message:a"), still = false)
        compose.mainClock.advanceTimeBy(OPENING_GRACE_MS)
        arrivals.update(listOf("message:a", "message:sent"), still = false)
        return arrivals
    }

    @Test
    fun aLaunchBelongsToItsMessageAndEndsWithItsDuration() {
        var now = 0L
        val flights = SendFlights { now }
        flights.launch("unplaced")
        assertNull(
            "no flight without a composer to leave from",
            flights.launchOf("message:unplaced", duration),
        )

        flights.composerTop = 600f
        flights.launch("sent")
        assertEquals(600f, flights.launchOf("message:sent", duration)?.composerTop)
        assertNull(flights.launchOf("message:other", duration))
        now = duration
        assertNull(flights.launchOf("message:sent", duration))
    }

    @Test
    fun aSentRowFliesFromTheComposerInsteadOfArriving() {
        compose.mainClock.autoAdvance = false
        val arrivals = arriving()
        val flights = SendFlights(::clock).apply { composerTop = 600f }
        flights.launch("sent")

        compose.setContent {
            Box(
                Modifier.arrivalOrFlight("message:sent", arrivals, flights)
                    .size(40.dp)
                    .testTag("row")
            )
        }
        compose.mainClock.advanceTimeByFrame()
        val flying = top()
        // An arrival would only rise 10 dp: the row leaves from the composer, far below.
        assertTrue("a sent row starts near the composer: $flying", flying > 300.dp)

        compose.mainClock.advanceTimeBy(duration / 2)
        val landing = top()
        assertTrue("it travels towards its place: $landing", landing in 0.dp..<flying)

        compose.mainClock.advanceTimeBy(duration)
        compose.waitForIdle()
        assertEquals(0.dp, top())
    }

    @Test
    fun aRowShownAfterItsFlightStaysInPlace() {
        compose.mainClock.autoAdvance = false
        val flights = SendFlights(::clock).apply { composerTop = 600f }
        flights.launch("sent")
        compose.mainClock.advanceTimeBy(duration)
        val arrivals = RowArrivals(clock = ::clock)
        arrivals.update(listOf("message:sent"), still = false)

        compose.setContent {
            Box(
                Modifier.arrivalOrFlight("message:sent", arrivals, flights)
                    .size(40.dp)
                    .testTag("row")
            )
        }
        compose.mainClock.advanceTimeByFrame()
        assertEquals(0.dp, top())
    }

    @Test
    fun animationsOffLeaveASentRowInPlace() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        Settings.Global.putFloat(
            context.contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE,
            0f,
        )
        try {
            compose.mainClock.autoAdvance = false
            val arrivals = arriving()
            val flights = SendFlights(::clock).apply { composerTop = 600f }
            flights.launch("sent")

            compose.setContent {
                Box(
                    Modifier.arrivalOrFlight("message:sent", arrivals, flights)
                        .size(40.dp)
                        .testTag("row")
                )
            }
            compose.mainClock.advanceTimeByFrame()
            assertEquals(0.dp, top())
        } finally {
            Settings.Global.putFloat(
                context.contentResolver,
                Settings.Global.ANIMATOR_DURATION_SCALE,
                1f,
            )
        }
    }

    private fun top(): Dp = compose.onNodeWithTag("row").getBoundsInRoot().top
}
