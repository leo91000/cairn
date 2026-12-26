package build.cairn.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import kotlin.math.roundToInt

/** How long the page behind takes to give way to a new conversation, and to come back. */
internal const val NEW_CHAT_ENTER_MS = 180
internal const val NEW_CHAT_EXIT_MS = 140

/** The widest a floating dock gets, its side margins included. */
private val DockWidth = 584.dp

/** Where the middle of an empty composer's text stands above its bottom edge. */
private val ComposerTextBottom = 76.dp

/**
 * The field a new conversation is written from. Its composer takes the field's place and grows
 * there, so what the reader touched becomes what they write in.
 */
@Stable
internal class ComposerOrigin(
    /** The height in pixels of the surface the composer starts as. */
    val height: Int,
    /** The middle of the field's text, in pixels above the bottom of that surface. */
    val textBottom: Int,
    /** The workspace's dock, rather than a page's own field. */
    val dock: Boolean = false,
    /** What the surface shows, faded out as the composer takes over. */
    val contents: @Composable () -> Unit,
) {
    /** The composer stands in its place: the field itself may go. */
    var replaced by mutableStateOf(false)
}

/** Passes the touched field on to the conversation it opens. */
@Stable
internal class ComposerLauncher {
    private var touched: ComposerOrigin? = null

    /** The field the open conversation came from; null when it came from elsewhere. */
    var origin by mutableStateOf<ComposerOrigin?>(null)
        private set

    /** The field is still drawn, although its page is already leaving. */
    val waiting
        get() = origin?.replaced == false

    fun open(from: ComposerOrigin, create: () -> Unit) {
        // A second touch before the composer is there opens nothing more.
        if (waiting) return

        touched = from
        create()
        touched = null
    }

    /** Another page is shown: a field left waiting would no longer open anything. */
    fun forget() {
        origin = null
    }

    /** A new conversation opens now, from the touched field if there is one. */
    fun launch() {
        origin = touched
        touched = null
    }
}

internal val LocalComposerLauncher = staticCompositionLocalOf { ComposerLauncher() }

/** The composer's way from the touched field to its own shape: 0 at the field, 1 at rest. */
@Stable
internal class ComposerArrival(private val origin: ComposerOrigin?) {
    private val progress = Animatable(if (origin == null) 1f else 0f)

    /** The page may appear; until then the touched field is still in its place. */
    val shown
        get() = origin == null || origin.replaced

    /** What the page adds around the field: its header, its choices and its toolbar. */
    private val around
        get() = if (!shown) 0f else ((progress.value - .1f) / .7f).coerceIn(0f, 1f)

    suspend fun play(moving: Boolean) {
        if (origin == null || origin.replaced) return

        // Laid out once unseen: the field gives way to a composer that is ready.
        try {
            withFrameNanos {}
        } finally {
            origin.replaced = true
        }
        progress.animateTo(1f, settle(moving, ARRIVAL_MS))
    }

    val surroundings = if (origin == null) Modifier else Modifier.graphicsLayer { alpha = around }

    /** Hides the page behind as the new one appears over it. */
    fun cover(color: Color) = Modifier.drawBehind { drawRect(color, alpha = around) }

    /** Starts as wide as the dock where the page is wider. */
    val surface =
        if (origin == null) Modifier
        else
            Modifier.graphicsLayer { alpha = if (shown) 1f else 0f }
                .layout { measurable, constraints ->
                    val start = minOf(DockWidth.roundToPx(), constraints.maxWidth)
                    val width = lerp(start, constraints.maxWidth, progress.value)
                    val placeable =
                        measurable.measure(
                            constraints.copy(
                                minWidth = minOf(constraints.minWidth, width),
                                maxWidth = width,
                            )
                        )
                    layout(placeable.width, placeable.height) { placeable.place(0, 0) }
                }

    /** Grows from the field's height, the text rising from where the field had it. */
    val contents =
        if (origin == null) Modifier
        else
            Modifier.layout { measurable, constraints ->
                val placeable = measurable.measure(constraints)
                val at = progress.value
                val height = lerp(origin.height, placeable.height, at)
                val drop = (ComposerTextBottom.toPx() - origin.textBottom) * (1f - at)
                layout(placeable.width, height) {
                    placeable.placeWithLayer(
                        0,
                        height - placeable.height + drop.roundToInt(),
                    ) {
                        alpha = around
                    }
                }
            }

    /** The touched field, fading under the composer's own contents. */
    @Composable
    fun BoxScope.Field() {
        if (origin == null) return
        val gone by remember { derivedStateOf { progress.value > .4f } }
        if (gone) return

        Box(
            Modifier.matchParentSize()
                .graphicsLayer { alpha = 1f - (progress.value / .4f).coerceIn(0f, 1f) }
                .clearAndSetSemantics {}
                .padding(4.dp),
            contentAlignment = Alignment.BottomCenter,
        ) {
            origin.contents()
        }
    }
}

/** The composer's material, showing the touched field until its own contents took over. */
@Composable
internal fun ComposerSurface(
    arrival: ComposerArrival,
    modifier: Modifier,
    shape: Shape,
    outline: Float,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier,
        shape = shape,
        // Keep the draft legible over the unfiltered history.
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.primary.copy(alpha = outline)),
        shadowElevation = 6.dp,
    ) {
        Box {
            with(arrival) { Field() }
            Box(arrival.contents) { content() }
        }
    }
}

/** The arrival of a new conversation's composer, played once for the field it came from. */
@Composable
internal fun rememberComposerArrival(newChat: Boolean): ComposerArrival {
    val launcher = LocalComposerLauncher.current
    val moving = motionAllowed()
    val arrival = remember {
        // Another page of the same conversation finds its field already replaced.
        ComposerArrival(launcher.origin?.takeIf { newChat && !it.replaced })
    }
    LaunchedEffect(arrival) { arrival.play(moving) }
    return arrival
}
