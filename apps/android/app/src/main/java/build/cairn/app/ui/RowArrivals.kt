package build.cairn.app.ui

import android.os.SystemClock
import android.provider.Settings
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * The web's motion scale (`--duration-slow` and `--ease-settle` in `signal.css`): content that
 * arrives settles quickly, then glides to rest without overshooting.
 */
internal const val ARRIVAL_MS = 420
internal const val DELIVERY_MS = 240
private const val RESUME_MS = 200
private val ResumeEasing = CubicBezierEasing(0.22f, 0.7f, 0.25f, 1f)
internal val ArrivalEasing = CubicBezierEasing(0.16f, 1f, 0.3f, 1f)

/**
 * While a group contains only running calls its content lives in the working indicator. Its summary
 * first enters the list when there is a settled call.
 */
internal fun TimelineEntry.hiddenByWorkingIndicator(): Boolean =
    !message &&
        card == null &&
        !proposal &&
        plan == null &&
        planUpdate == null &&
        wait == null &&
        compaction == null &&
        agents.isEmpty() &&
        events.isNotEmpty() &&
        events.all {
            it.id !in interruptedCalls &&
                (it.type == "item.started" || it.item().string("status") == "in_progress") &&
                presentActivity(it).isRunning()
        }

/** The time arrivals are measured with; tests replace it to hold an arrival still. */
internal val LocalArrivalClock = staticCompositionLocalOf<() -> Long> { SystemClock::uptimeMillis }

/** Rows that join while a conversation opens belong to its opening, as on the web. */
internal const val OPENING_GRACE_MS = 700L

/**
 * Which row of an open conversation is arriving. A row arrives when its key joins the end of the
 * conversation's data, not when the list first composes it: a row reached later by scrolling, an
 * older page, a row ahead of another, or one moved from the sending rows to the history never
 * arrives. A row that [comesBack] under the same key, such as a notice, arrives again each time it
 * returns, as the web's new element does.
 */
internal class RowArrivals(
    private val clock: () -> Long = SystemClock::uptimeMillis,
    private val comesBack: (Any) -> Boolean = { false },
) {
    private val openedAt = clock()
    private val known = HashSet<Any>()
    private val published = HashSet<String>()

    /** An immutable snapshot for lazy strips, before this render records new publications. */
    fun knownPublications(): Set<String> = published.toSet()

    private val arrivals = HashMap<Any, Long>()
    private var sendingKeys = emptyList<Any>()
    private val deliveries = HashMap<Any, Long>()
    private val sendingHeights = HashMap<Any, Dp>()

    // Keep the space of a wrapped wait reason when a shorter receipt replaces it.
    fun recordSendingHeight(key: Any, height: Dp) {
        sendingHeights[key] = height
    }

    fun deliveryHeight(key: Any) = if (justDelivered(key)) sendingHeights[key] else null

    // Sending and history are separate lazy items. Only animate a handoff seen live.
    fun justDelivered(key: Any): Boolean =
        deliveries[key]?.let { clock() - it < DELIVERY_MS } == true

    private var recorded: List<Any>? = null

    fun now() = clock()

    var confirmed = false
        private set

    private val pending = HashSet<Any>()
    private val resumed = HashMap<Any, Pair<Long, Int>>()

    /**
     * Called before recording the confirmed rows. A recent window can replace the whole preview.
     */
    fun confirm(following: Boolean, newestMessages: Sequence<Any>) {
        if (confirmed) return
        confirmed = true
        if (!following || recorded == null) return

        val now = clock()
        newestMessages
            // A steer may now be delivered after replies that were missing from the preview.
            .filterNot { it in pending }
            .takeWhile { it !in known }
            .forEachIndexed { index, key ->
                resumed[key] = now to (minOf(index, 3) * 30)
            }
    }

    /** The lazy list may first compose an older message long after the cascade finished. */
    fun resumeStart(key: Any, scale: Float): Long? {
        if (scale <= 0f) return null
        val (at, delay) = resumed[key] ?: return null
        val start = at + (delay * scale).toLong()
        return start.takeIf { clock() - it < (RESUME_MS * scale).toLong() }
    }

    /**
     * Records the rows in display order. Only the last one can arrive, and only once the
     * conversation has opened and while nothing else, such as a first message rising, moves it. A
     * [notice] at the end, such as the exclusivity suspension, can arrive itself, but the row just
     * ahead of it still counts as the end, as on the web.
     */
    fun update(
        keys: List<Any>,
        still: Boolean,
        notice: Any? = null,
        rails: Map<String, List<String>> = emptyMap(),
        sending: List<Any> = emptyList(),
    ) {
        if (keys === recorded) return
        recorded = keys
        if (!confirmed) pending.addAll(sending)

        val now = clock()
        deliveries.values.removeAll { now - it >= DELIVERY_MS }
        for (key in sendingKeys) {
            if (key !in sending && key in keys) deliveries[key] = now
        }
        sendingHeights.keys.removeAll { it !in sending && it !in deliveries }
        sendingKeys = sending

        arrivals.values.removeAll { now - it >= ARRIVAL_MS * MAX_ANIMATION_SCALE }

        // A publication can move from a tool to its reply without being new.
        for ((key, files) in rails) {
            if (files.any { it in published }) known.add(key)
            published.addAll(files)
        }

        if (!still && now - openedAt >= OPENING_GRACE_MS)
            listOfNotNull(keys.lastOrNull(), keys.lastOrNull { it != notice })
                .filterNot { it in known }
                .forEach { arrivals[it] = now }

        known.removeAll { comesBack(it) && it !in keys }
        known.addAll(keys)
    }

    /** When the row started arriving, while its arrival of [duration] milliseconds lasts. */
    fun startedAt(key: Any, duration: Long): Long? =
        arrivals[key]?.takeIf { clock() - it < duration }

    /** How far an arrival that started at [start] has run, from 0 to 1. */
    fun progress(start: Long, duration: Long): Float =
        ((clock() - start).toFloat() / duration).coerceIn(0f, 1f)

    private companion object {
        /** The longest system animator duration scale Android offers. */
        const val MAX_ANIMATION_SCALE = 10
    }
}

/**
 * An arriving row rises 10 dp from slightly smaller as it fades in, as on the web. The arrival is
 * timed from when the row joined, so a row recomposed under a new item continues it, and the system
 * animator duration scale lengthens, shortens or removes it. Its frames only redraw the row's
 * layer; the row recomposes once, when it comes to rest.
 */
@Composable
internal fun Modifier.arrival(key: Any, arrivals: RowArrivals): Modifier {
    val resolver = LocalContext.current.contentResolver
    val scale =
        remember(resolver) {
            Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }
    val resume = remember(key, scale, arrivals) { arrivals.resumeStart(key, scale) }
    val duration = ((if (resume != null) RESUME_MS else ARRIVAL_MS) * scale).toLong()
    val start =
        resume
            ?: remember(key, duration, arrivals) { arrivals.startedAt(key, duration) }
            ?: return this

    var progress by remember(key) { mutableFloatStateOf(arrivals.progress(start, duration)) }
    val resting by remember(key) { derivedStateOf { progress >= 1f } }
    LaunchedEffect(key) {
        while (progress < 1f) withFrameMillis { progress = arrivals.progress(start, duration) }
    }
    if (resting) return this

    val rise = with(LocalDensity.current) { (if (resume != null) 6.dp else 10.dp).toPx() }
    val easing = if (resume != null) ResumeEasing else ArrivalEasing
    return graphicsLayer {
        val settled = easing.transform(progress)
        val remaining = 1f - settled
        val zoom = if (resume != null) 1f else 1f - 0.015f * remaining
        // Keep some ink on screen even when the preview is entirely replaced.
        alpha = if (resume != null) 0.2f + 0.8f * settled else settled
        translationY = rise * remaining
        scaleX = zoom
        scaleY = zoom
        transformOrigin = TransformOrigin(0.5f, 1f)
    }
}
