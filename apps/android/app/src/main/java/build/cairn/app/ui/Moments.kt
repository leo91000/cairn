package build.cairn.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Key moments of a conversation (a question to answer, an automatic recovery, an outcome that needs
 * attention, new deliverables) appear and leave in place, as on the web (`live-moments.ts`). What a
 * conversation opens with is already there: only a change observed afterwards moves.
 *
 * Compose animations follow the system animator duration scale themselves; when it is 0, moments
 * also skip their transitions entirely, so they show and hide at once.
 */

/** The web's `--duration-base`: a moment opens or closes its height. */
internal const val MOMENT_MS = 260

/** The web's `--duration-quick`: a count crossfades. */
internal const val MOMENT_QUICK_MS = 160

/** Deliverables joining a strip arrive one after another, 60 ms apart. */
internal const val CASCADE_STAGGER_MS = 60

/** Tells whether a moment changing now was observed live, once its conversation has opened. */
internal class MomentsOpening(private val clock: () -> Long) {
    private val openedAt = clock()

    fun live() = clock() - openedAt >= OPENING_GRACE_MS
}

/**
 * A saved preview can remain visible longer than the opening grace period. Its first confirmed
 * render still belongs to history, even when confirmation also adds rows.
 */
@Composable
internal fun rememberLiveMoments(
    conversation: Any?,
    shown: Boolean,
    synced: Boolean,
    replayRevision: Long = 0,
): () -> Boolean {
    val clock = LocalArrivalClock.current
    val opening = remember(conversation, shown, clock) { MomentsOpening(clock) }
    val confirmed = remember(opening, replayRevision) { mutableStateOf(false) }
    val ready = shown && synced && confirmed.value
    SideEffect { confirmed.value = shown && synced }
    return remember(opening, ready) { { ready && opening.live() } }
}

/** Read at the time of a change, including in rows composed lazily after opening. */
internal val LocalLiveMoments = compositionLocalOf<() -> Boolean> { { true } }

/** The last [value] that was not null, so a leaving moment keeps showing what it said. */
@Composable
internal fun <T : Any> rememberLast(value: T?): T? {
    val held = remember { arrayOfNulls<Any>(1) }
    if (value != null) held[0] = value
    @Suppress("UNCHECKED_CAST")
    return value ?: held[0] as T?
}

private fun <T> settle(duration: Int = MOMENT_MS): FiniteAnimationSpec<T> =
    tween(duration, easing = ArrivalEasing)

/** A spec that settles over [duration], or jumps when animations are off. */
@Composable
internal fun <T> momentSpec(duration: Int = MOMENT_MS): FiniteAnimationSpec<T> =
    if (animationsOff()) snap() else settle(duration)

/** A moment opens its height as it fades in and rises a few pixels. */
internal fun momentEnter(): EnterTransition =
    expandVertically(settle(), expandFrom = Alignment.Top) +
        fadeIn(settle()) +
        slideInVertically(settle()) { it / 8 }

/** A moment closes its height as it fades out. */
internal fun momentExit(): ExitTransition =
    shrinkVertically(settle(), shrinkTowards = Alignment.Top) + fadeOut(settle())

/**
 * Shows [content] while [visible]. A change observed [live] opens or closes its height; any other,
 * such as what a conversation opens with, shows or hides it at once.
 */
@Composable
internal fun Moment(visible: Boolean, live: Boolean, content: @Composable () -> Unit) {
    val moving = live && !animationsOff()
    AnimatedVisibility(
        visible,
        enter = if (moving) momentEnter() else EnterTransition.None,
        exit = if (moving) momentExit() else ExitTransition.None,
    ) {
        content()
    }
}

/**
 * A mark that appeared [live] settles once with a spring, from smaller and slightly turned, as the
 * web's `--ease-spring`. A mark shown when the conversation opens is already there.
 */
@Composable
internal fun Modifier.markArrival(live: Boolean): Modifier {
    val moving = remember { live } && !animationsOff()
    if (!moving) return this

    val progress = remember { Animatable(0f) }
    val opacity = remember { Animatable(0f) }
    LaunchedEffect(Unit) {
        launch { opacity.animateTo(1f, tween(MOMENT_QUICK_MS, easing = ArrivalEasing)) }
        progress.animateTo(
            1f,
            spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessLow),
        )
    }
    return graphicsLayer {
        val remaining = 1f - progress.value
        val scale = 1f - 0.4f * remaining
        scaleX = scale
        scaleY = scale
        rotationZ = -14f * remaining
        alpha = opacity.value
    }
}

/**
 * Which cards of a strip are arriving. The strip's first cards are already there; cards that join
 * it later arrive one after another, in order. A new version replacing a card keeps its identity.
 */
internal class CascadeArrivals(private val clock: () -> Long) {
    private var known: Set<Any>? = null
    private val arrivals = HashMap<Any, Long>()

    fun update(
        identities: List<Any>,
        live: Boolean = true,
        previousPublications: Set<Any> = emptySet(),
    ) {
        val previous = known
        known = identities.toSet()
        val now = clock()
        arrivals.values.removeAll { now - it >= ARRIVAL_MS }
        if (!live) {
            arrivals.clear()
            return
        }
        if (previous == null) return

        identities
            .filterNot { it in previous || it in previousPublications }
            .forEachIndexed { index, identity ->
                arrivals[identity] = now + index * CASCADE_STAGGER_MS
            }
    }

    /** How long the card waits for its turn, if it is arriving. */
    fun delayOf(identity: Any): Long? =
        arrivals
            .remove(identity)
            // A card first composed after its turn has passed, scrolled to later, is in place.
            ?.takeIf { clock() - it < ARRIVAL_MS }
            ?.let { maxOf(0L, it - clock()) }
}

/**
 * An arriving card rises 8 dp from slightly smaller as it fades in, after waiting [delayMillis] for
 * its turn, hidden. A card that is not arriving ([delayMillis] null) is already in place.
 */
@Composable
internal fun Modifier.cascadeArrival(delayMillis: Long?): Modifier {
    if (delayMillis == null || animationsOff()) return this

    val progress = remember { Animatable(0f) }
    LaunchedEffect(Unit) {
        delay(delayMillis)
        progress.animateTo(1f, tween(ARRIVAL_MS, easing = ArrivalEasing))
    }
    val rise = with(LocalDensity.current) { 8.dp.toPx() }
    return graphicsLayer {
        val remaining = 1f - progress.value
        val scale = 1f - 0.03f * remaining
        alpha = progress.value
        translationY = rise * remaining
        scaleX = scale
        scaleY = scale
    }
}
