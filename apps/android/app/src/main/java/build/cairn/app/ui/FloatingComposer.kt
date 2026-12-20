package build.cairn.app.ui

import android.os.Build
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.offset

/**
 * The history keeps its original hit area and scroll range. Extra list padding lets the last line
 * settle clear of the capsule. Only the strip under it needs a second draw. Older Android versions
 * keep the normal opaque reading surface.
 */
@Composable
internal fun Modifier.underComposer(overlap: Dp): Modifier {
    if (overlap == 0.dp) return this
    val extended = layout { measurable, constraints ->
        val extra = overlap.roundToPx()
        val history = measurable.measure(constraints.offset(vertical = extra))
        layout(history.width, history.height - extra) { history.place(0, 0) }
    }
    if (Build.VERSION.SDK_INT < 31)
        return extended.drawWithContent {
            clipRect(bottom = size.height - overlap.toPx()) { this@drawWithContent.drawContent() }
        }

    val content = rememberGraphicsLayer()
    val backdrop = rememberGraphicsLayer()
    val radius = with(androidx.compose.ui.platform.LocalDensity.current) { 12.dp.toPx() }
    val blur =
        androidx.compose.runtime.remember(radius) { BlurEffect(radius, radius, TileMode.Clamp) }
    return extended.drawWithContent {
        val strip = overlap.roundToPx()
        val top = size.height - strip
        content.record { this@drawWithContent.drawContent() }
        clipRect(bottom = top) { drawLayer(content) }
        backdrop.renderEffect = blur
        backdrop.record(size = IntSize(size.width.toInt(), strip)) {
            translate(top = -top) { drawLayer(content) }
        }
        clipRect(top = top) { translate(top = top) { drawLayer(backdrop) } }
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
