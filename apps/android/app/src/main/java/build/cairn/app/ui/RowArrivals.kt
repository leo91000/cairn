package build.cairn.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp

/**
 * The web's motion scale (`--duration-slow` and `--ease-out` in `signal.css`): content that arrives
 * settles quickly, then glides to rest without overshooting.
 */
internal const val ARRIVAL_MS = 420
internal val ArrivalEasing = CubicBezierEasing(0.16f, 1f, 0.3f, 1f)

internal fun <T> arrivalSpec(): FiniteAnimationSpec<T> = tween(ARRIVAL_MS, easing = ArrivalEasing)

/**
 * Which rows of an open conversation are new. The rows shown when the conversation opens are known;
 * a row whose key appears later arrives once, and is known from then on, so scrolling it out of
 * view and back never replays its arrival.
 */
internal class RowArrivals(shown: Iterable<Any>) {
    private val known = shown.toHashSet()

    /** Whether the row is seen for the first time; the row is known afterwards. */
    fun arrives(key: Any): Boolean = known.add(key)
}

/**
 * A row joining the end of the conversation rises a few pixels from slightly smaller as it fades
 * in, as on the web. The system animation scale shortens or removes the motion.
 */
@Composable
internal fun Modifier.arrivalRise(key: Any, arrivals: RowArrivals, atEnd: Boolean): Modifier {
    val arriving = remember(key) { arrivals.arrives(key) && atEnd }
    if (!arriving) return this

    val progress = remember(key) { Animatable(0f) }
    LaunchedEffect(key) { progress.animateTo(1f, arrivalSpec()) }
    val rise = with(LocalDensity.current) { 10.dp.toPx() }
    return graphicsLayer {
        val remaining = 1f - progress.value
        val scale = 1f - 0.015f * remaining
        translationY = rise * remaining
        scaleX = scale
        scaleY = scale
        transformOrigin = TransformOrigin(0.5f, 1f)
    }
}
