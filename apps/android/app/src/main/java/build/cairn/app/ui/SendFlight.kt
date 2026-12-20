package build.cairn.app.ui

import android.os.SystemClock
import android.provider.Settings
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext

/** A launch the list has not shown within this delay belongs to a conversation left behind. */
private const val LAUNCH_EXPIRY_MS = 5000L

/**
 * Messages sent in an open conversation, each leaving from where the composer's top stood when it
 * was sent, as the web's `launchMessage` records it. The first message of a new conversation rises
 * with the whole conversation instead (`firstMessageRise`).
 */
internal class SendFlights(private val clock: () -> Long = SystemClock::uptimeMillis) {
    internal class Launch(val composerTop: Float, val at: Long)

    private val launches = HashMap<Any, Launch>()

    /** The composer's top in root coordinates, updated as it is laid out. */
    var composerTop = Float.NaN

    fun launch(messageId: String) {
        val now = clock()
        launches.values.removeAll { now - it.at > LAUNCH_EXPIRY_MS }
        if (!composerTop.isNaN()) launches["message:$messageId"] = Launch(composerTop, now)
    }

    /** The launch of the row with this key, while its flight of [duration] milliseconds lasts. */
    fun launchOf(key: Any, duration: Long): Launch? =
        launches[key]?.takeIf { clock() - it.at < duration }

    fun progress(launch: Launch, duration: Long): Float =
        ((clock() - launch.at).toFloat() / duration).coerceIn(0f, 1f)
}

/**
 * A row sent from the composer flies from the composer's top to its place, from slightly smaller,
 * on the arrival's duration and easing, instead of arriving. Any other row arrives as usual. The
 * flight is timed from the send, so the row moving from the sending rows to the history continues
 * it, and the system animator duration scale lengthens, shortens or removes it.
 */
@Composable
internal fun Modifier.arrivalOrFlight(
    key: Any,
    arrivals: RowArrivals,
    flights: SendFlights,
): Modifier {
    val resolver = LocalContext.current.contentResolver
    val duration =
        remember(resolver) {
            val scale =
                Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
            (ARRIVAL_MS * scale).toLong()
        }
    val launch = remember(key, duration, flights) { flights.launchOf(key, duration) }
    return if (launch == null) arrival(key, arrivals)
    else sendFlight(key, launch, duration, flights)
}

@Composable
private fun Modifier.sendFlight(
    key: Any,
    launch: SendFlights.Launch,
    duration: Long,
    flights: SendFlights,
): Modifier {
    var progress by remember(key) { mutableFloatStateOf(flights.progress(launch, duration)) }
    val landed by remember(key) { derivedStateOf { progress >= 1f } }
    LaunchedEffect(key) {
        // Continues from where the send left it, then follows the frames, so the flight always
        // ends even where the uptime clock stands still between frames.
        val from = progress
        val start = withFrameMillis { it }
        while (progress < 1f) withFrameMillis {
            progress = (from + (it - start).toFloat() / duration).coerceAtMost(1f)
        }
    }
    if (landed) return this

    // Measured outside the layer, so the flight never moves the place it flies to. Following the
    // end can still move that place: the flight heads for wherever it is now.
    var top by remember(key) { mutableFloatStateOf(Float.NaN) }
    return onGloballyPositioned { top = it.positionInRoot().y }
        .graphicsLayer {
            val remaining = 1f - ArrivalEasing.transform(progress)
            val distance = if (top.isNaN()) 0f else (launch.composerTop - top).coerceAtLeast(0f)
            val scale = 1f - 0.04f * remaining
            translationY = distance * remaining
            scaleX = scale
            scaleY = scale
            transformOrigin = TransformOrigin(1f, 1f)
        }
}
