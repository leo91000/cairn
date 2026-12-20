package build.cairn.app.ui

import android.app.Application
import android.provider.Settings
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.*
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.width
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import org.junit.After
import org.junit.Assert.*
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Key moments open, leave and arrive only when observed live, as on the web. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w1200dp-h915dp-mdpi")
class MomentsTest {
    @get:Rule val compose = createComposeRule()

    private val context = ApplicationProvider.getApplicationContext<Application>()

    @After fun restoreAnimations() = animatorScale(1f)

    private fun animatorScale(scale: Float) {
        Settings.Global.putFloat(
            context.contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE,
            scale,
        )
    }

    private fun question(id: String) =
        ChatQuestion(
            blocking = true,
            id = id,
            chatId = "chat",
            status = "pending",
            fields = listOf(QuestionField(id = "plan", title = "Plan?")),
        )

    private fun banner(questions: State<List<ChatQuestion>>, live: Boolean = true) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CairnTheme { QuestionBanner(questions.value, readOnly = false, live = live) {} }
        }
        compose.mainClock.advanceTimeByFrame()
    }

    /** Applies a change as the app would, then lets two frames pass. */
    private fun change(block: () -> Unit) {
        compose.runOnUiThread(block)
        Snapshot.sendApplyNotifications()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
    }

    private fun height(tag: String): Dp = compose.onNodeWithTag(tag).getBoundsInRoot().height

    private fun width(tag: String): Dp = compose.onNodeWithTag(tag).getBoundsInRoot().width

    private fun top(tag: String): Dp = compose.onNodeWithTag(tag).getBoundsInRoot().top

    @Test
    fun aQuestionBannerOpensLiveAndClosesOnceAnswered() {
        val questions = mutableStateOf(emptyList<ChatQuestion>())
        banner(questions)
        compose.onNodeWithTag("question-banner").assertDoesNotExist()

        change { questions.value = listOf(question("a")) }
        val opening = compose.onRoot().getBoundsInRoot().height
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        val open = compose.onRoot().getBoundsInRoot().height
        assertTrue("the banner opens its height: $opening < $open", opening < open)
        compose.onNodeWithText("1 question · Répondre").assertExists()

        // A second question crossfades the count.
        change { questions.value = listOf(question("a"), question("b")) }
        compose.onNodeWithText("1 question · Répondre").assertExists()
        compose.onNodeWithText("2 questions · Répondre").assertExists()
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong())
        compose.onNodeWithText("1 question · Répondre").assertDoesNotExist()

        // Answered, it stays while its height closes, keeping its last count.
        change { questions.value = emptyList() }
        compose.onNodeWithText("2 questions · Répondre").assertExists()
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        compose.onNodeWithTag("question-banner").assertDoesNotExist()
    }

    @Test
    fun aConversationOpensWithItsQuestionsAlreadyThere() {
        val questions = mutableStateOf(listOf(question("a")))
        banner(questions)
        val shown = height("question-banner")
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        assertEquals(shown, height("question-banner"))
    }

    @Test
    fun questionsShownWhileTheConversationOpensDoNotMove() {
        val questions = mutableStateOf(emptyList<ChatQuestion>())
        banner(questions, live = false)

        change { questions.value = listOf(question("a")) }
        val shown = height("question-banner")
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        assertEquals(shown, height("question-banner"))
        change { questions.value = emptyList() }
        compose.onNodeWithTag("question-banner").assertDoesNotExist()
    }

    @Test
    fun animationsOffShowAndHideQuestionsAtOnce() {
        animatorScale(0f)
        val questions = mutableStateOf(emptyList<ChatQuestion>())
        banner(questions)

        change { questions.value = listOf(question("a")) }
        val shown = height("question-banner")
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        assertEquals(shown, height("question-banner"))
        change { questions.value = emptyList() }
        compose.onNodeWithTag("question-banner").assertDoesNotExist()
    }

    private fun recovering() =
        ConversationExecution(
            chatId = "chat",
            status = "queued",
            accountWaitReason = "Temporary agent error. Retrying in 30 seconds (attempt 1/5).",
            retry =
                RunRetry(
                    attempt = 1,
                    limit = 5,
                    nextAttemptAt = System.currentTimeMillis() + 60_000,
                    cause = RunRetryCause(kind = "timeout", message = "Temporary timeout"),
                ),
        )

    private fun recovery(execution: State<ConversationExecution?>, live: Boolean) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CairnTheme { Column { ChatRunWaitingNotice(execution.value, {}, live = live) } }
        }
        compose.mainClock.advanceTimeByFrame()
    }

    @Test
    fun aRecoveryOpensLiveAndClosesWhenItEnds() {
        val execution = mutableStateOf<ConversationExecution?>(null)
        recovery(execution, live = true)

        change { execution.value = recovering() }
        val opening = compose.onRoot().getBoundsInRoot().height
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        val open = compose.onRoot().getBoundsInRoot().height
        assertTrue("the notice opens its height: $opening < $open", opening < open)

        change { execution.value = null }
        compose.onNodeWithTag("recovery-notice").assertExists()
        compose.onNodeWithText("Reprise 1/5").assertExists()
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        compose.onNodeWithTag("recovery-notice").assertDoesNotExist()
    }

    @Test
    fun closingRecoveryCannotStopTheResumedRun() {
        val execution = mutableStateOf(recovering())
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CairnTheme {
                ChatRunWaitingNotice(
                    execution.value,
                    {},
                    cancelRetry = { error("Already resumed") },
                    live = true,
                )
            }
        }
        compose.mainClock.advanceTimeByFrame()
        compose.onNodeWithText("Annuler la reprise").assertIsEnabled()
        change { execution.value = ConversationExecution(chatId = "chat", status = "running") }
        compose.onNodeWithText("Annuler la reprise").assertIsNotEnabled()
    }

    @Test
    fun aRecoveryTheConversationOpensWithIsAlreadyThere() {
        val execution = mutableStateOf<ConversationExecution?>(null)
        recovery(execution, live = false)

        change { execution.value = recovering() }
        val shown = height("recovery-notice")
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        assertEquals(shown, height("recovery-notice"))
    }

    private val outcome =
        TaskOutcome(
            status = "blocked",
            reason = "Credentials are missing.",
            evidence = listOf("The deploy key was revoked."),
            reportedAt = 1,
            messageId = "m1",
        )

    private fun outcome(arriving: Boolean) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CairnTheme { AttentionOutcome(outcome, "Cairn", arriving = arriving) }
        }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
    }

    @Test
    fun anOutcomeAppearingLiveMarksItsWarningOnce() {
        outcome(arriving = true)
        val marking =
            compose.onNodeWithTag("outcome-mark", useUnmergedTree = true).getBoundsInRoot().width
        assertTrue("the warning starts smaller: $marking", marking < 14.dp)
        compose.mainClock.advanceTimeBy(1500)
        assertEquals(
            16f,
            compose
                .onNodeWithTag("outcome-mark", useUnmergedTree = true)
                .getBoundsInRoot()
                .width
                .value,
            0.5f,
        )
    }

    @Test
    fun anOutcomeShownWhenTheConversationOpensIsAlreadyMarked() {
        outcome(arriving = false)
        assertEquals(
            16f,
            compose
                .onNodeWithTag("outcome-mark", useUnmergedTree = true)
                .getBoundsInRoot()
                .width
                .value,
            0.01f,
        )
    }

    @Test
    fun animationsOffShowTheWarningAtOnce() {
        animatorScale(0f)
        outcome(arriving = true)
        assertEquals(
            16f,
            compose
                .onNodeWithTag("outcome-mark", useUnmergedTree = true)
                .getBoundsInRoot()
                .width
                .value,
            0.01f,
        )
    }

    @Test
    fun evidenceOpensAndClosesAndItsChevronTurns() {
        outcome(arriving = false)
        compose.onNodeWithText("Détails").performClick()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeBy(MOMENT_MS / 4L)
        // Part-turned, the chevron's bounds span its diagonal.
        val turning =
            compose.onNodeWithTag("outcome-chevron", useUnmergedTree = true).getBoundsInRoot()
        assertTrue("the chevron turns: $turning", turning.width > 17.dp)
        val opening = compose.onRoot().getBoundsInRoot().height
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        assertTrue(opening < compose.onRoot().getBoundsInRoot().height)
        assertEquals(
            16f,
            compose
                .onNodeWithTag("outcome-chevron", useUnmergedTree = true)
                .getBoundsInRoot()
                .width
                .value,
            0.5f,
        )
        compose.onNodeWithText("Rapporté par Cairn", substring = true).assertExists()

        compose.onNodeWithText("Masquer").performClick()
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        compose.onNodeWithText("Rapporté par Cairn", substring = true).assertExists()
        compose.mainClock.advanceTimeBy(MOMENT_MS.toLong() + 100)
        compose.onNodeWithText("Rapporté par Cairn", substring = true).assertDoesNotExist()
    }

    private fun file(key: String, version: Long = 1) =
        Deliverable(
            id = "$key:$version",
            chatId = "chat",
            messageId = "m1",
            key = key,
            version = version,
            name = "$key.md",
            title = key,
            size = 120,
        )

    private fun strip(files: State<List<Deliverable>>, live: () -> Boolean = { true }) {
        val vm = CairnViewModel(context, MemoryVault(), beaconOrigin = "")
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CompositionLocalProvider(LocalArrivalClock provides { compose.mainClock.currentTime }) {
                CompositionLocalProvider(LocalLiveMoments provides live) {
                    CairnTheme { ArtifactStrip(vm, files.value) }
                }
            }
        }
        compose.mainClock.advanceTimeByFrame()
    }

    private fun cardTops() =
        compose.onAllNodesWithTag("conversation-file").fetchSemanticsNodes().map {
            with(compose.density) { it.boundsInRoot.top.toDp() }
        }

    @Test
    fun firstConfirmationAfterASlowPreviewAndResumeStaysStill() {
        var now = 0L
        val clock = { now }
        val synced = mutableStateOf(false)
        val replay = mutableStateOf(0L)
        val visible = mutableStateOf(true)
        val value = mutableStateOf(0)
        val observed = mutableListOf<Boolean>()
        compose.setContent {
            CompositionLocalProvider(LocalArrivalClock provides clock) {
                val live = rememberLiveMoments("chat", visible.value, synced.value, replay.value)
                val moving = remember(value.value) { live() }
                SideEffect { observed.add(moving) }
            }
        }
        compose.runOnIdle {
            now = 2000L
            synced.value = true
            value.value++
        }
        compose.runOnIdle {
            assertFalse(observed.last())
            value.value++
        }
        compose.runOnIdle {
            assertTrue(observed.last())
            replay.value++
            value.value++
        }
        compose.runOnIdle {
            assertFalse(observed.last())
            visible.value = false
        }
        compose.runOnIdle {
            visible.value = true
            value.value++
        }
        compose.runOnIdle { assertFalse(observed.last()) }
    }

    @Test
    fun filesAddedDuringCatchUpStayInPlace() {
        val files = mutableStateOf(listOf(file("report")))
        var live = false
        strip(files) { live }
        change { files.value = files.value + file("chart") }
        assertEquals(listOf(0.dp, 0.dp), cardTops())
        live = true
        change { files.value = files.value + file("notes") }
        assertTrue(cardTops().last() > 0.dp)
    }

    @Test
    fun aRevisionMovingToAPopulatedRailDoesNotCascadeAgain() {
        val arrivals = CascadeArrivals { 0L }
        arrivals.update(listOf("b"))
        arrivals.update(listOf("a", "b", "c"), previousPublications = setOf("a", "b"))
        assertNull(arrivals.delayOf("a"))
        assertEquals(0L, arrivals.delayOf("c"))
    }

    @Test
    fun deliverablesJoiningAStripArriveOneAfterAnother() {
        val files = mutableStateOf(listOf(file("report")))
        strip(files)
        assertEquals(listOf(0.dp), cardTops())

        change { files.value = listOf(file("report"), file("chart"), file("notes")) }
        compose.mainClock.advanceTimeBy(100)
        val (first, chart, notes) = cardTops()
        assertEquals(0.dp, first)
        assertTrue("the first new card rises: $chart", chart > 0.dp)
        // The next one started its turn later, so it is still lower.
        assertTrue("the next card follows: $notes > $chart", notes > chart)

        compose.mainClock.advanceTimeBy(ARRIVAL_MS.toLong() + CASCADE_STAGGER_MS + 100)
        assertEquals(listOf(0.dp, 0.dp, 0.dp), cardTops())

        // A new version replaces its card in place.
        change { files.value = listOf(file("report", 2), file("chart"), file("notes")) }
        assertEquals(listOf(0.dp, 0.dp, 0.dp), cardTops())
    }

    @Test
    fun animationsOffShowNewDeliverablesAtOnce() {
        animatorScale(0f)
        val files = mutableStateOf(listOf(file("report")))
        strip(files)

        change { files.value = listOf(file("report"), file("chart")) }
        assertEquals(listOf(0.dp, 0.dp), cardTops())
    }

    @Test
    fun aCardReachedAfterItsTurnIsAlreadyInPlace() {
        var now = 0L
        val arrivals = CascadeArrivals { now }
        arrivals.update(listOf("report"))
        arrivals.update(listOf("report", "chart"))

        // The card sits off screen until the reader scrolls the strip to it.
        now += ARRIVAL_MS
        assertNull(arrivals.delayOf("chart"))
    }
}
