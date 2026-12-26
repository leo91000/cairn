@file:OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)

package build.cairn.app.ui

import android.os.Build
import androidx.compose.foundation.gestures.BringIntoViewSpec
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.ScrollableState
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.withSaveLayer
import androidx.compose.ui.input.key.*
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.offset

/** Only the history scrolls past the field. Nested controls retain their own viewport. */
internal class HistoryRows(
    private val list: LazyListScope,
    private val original: BringIntoViewSpec,
    private val paging: Modifier,
) {
    fun item(key: Any, content: @Composable LazyItemScope.() -> Unit) {
        list.item(key) {
            val scope = this
            CompositionLocalProvider(LocalBringIntoViewSpec provides original) {
                Column(paging) { scope.content() }
            }
        }
    }

    fun <T> items(items: List<T>, key: (T) -> Any, content: @Composable LazyItemScope.(T) -> Unit) {
        list.items(items, key = key) { row ->
            val scope = this
            CompositionLocalProvider(LocalBringIntoViewSpec provides original) {
                Column(paging) { scope.content(row) }
            }
        }
    }
}

/**
 * LazyColumn sees a taller viewport to paint the backdrop. Keyboard focus and paging must use only
 * the unobscured height, even when the controls grow. [extra] is the height hidden by all the
 * floating controls, [top] the part hidden at the top.
 */
@Composable
internal fun rememberUnobscured(original: BringIntoViewSpec, extra: Int, top: Int) =
    remember(original, extra, top) {
        if (extra == 0) original
        else
            object : BringIntoViewSpec {
                override fun calculateScrollDistance(
                    offset: Float,
                    size: Float,
                    containerSize: Float,
                ): Float =
                    original.calculateScrollDistance(
                        offset - top,
                        size,
                        (containerSize - extra).coerceAtLeast(0f),
                    )
            }
    }

@Composable
internal fun ConversationHistory(
    modifier: Modifier,
    state: LazyListState,
    gesture: HistoryFollowGesture,
    overlap: Dp,
    bottomSpacing: Dp,
    header: Dp = 0.dp,
    readableTopInRoot: Int = 0,
    alignment: Alignment.Vertical = Alignment.Top,
    rows: HistoryRows.() -> Unit,
) {
    val original = LocalBringIntoViewSpec.current
    val top = with(LocalDensity.current) { header.roundToPx() }
    val extra = with(LocalDensity.current) { overlap.roundToPx() } + top
    val relocation = rememberUnobscured(original, extra, top)
    // Bubble from each row so an embedded editor or scrollable gets the key first.
    val paging = Modifier.onKeyEvent { event ->
        if (extra == 0 || event.type != KeyEventType.KeyDown || event.isCtrlPressed)
            return@onKeyEvent false
        val page = (state.layoutInfo.viewportSize.height - extra).coerceAtLeast(0).toFloat()
        when (event.key) {
            Key.PageDown -> gesture.semanticScrollBy(page)
            Key.PageUp -> gesture.semanticScrollBy(-page)
            else -> false
        }
    }
    CompositionLocalProvider(
        LocalBringIntoViewSpec provides relocation,
        LocalHistoryTopInRoot provides if (top > 0) readableTopInRoot else 0,
    ) {
        LazyColumn(
            modifier
                .underControls(extra, top)
                .headerBackdrop(top, MaterialTheme.colorScheme.background, state),
            state = state,
            overscrollEffect = rememberHistoryOverscroll(),
            contentPadding =
                PaddingValues(
                    start = 16.dp,
                    top = header + 16.dp,
                    end = 16.dp,
                    bottom = overlap + bottomSpacing,
                ),
            verticalArrangement = Arrangement.spacedBy(12.dp, alignment),
        ) {
            HistoryRows(this, original, paging).rows()
        }
    }
}

/** Rows passing under floating controls blur and fade progressively towards the top. */
internal fun Modifier.headerBackdrop(
    top: Int,
    background: Color,
    state: ScrollableState,
): Modifier {
    if (top == 0) return this

    return drawWithCache {
        val strip = Size(size.width, top.toFloat())
        val fade =
            Brush.verticalGradient(
                0.3f to background,
                0.65f to background.copy(alpha = .8f),
                1f to Color.Transparent,
                // The brush otherwise spans the full list, even when drawing a shorter rect.
                endY = strip.height,
            )
        val history = obtainGraphicsLayer()
        val backdrop = obtainGraphicsLayer()
        val radius = 4.dp.toPx()
        backdrop.clip = true
        backdrop.renderEffect = BlurEffect(radius, radius, TileMode.Clamp)
        val bounds = Rect(Offset.Zero, strip)
        val paint = Paint()

        onDrawWithContent {
            if (!state.canScrollBackward) {
                drawContent()
                return@onDrawWithContent
            }

            if (
                Build.VERSION.SDK_INT < 31 || !drawContext.canvas.nativeCanvas.isHardwareAccelerated
            ) {
                drawContent()
                drawRect(fade, size = strip)
                return@onDrawWithContent
            }

            // Replay the list's drawing commands, limiting the blur to the covered rows.
            history.record { this@onDrawWithContent.drawContent() }
            drawLayer(history)
            backdrop.record(IntSize(size.width.toInt(), top)) {
                drawRect(background)
                drawLayer(history)
                drawRect(background, alpha = .3f)
            }
            drawContext.canvas.withSaveLayer(bounds, paint) {
                drawLayer(backdrop)
                drawRect(fade, size = strip, blendMode = BlendMode.DstIn)
            }
        }
    }
}

/**
 * Let the list paint directly behind the field. Matching content padding keeps the last line above
 * the controls, and the extra space is excluded from hit testing.
 */
private fun Modifier.underControls(extra: Int, top: Int): Modifier {
    if (extra == 0) return this
    return layout { measurable, constraints ->
            val history = measurable.measure(constraints.offset(vertical = extra))
            layout(history.width, history.height - extra) { history.place(0, -top) }
        }
        .pointerInput(extra, top) {
            awaitEachGesture {
                val down =
                    awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                if (down.position.y < top || down.position.y >= size.height - extra + top) {
                    down.consume()
                    do {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        event.changes.forEach { it.consume() }
                    } while (event.changes.any { it.pressed })
                }
            }
        }
}

/** Keep the press target in place while the reader is touching a link or a file. */
@Composable
internal fun Modifier.onReadingTap(
    /** Leaves out the taps that a control answers: choosing something keeps the field in use. */
    besideControls: Boolean = false,
    close: (() -> Unit)?,
): Modifier {
    val action = rememberUpdatedState(close)
    return pointerInput(besideControls) {
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            if (waitForUpOrCancellation(PointerEventPass.Initial) == null) return@awaitEachGesture

            // The same release, once the controls below have seen it.
            val answered =
                besideControls &&
                    awaitPointerEvent(PointerEventPass.Final).changes.any { it.isConsumed }
            if (!answered) action.value?.invoke()
        }
    }
}
