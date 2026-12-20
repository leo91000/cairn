package build.cairn.app.ui

import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment

/** The web's `--duration-quick` and `--duration-base`; `--duration-slow` is [ARRIVAL_MS]. */
internal const val QUICK_MS = 160
internal const val BASE_MS = 260

/** The web's `--ease-spring`: small marks overshoot a little, then settle. */
internal val SpringEasing = CubicBezierEasing(0.34f, 1.4f, 0.64f, 1f)

/**
 * Whether the system lets things move. Compose's own animations already follow the system animator
 * duration scale in the app; reading it here also keeps every activity motion still when it is 0,
 * as reduced motion does on the web, without timing anything twice.
 */
@Composable internal fun motionAllowed(): Boolean = !animationsOff()

internal fun <T> settle(moving: Boolean, duration: Int = BASE_MS): FiniteAnimationSpec<T> =
    if (moving) tween(duration, easing = ArrivalEasing) else snap()

/** Details opening and closing their height in place, fading as they go. */
internal fun revealIn(moving: Boolean): EnterTransition =
    if (moving) expandVertically(settle(true), expandFrom = Alignment.Top) + fadeIn(settle(true))
    else EnterTransition.None

internal fun revealOut(moving: Boolean): ExitTransition =
    if (moving)
        shrinkVertically(settle(true), shrinkTowards = Alignment.Top) + fadeOut(settle(true))
    else ExitTransition.None

/** What a step is doing, as the web's `stepPhase` in activity-motion.ts. */
internal enum class StepPhase {
    RUNNING,
    FAILED,
    STOPPED,
    DONE,
}

internal data class StepSnapshot(val id: String, val phase: StepPhase)

internal val AgentStep.phase
    get() =
        when {
            failed -> StepPhase.FAILED
            stopped -> StepPhase.STOPPED
            running -> StepPhase.RUNNING
            else -> StepPhase.DONE
        }

/** What the agent's steps did between two compositions, as the web's `stepChanges`. */
internal data class StepChanges(
    /** Steps that joined after every step already shown: they arrive, drawing their connector. */
    val joined: List<String> = emptyList(),
    /** Steps shown before that have just failed: their mark shakes once. */
    val failed: List<String> = emptyList(),
    /** Steps shown running that have just finished: their mark pops. */
    val finished: List<String> = emptyList(),
)

internal fun stepChanges(
    previous: List<StepSnapshot>,
    next: List<StepSnapshot>,
    hiddenRunning: Set<String> = emptySet(),
): StepChanges {
    val before = previous.associate { it.id to it.phase }

    // Only the end of the timeline grows: steps that take the place of others, such as the calls of
    // an opened folded run, even the last one, are already where the reader is looking.
    val nextIds = next.mapTo(HashSet()) { it.id }
    val replaced = previous.any { it.id !in nextIds }
    val lastKnown = next.indexOfLast { it.id in before }
    val joined =
        if (previous.isEmpty() || replaced) emptyList() else next.drop(lastKnown + 1).map { it.id }

    // The working indicator owns running calls. They join the visible list on completion.
    val failed =
        next
            .filter {
                it.phase == StepPhase.FAILED &&
                    (it.id in before || it.id in hiddenRunning) &&
                    before[it.id] != StepPhase.FAILED
            }
            .map { it.id }
    val finished =
        next
            .filter {
                it.phase == StepPhase.DONE &&
                    (before[it.id] == StepPhase.RUNNING || it.id in hiddenRunning)
            }
            .map { it.id }

    return StepChanges(joined, failed, finished)
}

/** The motion a step plays, each named by the observation that started it. */
internal data class StepMarks(
    val arrival: Int? = null,
    val failure: Int? = null,
    val finish: Int? = null,
)

/**
 * The changes of an open timeline, observed in the order the agent made them. A timeline opened on
 * finished work, or one that changed while folded, stays at rest: only what the reader watches
 * moves.
 */
internal class StepMotion(steps: List<AgentStep>) {
    private var seen = steps.map { StepSnapshot(it.id, it.phase) }
    private var hidden = emptySet<String>()
    private var wasOpen = false
    private var observation = 0
    private val marks = HashMap<String, StepMarks>()

    /** Records the steps shown, and returns the motion each one plays. */
    fun observe(
        steps: List<AgentStep>,
        open: Boolean,
        animate: Boolean,
        hiddenRunning: Set<String> = emptySet(),
    ): Map<String, StepMarks> {
        val next = steps.map { StepSnapshot(it.id, it.phase) }
        val changes = stepChanges(seen, next, hidden)
        hidden = hiddenRunning
        seen = next

        // A page can already be open when the conversation finishes restoring.
        val opening = open && !wasOpen
        wasOpen = open
        if (!open || opening || !animate) {
            marks.clear()
            return emptyMap()
        }

        observation++
        // Marks of steps no longer shown are forgotten.
        marks.keys.retainAll(next.map { it.id }.toSet())
        changes.joined.forEach { marks[it] = marksOf(it).copy(arrival = observation) }
        changes.failed.forEach { marks[it] = marksOf(it).copy(failure = observation) }
        changes.finished.forEach { marks[it] = marksOf(it).copy(finish = observation) }
        return marks.toMap()
    }

    private fun marksOf(id: String) = marks[id] ?: StepMarks()
}

/**
 * Runs once from 0 to 1 when [mark] is set, and rests at 1 otherwise: a step composed at rest never
 * moves, and one whose mark is set in the same composition starts from the beginning.
 */
@Composable
internal fun played(mark: Int?, spec: AnimationSpec<Float>): State<Float> {
    val progress = remember(mark) { Animatable(if (mark == null) 1f else 0f) }
    LaunchedEffect(mark) { if (mark != null) progress.animateTo(1f, spec) }
    return progress.asState()
}

/**
 * Two short oscillations, once, as the web's `step-shake`: the mark's offset in dp at [progress].
 */
internal fun shakeOffset(progress: Float): Float {
    val stops = floatArrayOf(0f, -3f, 3f, -2f, 2f, 0f)
    val position = progress.coerceIn(0f, 1f) * (stops.size - 1)
    val index = position.toInt().coerceAtMost(stops.size - 2)
    return stops[index] + (stops[index + 1] - stops[index]) * (position - index)
}
