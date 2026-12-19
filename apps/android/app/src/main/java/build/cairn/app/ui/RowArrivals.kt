package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp

/**
 * The web's motion scale (`--duration-slow` and `--ease-out` in `signal.css`): content that arrives
 * settles quickly, then glides to rest without overshooting.
 */
internal const val ARRIVAL_MS = 420
internal val ArrivalEasing = CubicBezierEasing(0.16f, 1f, 0.3f, 1f)

/** Rows that join while a conversation opens belong to its opening, as on the web. */
internal const val OPENING_GRACE_MS = 700L

/**
 * Which row of an open conversation is arriving. A row arrives when its key joins the end of the
 * conversation's data, not when the list first composes it: a row reached later by scrolling, an
 * older page, a replaced row or one moved from the sending rows to the history never arrives.
 */
internal class RowArrivals(private val openedAt: Long) {
    private val known = HashSet<Any>()
    private val arrivals = HashMap<Any, Long>()

    /**
     * Records the rows in display order at [now]. Only the last one can arrive, and only once the
     * conversation has opened and while nothing else, such as a first message rising, moves it.
     */
    fun update(keys: List<Any>, now: Long, still: Boolean) {
        arrivals.values.removeAll { now - it >= ARRIVAL_MS * MAX_ANIMATION_SCALE }

        val last = keys.lastOrNull()
        val opening = now - openedAt < OPENING_GRACE_MS
        if (last != null && !still && !opening && last !in known) arrivals[last] = now
        known.addAll(keys)
    }

    /** When the row started arriving, while its arrival of [duration] milliseconds lasts. */
    fun startedAt(key: Any, now: Long, duration: Long): Long? =
        arrivals[key]?.takeIf { now - it < duration }

    private companion object {
        /** The longest system animator duration scale Android offers. */
        const val MAX_ANIMATION_SCALE = 10
    }
}

/**
 * An arriving row rises 10 dp from slightly smaller as it fades in, as on the web. The arrival is
 * timed from when the row joined, so a row recomposed under a new item continues it, and the system
 * animator duration scale lengthens, shortens or removes it.
 */
@Composable
internal fun Modifier.arrival(key: Any, arrivals: RowArrivals): Modifier {
    val resolver = LocalContext.current.contentResolver
    val duration =
        remember(resolver) {
            val scale =
                Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
            (ARRIVAL_MS * scale).toLong()
        }
    val start =
        remember(key, duration) { arrivals.startedAt(key, System.currentTimeMillis(), duration) }
            ?: return this

    fun elapsed() = ((System.currentTimeMillis() - start).toFloat() / duration).coerceIn(0f, 1f)
    var progress by remember(key) { mutableFloatStateOf(elapsed()) }
    LaunchedEffect(key) { while (progress < 1f) withFrameMillis { progress = elapsed() } }
    if (progress >= 1f) return this

    val rise = with(LocalDensity.current) { 10.dp.toPx() }
    return graphicsLayer {
        val settled = ArrivalEasing.transform(progress)
        val remaining = 1f - settled
        val scale = 1f - 0.015f * remaining
        alpha = settled
        translationY = rise * remaining
        scaleX = scale
        scaleY = scale
        transformOrigin = TransformOrigin(0.5f, 1f)
    }
}
