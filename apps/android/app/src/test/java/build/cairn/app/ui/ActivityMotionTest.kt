package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.ChatEvent
import build.cairn.app.data.wireJson
import kotlinx.serialization.json.JsonObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ActivityMotionTest {
    @get:Rule val compose = createComposeRule()

    private fun command(id: Long, state: String = "Terminé", failed: Boolean = false) =
        ActivityPresentation(
            ActivityKind.COMMAND,
            "Run $id",
            state = state,
            failed = failed,
            command = "pnpm $id",
            callId = id,
            eventId = id,
        )

    private fun step(id: Long, phase: StepPhase) = StepSnapshot("call:$id", phase)

    private var steps by mutableStateOf(listOf<ActivityPresentation>())

    private fun showSteps(vararg items: ActivityPresentation) {
        steps = items.toList()
        compose.setContent { Fixture { AgentActions("group", steps, hideRunning = false) } }
    }

    /** Changes what is shown, as the stream would, without waiting for the next frame. */
    private fun change(update: () -> Unit) {
        update()
        Snapshot.sendApplyNotifications()
    }

    private fun open() {
        compose.onNodeWithTag("agent-actions").performClick()
        compose.waitForIdle()
    }

    private fun setAnimatorScale(scale: Float) {
        Settings.Global.putFloat(
            ApplicationProvider.getApplicationContext<android.content.Context>().contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE,
            scale,
        )
    }

    @After fun restoreAnimatorScale() = setAnimatorScale(1f)

    private fun node(tag: String, index: Int) =
        compose.onAllNodesWithTag(tag, useUnmergedTree = true)[index]

    private fun SemanticsNodeInteraction.top(): Dp = getBoundsInRoot().top

    /** The right edge: the step's own row clips a mark moving left of it. */
    private fun SemanticsNodeInteraction.right(): Dp = getBoundsInRoot().right

    private fun SemanticsNodeInteraction.height(): Dp = getBoundsInRoot().let { it.bottom - it.top }

    private fun SemanticsNodeInteraction.width(): Dp = getBoundsInRoot().let { it.right - it.left }

    @Test
    fun onlyTheCompletedCallExposesItsSummary() {
        fun group(started: Boolean) =
            TimelineEntry(
                "tool",
                listOf(
                    ChatEvent(
                        id = 1,
                        createdAt = 1,
                        type = if (started) "item.started" else "item.completed",
                        chatId = "test",
                        text = "",
                        payload =
                            wireJson.parseToJsonElement(
                                """{"item":{"id":"a","type":"command_execution","command":"pwd"}}"""
                            ) as JsonObject,
                    )
                ),
                false,
            )
        val pending = group(true)
        val completed = group(false)
        assertTrue(pending.hiddenByWorkingIndicator())
        assertTrue(!completed.hiddenByWorkingIndicator())
        var now = 0L
        val arrivals = RowArrivals(clock = { now })
        fun keys(entry: TimelineEntry) =
            listOf("message") +
                listOf(entry).filterNot { it.hiddenByWorkingIndicator() }.map(::messageKey)
        now += OPENING_GRACE_MS
        arrivals.update(keys(pending), false)
        assertEquals(now, arrivals.startedAt("message", ARRIVAL_MS.toLong()))
        now += ARRIVAL_MS
        arrivals.update(keys(completed), false)
        assertEquals(now, arrivals.startedAt("tool", ARRIVAL_MS.toLong()))
    }

    @Test
    fun onlyStepsJoiningTheEndArriveAndAFirstTimelineStaysAtRest() {
        val before = listOf(step(1, StepPhase.DONE), step(2, StepPhase.DONE))
        assertEquals(
            StepChanges(joined = listOf("call:3")),
            stepChanges(before, before + step(3, StepPhase.RUNNING)),
        )
        assertEquals(StepChanges(), stepChanges(emptyList(), before))
        // The calls of an opened folded run take its place, ahead of the last step.
        assertEquals(
            StepChanges(),
            stepChanges(before, listOf(step(4, StepPhase.DONE), step(2, StepPhase.DONE))),
        )
        // A folded run usually ends its group: its calls take the last place.
        assertEquals(
            StepChanges(),
            stepChanges(
                before,
                listOf(step(1, StepPhase.DONE), step(4, StepPhase.DONE), step(5, StepPhase.DONE)),
            ),
        )
        val running = listOf(step(1, StepPhase.RUNNING), step(2, StepPhase.RUNNING))
        val settled = listOf(step(1, StepPhase.FAILED), step(2, StepPhase.DONE))
        assertEquals(
            StepChanges(failed = listOf("call:1"), finished = listOf("call:2")),
            stepChanges(running, settled),
        )
        assertEquals(StepChanges(), stepChanges(settled, settled))
    }

    @Test
    fun theTimelineOpensItsHeightWhileTheStepsItShowsStayStill() {
        showSteps(command(1), command(2))
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag("agent-actions").performClick()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(48)
        val opening = compose.onNodeWithTag("agent-timeline", useUnmergedTree = true).height()
        val connector = node("agent-step-connector", 0).height()
        val mark = node("agent-step-mark", 1).width()

        compose.mainClock.advanceTimeBy(BASE_MS + 100L)
        val open = compose.onNodeWithTag("agent-timeline", useUnmergedTree = true).height()
        assertTrue("the timeline opens its height: $opening of $open", opening < open - 4.dp)
        assertEquals(connector, node("agent-step-connector", 0).height())
        assertEquals(26.dp, mark)
    }

    @Test
    fun aStepJoiningAnOpenTimelineArrivesAndDrawsItsConnector() {
        var now = 0L
        val opening = MomentsOpening { now }
        steps = listOf(command(1), command(2))
        compose.setContent {
            CompositionLocalProvider(LocalLiveMoments provides opening::live) {
                Fixture { AgentActions("group", steps, hideRunning = false) }
            }
        }
        open()
        val rest = node("agent-step", 1).top()
        val drawn = node("agent-step-connector", 0).height()

        compose.mainClock.autoAdvance = false
        change { steps = steps + command(3) }
        compose.mainClock.advanceTimeBy(300)
        assertEquals(
            2,
            compose
                .onAllNodesWithTag("agent-step", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .size,
        )
        // No intervening render after the opening grace period. The tap is the first live update.
        now = OPENING_GRACE_MS
        compose.onNodeWithText("Suivantes (1)").performClick()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(32)
        assertEquals("the steps already there stay still", rest, node("agent-step", 1).top())
        val arriving = node("agent-step", 2).top()
        val drawing = node("agent-step-connector", 1).height()
        assertEquals(drawn, node("agent-step-connector", 0).height())

        compose.mainClock.advanceTimeBy(ARRIVAL_MS + 100L)
        val arrived = node("agent-step", 2).top()
        assertTrue("an arriving step rises: $arriving to $arrived", arriving > arrived + 1.dp)
        val full = node("agent-step-connector", 1).height()
        assertTrue("its connector draws: $drawing of $full", drawing < full - 4.dp)
    }

    @Test
    fun aFailureShakesItsMarkAndAFinishedStepPopsOnlyLive() {
        showSteps(command(1, "En cours"), command(2, "En cours"))
        open()
        val rest = node("agent-step-mark", 0).right()

        compose.mainClock.autoAdvance = false
        change { steps = listOf(command(1, "Échec", failed = true), command(2)) }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(40)
        val shaken = node("agent-step-mark", 0).right()
        val popping = node("agent-step-mark", 1).width()
        assertTrue("the failed mark shakes: $shaken from $rest", rest - shaken > 1.dp)
        assertTrue("the finished mark pops: $popping", popping < 24.dp)

        compose.mainClock.advanceTimeBy(ARRIVAL_MS + 100L)
        assertEquals(rest, node("agent-step-mark", 0).right())
        assertEquals(26.dp, node("agent-step-mark", 1).width())

        // Folded and opened again, the settled timeline stays at rest.
        compose.mainClock.autoAdvance = true
        open()
        open()
        compose.mainClock.autoAdvance = false
        compose.mainClock.advanceTimeByFrame()
        assertEquals(rest, node("agent-step-mark", 0).right())
        assertEquals(26.dp, node("agent-step-mark", 1).width())
    }

    @Test
    fun aPinnedPageDoesNotReplayHiddenCompletionsWhenRevealed() {
        steps = listOf(command(1), command(2, "En cours"), command(3, "En cours"))
        compose.setContent { Fixture { AgentActions("group", steps, hideRunning = true) } }
        open()
        val rest = node("agent-step-mark", 0).right()
        compose.mainClock.autoAdvance = false
        change { steps = listOf(command(1), command(2, "Échec", failed = true), command(3)) }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(40)
        assertEquals(
            1,
            compose
                .onAllNodesWithTag("agent-step", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .size,
        )
        compose.onNodeWithText("Suivantes (2)").performClick()
        compose.mainClock.advanceTimeBy(48)
        assertEquals(rest, node("agent-step-mark", 1).right())
        assertEquals(26.dp, node("agent-step-mark", 2).width())
        compose.mainClock.advanceTimeBy(ARRIVAL_MS + 100L)
        assertEquals(rest, node("agent-step-mark", 1).right())
        assertEquals(26.dp, node("agent-step-mark", 2).width())
    }

    @Test
    fun theFoldedSummaryCrossfadesInPlace() {
        showSteps(command(1), command(2))
        compose.waitForIdle()
        val header = compose.onNodeWithTag("agent-actions").getBoundsInRoot()

        compose.mainClock.autoAdvance = false
        change { steps = steps + command(3) }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(48)
        assertEquals(
            2,
            compose
                .onAllNodesWithTag("agent-actions-summary", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .size,
        )
        assertEquals(header, compose.onNodeWithTag("agent-actions").getBoundsInRoot())

        compose.mainClock.advanceTimeBy(QUICK_MS + 100L)
        assertEquals(
            1,
            compose
                .onAllNodesWithTag("agent-actions-summary", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .size,
        )
    }

    @Test
    fun animationsOffKeepTheTimelineStill() {
        setAnimatorScale(0f)
        showSteps(command(1), command(2, "En cours"))
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag("agent-actions").performClick()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        val open = compose.onNodeWithTag("agent-timeline", useUnmergedTree = true).height()
        val rest = node("agent-step-mark", 1).right()
        val drawn = node("agent-step-connector", 0).height()

        change { steps = listOf(command(1), command(2, "Échec", failed = true), command(3)) }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(40)
        assertEquals(rest, node("agent-step-mark", 1).right())
        assertEquals(drawn, node("agent-step-connector", 0).height())
        compose.onNodeWithText("Suivantes (1)").performClick()
        compose.mainClock.advanceTimeBy(32)
        assertTrue(node("agent-step-connector", 1).height() > 4.dp)
        assertTrue(compose.onNodeWithTag("agent-timeline", useUnmergedTree = true).height() > open)
        assertEquals(
            1,
            compose
                .onAllNodesWithTag("agent-actions-summary", useUnmergedTree = true)
                .fetchSemanticsNodes()
                .size,
        )
    }

    private var added by mutableStateOf(3)
    private var removed by mutableStateOf(1)

    @Test
    fun theDiffShareShowsAtRestThenMovesWhenItsCountsChange() {
        compose.mainClock.autoAdvance = false
        compose.setContent { Fixture { Row { DiffBar(added, removed) } } }
        compose.mainClock.advanceTimeByFrame()
        assertEquals(32.dp, compose.onNodeWithTag("diff-bar").width())
        assertEquals(24.dp, compose.onNodeWithTag("diff-bar-added").width())

        change { added = 1 }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(48)
        val moving = compose.onNodeWithTag("diff-bar-added").width()
        assertTrue("the share moves: $moving", moving > 16.5.dp && moving < 23.5.dp)

        compose.mainClock.advanceTimeBy(ARRIVAL_MS + 100L)
        assertEquals(16.dp, compose.onNodeWithTag("diff-bar-added").width())
    }

    @Test
    fun aRestoredDiffShareAppearsAtItsConfirmedWidth() {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CompositionLocalProvider(LocalLiveMoments provides { false }) {
                Fixture { Row { DiffBar(added, removed) } }
            }
        }
        compose.mainClock.advanceTimeByFrame()
        change { added = 1 }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        assertEquals(16.dp, compose.onNodeWithTag("diff-bar-added").width())
    }

    @Test
    fun animationsOffSetTheDiffShareAtOnce() {
        setAnimatorScale(0f)
        compose.mainClock.autoAdvance = false
        compose.setContent { Fixture { Row { DiffBar(added, removed) } } }
        compose.mainClock.advanceTimeByFrame()
        change { added = 1 }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        assertEquals(16.dp, compose.onNodeWithTag("diff-bar-added").width())
    }

    @Test
    fun anActivityCardOpensItsDetailsInPlace() {
        val event =
            ChatEvent(
                id = 1,
                createdAt = 1000,
                type = "item.completed",
                text = "",
                payload =
                    JsonObject(
                        mapOf(
                            "item" to
                                wireJson.parseToJsonElement(
                                    """{"type":"command_execution","command":"pnpm test","exit_code":0,"aggregated_output":"ok\nok\nok\nok"}"""
                                )
                        )
                    ),
            )
        compose.setContent { Fixture { ActivityCard(event) } }
        compose.mainClock.autoAdvance = false
        compose.onNodeWithTag("activity-details", useUnmergedTree = true).assertDoesNotExist()
        compose.onNodeWithTag("activity-card-toggle").performClick()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(48)
        val opening =
            compose.onNodeWithTag("activity-details", useUnmergedTree = true).getBoundsInRoot()
        compose.mainClock.advanceTimeBy(BASE_MS + 100L)
        val open =
            compose.onNodeWithTag("activity-details", useUnmergedTree = true).getBoundsInRoot()
        assertTrue(
            "the details open their height: $opening of $open",
            opening.bottom - opening.top < open.bottom - open.top - 4.dp,
        )
    }
}

@Composable
private fun Fixture(content: @Composable () -> Unit) {
    CairnTheme("dark") {
        Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { content() }
    }
}
