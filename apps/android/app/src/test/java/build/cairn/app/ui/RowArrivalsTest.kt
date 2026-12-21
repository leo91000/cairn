package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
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
class RowArrivalsTest {
    @get:Rule val compose = createComposeRule()

    private var now = 0L
    private val duration = ARRIVAL_MS.toLong()

    private fun opened(): RowArrivals {
        val arrivals = RowArrivals(clock = { now })
        arrivals.update(listOf("message:a"), still = false)
        now += OPENING_GRACE_MS
        return arrivals
    }

    @Test
    fun rowsThatJoinWhileTheConversationOpensStayStill() {
        val arrivals = RowArrivals(clock = { now })
        arrivals.update(listOf("message:a"), still = false)
        // The stream's first snapshot completes a restored copy.
        now = 300
        arrivals.update(listOf("message:a", "event:1"), still = false)

        assertNull(arrivals.startedAt("event:1", duration))
        now = OPENING_GRACE_MS
        arrivals.update(listOf("message:a", "event:1"), still = false)
        assertNull(arrivals.startedAt("event:1", duration))
    }

    @Test
    fun onlyAVisibleHandoffToHistoryStartsTheDeliveryFade() {
        val arrivals = opened()
        arrivals.confirm(true, emptySequence())
        val sending = listOf("message:b", "message:c", "message:d")
        arrivals.update(listOf("message:a") + sending, still = false, sending = sending)
        assertTrue(!arrivals.justDelivered("message:b"))

        arrivals.recordSendingHeight("message:b", 112.dp)

        // b was acknowledged, c was withdrawn and d is still waiting.
        arrivals.update(
            listOf("message:a", "message:b", "message:d"),
            still = false,
            sending = listOf("message:d"),
        )
        assertTrue(!arrivals.justDelivered("message:a"))
        assertTrue(arrivals.justDelivered("message:b"))
        assertEquals(112.dp, arrivals.deliveryHeight("message:b"))
        assertTrue(!arrivals.justDelivered("message:c"))
        assertTrue(!arrivals.justDelivered("message:d"))
        now += DELIVERY_MS
        assertNull(arrivals.deliveryHeight("message:b"))
        assertTrue(!arrivals.justDelivered("message:b"))
    }

    @Test fun deliveryDuringOpeningFades() = firstDelivery(1f)

    @Test fun deliveryWithoutMotionIsImmediate() = firstDelivery(0f)

    private fun firstDelivery(scale: Float) {
        val resolver =
            ApplicationProvider.getApplicationContext<android.content.Context>().contentResolver
        val setting = Settings.Global.ANIMATOR_DURATION_SCALE
        val previous = Settings.Global.getFloat(resolver, setting, 1f)
        Settings.Global.putFloat(resolver, setting, scale)
        try {
            compose.mainClock.autoAdvance = false
            val arrivals = RowArrivals(clock = { now })
            arrivals.update(listOf("message:a"), still = false, sending = listOf("message:a"))
            now = 100
            arrivals.update(listOf("message:a"), still = false)
            var progress = -1f
            compose.setContent {
                CompositionLocalProvider(LocalLiveMoments provides { false }) {
                    progress = deliveryProgress(arrivals.justDelivered("message:a"))
                }
            }
            compose.mainClock.advanceTimeBy(100)
            compose.waitForIdle()
            if (scale == 0f) assertEquals(1f, progress)
            else assertTrue(progress > 0f && progress < 1f)
            compose.mainClock.advanceTimeBy(DELIVERY_MS.toLong())
            compose.waitForIdle()
            assertEquals(1f, progress)
        } finally {
            Settings.Global.putFloat(resolver, setting, previous)
        }
    }

    @Test
    fun confirmationRevealsOnlyMessagesAfterThePreviewAndCapsTheWait() {
        val arrivals = opened()
        arrivals.confirm(true, sequenceOf("f", "e", "d", "c", "b", "message:a", "older"))
        assertEquals(now, arrivals.resumeStart("f", 1f))
        assertEquals(now + 30, arrivals.resumeStart("e", 1f))
        assertEquals(now + 90, arrivals.resumeStart("b", 1f))
        assertNull(arrivals.resumeStart("message:a", 1f))
        assertNull(arrivals.resumeStart("older", 1f))
        assertNull(arrivals.resumeStart("f", 0f))
        now += 290
        assertNull(arrivals.resumeStart("b", 1f))
    }

    @Test
    fun deliveringAPendingSteerDoesNotHideTheResumedReplyBeforeIt() {
        val arrivals = RowArrivals(clock = { now })
        arrivals.update(listOf("a", "steer"), still = true, sending = listOf("steer"))
        arrivals.confirm(true, sequenceOf("steer", "reply", "a"))
        assertNull(arrivals.resumeStart("steer", 1f))
        assertEquals(now, arrivals.resumeStart("reply", 1f))
        assertNull(arrivals.resumeStart("a", 1f))
    }

    @Test
    fun pausedReaderAndFirstSnapshotWithoutPreviewStayStill() {
        val reader = opened()
        reader.confirm(false, sequenceOf("b"))
        reader.confirm(true, sequenceOf("b"))
        assertNull(reader.resumeStart("b", 1f))
        val fresh = RowArrivals(clock = { now })
        fresh.confirm(true, sequenceOf("a"))
        assertNull(fresh.resumeStart("a", 1f))
    }

    @Test
    fun onlyTheRowJoiningTheEndArrives() {
        val arrivals = opened()
        // An older page joins the start while two rows join the end at once.
        arrivals.update(listOf("message:0", "message:a", "event:1", "event:2"), still = false)

        assertNull(arrivals.startedAt("message:0", duration))
        assertNull(arrivals.startedAt("event:1", duration))
        assertEquals(now, arrivals.startedAt("event:2", duration))
    }

    @Test
    fun aFileMovingFromAToolToItsReplyDoesNotArriveTwice() {
        val arrivals = opened()
        fun show(anchor: String) {
            val key = "files:$anchor"
            arrivals.update(
                listOf(anchor, key),
                still = false,
                rails = mapOf(key to listOf("report")),
            )
        }
        show("tool")
        assertEquals(now, arrivals.startedAt("files:tool", duration))
        now += duration
        show("answer")
        assertNull(arrivals.startedAt("files:answer", duration))
    }

    @Test
    fun aRowAheadOfAnotherStaysStill() {
        val arrivals = opened()
        arrivals.update(listOf("message:a", "outcome:a:1"), still = false)
        now += duration
        // A history row joins ahead of the outcome, or of a pending message.
        arrivals.update(listOf("message:a", "event:1", "outcome:a:1"), still = false)

        assertNull(arrivals.startedAt("event:1", duration))
    }

    @Test
    fun aNoticeArrivesAndTheRowJoiningAheadOfItStillArrives() {
        val arrivals = opened()
        now += duration
        arrivals.update(listOf("message:a", "notice"), still = false, notice = "notice")
        assertEquals(now, arrivals.startedAt("notice", duration))

        now += duration
        // A message sent while the conversation is suspended joins ahead of the notice.
        arrivals.update(
            listOf("message:a", "message:sent", "notice"),
            still = false,
            notice = "notice",
        )
        assertEquals(now, arrivals.startedAt("message:sent", duration))
        assertNull(arrivals.startedAt("notice", duration))
    }

    @Test
    fun aNoticeThatReturnsArrivesAgain() {
        val arrivals = RowArrivals(clock = { now }, comesBack = { it == "notice" })
        arrivals.update(listOf("message:a"), still = false)
        now += OPENING_GRACE_MS
        arrivals.update(listOf("message:a", "notice"), still = false, notice = "notice")
        now += duration
        arrivals.update(listOf("message:a"), still = false, notice = "notice")
        now += duration
        arrivals.update(listOf("message:a", "notice"), still = false, notice = "notice")

        assertEquals(now, arrivals.startedAt("notice", duration))
    }

    @Test
    fun anArrivalContinuesUnderTheSameKeyAndEndsWithItsDuration() {
        val arrivals = opened()
        val started = now
        arrivals.update(listOf("message:a", "message:sent"), still = false)
        // Delivered: the sending row becomes a history row with the same key.
        now += 100
        arrivals.update(listOf("message:a", "message:sent"), still = false)

        assertEquals(started, arrivals.startedAt("message:sent", duration))
        // Reached by scrolling after its arrival ended, the row stays still.
        now = started + duration
        assertNull(arrivals.startedAt("message:sent", duration))
    }

    @Test
    fun noRowArrivesWhileAFirstMessageRises() {
        val arrivals = opened()
        arrivals.update(listOf("message:a", "message:first"), still = true)

        assertNull(arrivals.startedAt("message:first", duration))
    }

    @Test
    fun anArrivingRowRisesIntoPlaceAndComesToRest() {
        compose.mainClock.autoAdvance = false
        val arrivals = RowArrivals(clock = { compose.mainClock.currentTime })
        arrivals.update(listOf("message:a"), still = false)
        compose.mainClock.advanceTimeBy(OPENING_GRACE_MS)
        arrivals.update(listOf("message:a", "message:b"), still = false)

        compose.setContent {
            Box(Modifier.arrival("message:b", arrivals).size(40.dp).testTag("row"))
        }
        compose.mainClock.advanceTimeByFrame()
        val rising = top()
        assertTrue("an arriving row starts below its place: $rising", rising > 5.dp)

        compose.mainClock.advanceTimeBy(duration)
        compose.waitForIdle()
        assertEquals(0.dp, top())
    }

    @Test
    fun animationsOffLeaveAnArrivingRowInPlace() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        Settings.Global.putFloat(
            context.contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE,
            0f,
        )
        try {
            compose.mainClock.autoAdvance = false
            val arrivals = RowArrivals(clock = { compose.mainClock.currentTime })
            arrivals.update(listOf("message:a"), still = false)
            compose.mainClock.advanceTimeBy(OPENING_GRACE_MS)
            arrivals.update(listOf("message:a", "message:b"), still = false)

            compose.setContent {
                Box(Modifier.arrival("message:b", arrivals).size(40.dp).testTag("row"))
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
