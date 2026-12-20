@file:OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)

package build.cairn.app.ui

import android.os.Build
import androidx.compose.foundation.gestures.BringIntoViewSpec
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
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
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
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

@Composable
internal fun ConversationHistory(
    modifier: Modifier,
    state: LazyListState,
    gesture: HistoryFollowGesture,
    overlap: Dp,
    bottomSpacing: Dp,
    rows: HistoryRows.() -> Unit,
) {
    val original = LocalBringIntoViewSpec.current
    val extra = with(LocalDensity.current) { overlap.roundToPx() }
    // LazyColumn sees a taller viewport to paint the backdrop. Keyboard focus and paging
    // must use only the unobscured height, even when the controls grow.
    val relocation =
        remember(original, extra) {
            if (extra == 0) original
            else
                object : BringIntoViewSpec {
                    override fun calculateScrollDistance(
                        offset: Float,
                        size: Float,
                        containerSize: Float,
                    ): Float =
                        original.calculateScrollDistance(
                            offset,
                            size,
                            (containerSize - extra).coerceAtLeast(0f),
                        )
                }
        }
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
    CompositionLocalProvider(LocalBringIntoViewSpec provides relocation) {
        LazyColumn(
            modifier.underComposer(overlap),
            state = state,
            overscrollEffect = rememberHistoryOverscroll(),
            contentPadding =
                PaddingValues(
                    start = 16.dp,
                    top = 16.dp,
                    end = 16.dp,
                    bottom = overlap + bottomSpacing,
                ),
            verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.Top),
        ) {
            HistoryRows(this, original, paging).rows()
        }
    }
}

/**
 * The history keeps its original hit area and scroll range. Extra list padding lets the last line
 * settle clear of the capsule. Only the strip under it needs a second draw. Older Android versions
 * keep the normal opaque reading surface.
 */
@Composable
private fun Modifier.underComposer(overlap: Dp): Modifier {
    if (overlap == 0.dp || Build.VERSION.SDK_INT < 31) return this
    val extended = layout { measurable, constraints ->
        val extra = overlap.roundToPx()
        val history = measurable.measure(constraints.offset(vertical = extra))
        layout(history.width, history.height - extra) { history.place(0, 0) }
    }
    val content = rememberGraphicsLayer()
    val backdrop = rememberGraphicsLayer()
    val density = LocalDensity.current
    val radius = with(density) { 12.dp.toPx() }
    // Clamping would repeat the last line of text across the navigation bar.
    val blur = remember(radius) { BlurEffect(radius, radius, TileMode.Decal) }
    val background = MaterialTheme.colorScheme.background
    val fadeHeight = with(density) { 8.dp.toPx() }
    val fade =
        remember(background, fadeHeight) {
            Brush.verticalGradient(
                listOf(background.copy(alpha = 0f), background),
                endY = fadeHeight,
            )
        }
    // The blurred strip is paint only. Do not send touches in gaps around the
    // controls to links or actions in the extended list.
    return extended
        .pointerInput(overlap) {
            awaitEachGesture {
                val down =
                    awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                if (down.position.y >= size.height - overlap.roundToPx()) {
                    down.consume()
                    do {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        event.changes.forEach { it.consume() }
                    } while (event.changes.any { it.pressed })
                }
            }
        }
        .drawWithContent {
            val strip = overlap.roundToPx()
            val top = size.height - strip
            content.record { this@drawWithContent.drawContent() }
            // Soften the transition in the gap above the field rather than cutting a text line.
            clipRect(bottom = top + fadeHeight) { drawLayer(content) }
            backdrop.renderEffect = blur
            backdrop.alpha = 0.8f
            backdrop.record(size = IntSize(size.width.toInt(), strip)) {
                translate(top = -top) { drawLayer(content) }
            }
            clipRect(top = top) {
                translate(top = top) {
                    drawRect(fade, size = Size(size.width, fadeHeight))
                    drawLayer(backdrop)
                }
            }
        }
}

/** Keep the press target in place while the reader is touching a link or a file. */
@Composable
internal fun Modifier.onReadingTap(close: (() -> Unit)?): Modifier {
    val action = rememberUpdatedState(close)
    return pointerInput(Unit) {
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            if (waitForUpOrCancellation(PointerEventPass.Initial) != null) action.value?.invoke()
        }
    }
}
