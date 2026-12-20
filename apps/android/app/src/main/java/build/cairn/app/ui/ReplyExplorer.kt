@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.animation.ValueAnimator
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.*
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import kotlin.math.abs
import kotlinx.coroutines.delay
import kotlinx.serialization.json.*

/**
 * Horizontal left edge of a pin's label chip on the map canvas: centered under [tipX], clamped
 * inside the canvas (leaving room for the 4 dp selection halo) while the pin is on screen.
 */
internal fun pinChipLeft(tipX: Float, chipWidth: Float, canvasWidth: Float, unit: Float): Float {
    val centered = tipX - chipWidth / 2f
    if (tipX < -24 * unit || tipX > canvasWidth + 24 * unit) return centered
    val margin = 5 * unit
    val maxLeft = (canvasWidth - chipWidth - margin).coerceAtLeast(margin)
    return centered.coerceIn(margin, maxLeft)
}

/**
 * Where marks land on screen, for hit tests: one normalised unit across and down at zoom 1, one dp,
 * in pixels, and the size (and optional relative left offset) of each pin's label chip. Points and
 * lines keep their size on screen while the map zooms, so their touch areas are measured in pixels.
 */
internal class MarkFrame(
    val width: Float,
    val height: Float,
    val unit: Float,
    val chips: Map<String, Size> = emptyMap(),
    val chipLefts: Map<String, Float> = emptyMap(),
)

internal class ExplorerMark(mark: JsonObject) {
    val id = mark.string("id")
    val kind = mark.string("shape")
    val color = mark.number("color")!!.toInt()
    val count = mark.number("count")?.toInt() ?: 1
    val coordinates = mark.elements("xy").map { it.jsonPrimitive.float }

    /**
     * How far, in pixels, a tap at [p] lands from what is drawn for this mark, or null when it
     * misses. A point is its pin, standing above the coordinate, and its label chip below. A region
     * scores [AREA], behind any point or path it contains, as on the web where those are drawn on
     * top.
     */
    fun hit(p: Offset, zoom: Float, frame: MarkFrame): Float? {
        val x = coordinates[0]
        val y = coordinates[1]
        if (kind == "bar") {
            if (p.y !in y..y + coordinates[3]) return null
            val tapX = p.x * frame.width * zoom
            val left = x * frame.width * zoom
            val drawnWidth = (coordinates[2] * frame.width * zoom).coerceAtLeast(3 * frame.unit)
            val slop = 8 * frame.unit
            if (tapX in left - slop..left + drawnWidth + slop)
                return maxOf(0f, left - tapX, tapX - (left + drawnWidth))
            return null
        }
        fun screen(at: Offset) = Offset(at.x * frame.width * zoom, at.y * frame.height * zoom)
        val tap = screen(p)
        val unit = frame.unit
        if (kind == "point") {
            // Relative to the pin's tip; the drawing is in `ExplorerMap`.
            val d = tap - screen(Offset(x, y))
            val head = (d - Offset(0f, -19 * unit)).getDistance() - 10 * unit
            // The body narrows from the head's width to the tip.
            val along = (-d.y / (19 * unit)).coerceIn(0f, 1f)
            val body =
                if (d.y in -19 * unit..0f) abs(d.x) - 10 * unit * along
                else Offset(d.x, d.y.coerceIn(-19 * unit, 0f) - d.y).getDistance()
            val chip = frame.chips[id] ?: Size(0f, 0f)
            val top = 6 * unit
            val chipLeft = frame.chipLefts[id] ?: (-chip.width / 2f)
            val label =
                if (chip.width <= 0f) Float.MAX_VALUE
                else
                    Offset(
                            maxOf(chipLeft - d.x, d.x - (chipLeft + chip.width), 0f),
                            maxOf(top - d.y, d.y - top - chip.height, 0f),
                        )
                        .getDistance()
            return minOf(head, body, label).coerceAtLeast(0f).takeIf { it <= SLOP * unit }
        }

        var nearest: Float? = null
        var inside = false
        val region = kind == "region"
        val end = if (region) coordinates.size else coordinates.size - 2
        for (i in 0 until end step 2) {
            val j = (i + 2) % coordinates.size
            val a = Offset(coordinates[i], coordinates[i + 1])
            val b = Offset(coordinates[j], coordinates[j + 1])
            val start = screen(a)
            val segment = screen(b) - start
            val square = segment.getDistanceSquared()
            if (square > 0) {
                val t = ((tap.x - start.x) * segment.x + (tap.y - start.y) * segment.y) / square
                val distance = (tap - start - segment * t.coerceIn(0f, 1f)).getDistance()
                if (distance < LINE * unit) nearest = minOf(nearest ?: distance, distance)
            }
            if (
                region &&
                    (a.y > p.y) != (b.y > p.y) &&
                    p.x < a.x + (b.x - a.x) * (p.y - a.y) / (b.y - a.y)
            )
                inside = !inside
        }
        if (region) return if (inside || nearest != null) AREA else null
        return nearest
    }

    private companion object {
        /** Beyond any point or path, so those win over the region that holds them. */
        const val AREA = Float.MAX_VALUE

        /** The touch margin around a pin and its label, and around a line, in dp. */
        const val SLOP = 8f
        const val LINE = 10f
    }
}

/**
 * A measured distance for the pill, written the French way: whole kilometres from 100 km, one
 * decimal below (12,3). The selection's caption keeps the program's own figure.
 */
internal fun explorerDistance(km: Double): String =
    if (km >= 100) Math.round(km).toString()
    else (Math.round(km * 10) / 10.0).toString().removeSuffix(".0").replace('.', ',')

/** The nearest mark under a tap; among equals, the one drawn last (on top). */
internal fun nearestMark(
    marks: List<ExplorerMark>,
    p: Offset,
    zoom: Float,
    frame: MarkFrame,
): ExplorerMark? =
    marks
        .asReversed()
        .mapNotNull { mark -> mark.hit(p, zoom, frame)?.let { mark to it } }
        .minByOrNull { it.second }
        ?.first

/** The map's decorative water and land; deterministic, never data. */
private fun DrawScope.drawMapBackground(dark: Boolean) {
    if (size.width <= 0f || size.height <= 0f) return
    val water = if (dark) Color(0xFF172A3B) else Color(0xFFDCEBF5)
    val land = if (dark) Color(0xFF1D3328) else Color(0xFFE7F2EA)
    drawRect(water)
    // Soft ellipses, as the web's radial gradients: centre and radii in fractions of the frame.
    for ((cx, cy, rx, ry) in
        listOf(
            listOf(0.27f, 0.36f, 0.34f, 0.44f),
            listOf(0.74f, 0.68f, 0.28f, 0.34f),
            listOf(0.88f, 0.16f, 0.14f, 0.16f),
        )) {
        val center = Offset(cx * size.width, cy * size.height)
        val radius = rx * size.width
        scale(1f, ry * size.height / radius, center) {
            drawCircle(
                Brush.radialGradient(
                    0f to land,
                    0.76f to land,
                    1f to land.copy(alpha = 0f),
                    center = center,
                    radius = radius,
                ),
                radius,
                center,
            )
        }
    }
}

/**
 * A teardrop pin, 24 × 32 units with its tip at (12, 31), as the web's SVG. Built on demand: a
 * top-level Path would load Android graphics with this file, which plain JVM tests cannot.
 */
private fun pinPath() =
    Path().apply {
        moveTo(12f, 31f)
        cubicTo(12f, 31f, 22f, 19.6f, 22f, 12f)
        arcTo(Rect(2f, 2f, 22f, 22f), 0f, -180f, false)
        cubicTo(2f, 19.6f, 12f, 31f, 12f, 31f)
        close()
    }

@Composable
private fun ExplorerMap(
    marks: List<ExplorerMark>,
    labels: Map<String, String>,
    focus: String,
    zoom: Float,
    origin: Offset,
    enabled: Boolean,
    pan: (Float, Float) -> Unit,
    select: (String) -> Unit,
) {
    val palette = replyPalette()
    val measurer = rememberTextMeasurer()
    val pin = remember { pinPath() }
    val labelStyle =
        TextStyle(color = palette.ink, fontSize = 11.5.sp, fontWeight = FontWeight.Bold)
    val countStyle = TextStyle(fontSize = 10.sp, fontWeight = FontWeight.ExtraBold)
    val motion = replyMotion()
    val grow by
        animateFloatAsState(
            if (focus.isEmpty()) 0f else 1f,
            replySpec(motion, 200),
            label = "pin",
        )
    val currentPan by rememberUpdatedState(pan)
    val choose by rememberUpdatedState(select)
    val start by rememberUpdatedState(origin)
    // The 2:1 projection sits inside margins so pins and their labels stay on the canvas.
    val side = 36.dp
    val top = 34.dp
    val bottom = 26.dp
    fun Density.inner(width: Float): Size {
        val innerWidth = (width - 2 * side.toPx()).coerceAtLeast(1f)
        return Size(innerWidth, innerWidth / 2)
    }
    fun label(id: String, unit: Float) =
        measurer.measure(
            labels[id].orEmpty(),
            labelStyle,
            overflow = TextOverflow.Ellipsis,
            maxLines = 1,
            constraints = Constraints(maxWidth = (144 * unit).toInt()),
        )
    fun chip(text: IntSize, unit: Float) = Size(text.width + 14 * unit, text.height + 2 * unit)
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        Canvas(
            Modifier.fillMaxWidth()
                .height((maxWidth - side * 2).coerceAtLeast(1.dp) / 2 + top + bottom)
                .clip(ReplyCardShape)
                .pointerInput(marks, labels, focus, zoom, enabled) {
                    if (enabled)
                        detectTapGestures { point ->
                            val area = inner(size.width.toFloat())
                            val unit = 1.dp.toPx()
                            val p =
                                start +
                                    Offset(
                                        (point.x - side.toPx()) / area.width,
                                        (point.y - top.toPx()) / area.height,
                                    ) / zoom
                            // Pins are hit where they are drawn, the selected one on top.
                            val canvasWidth = size.width.toFloat()
                            val pointMarks = marks.filter { it.kind == "point" }
                            val chips = pointMarks.associate {
                                it.id to chip(label(it.id, unit).size, unit)
                            }
                            val chipLefts = pointMarks.associate { mark ->
                                val tipX =
                                    side.toPx() +
                                        (mark.coordinates[0] - start.x) * area.width * zoom
                                val chipSize = chips.getValue(mark.id)
                                mark.id to
                                    (pinChipLeft(tipX, chipSize.width, canvasWidth, unit) - tipX)
                            }
                            val frame = MarkFrame(area.width, area.height, unit, chips, chipLefts)
                            val order = marks.sortedBy { it.kind == "point" && it.id == focus }
                            nearestMark(order, p, zoom, frame)?.let { choose(it.id) }
                        }
                }
                .pointerInput(zoom, enabled) {
                    if (enabled && zoom > 1)
                        detectDragGestures { _, delta ->
                            val area = inner(size.width.toFloat())
                            currentPan(-delta.x / area.width / zoom, -delta.y / area.height / zoom)
                        }
                }
        ) {
            drawMapBackground(palette.dark)
            val area = inner(size.width)
            val unit = 1.dp.toPx()
            fun project(x: Float, y: Float) =
                Offset(side.toPx(), top.toPx()) +
                    Offset((x - origin.x) * area.width, (y - origin.y) * area.height) * zoom
            fun outline(mark: ExplorerMark) =
                Path().apply {
                    val xy = mark.coordinates
                    val first = project(xy[0], xy[1])
                    moveTo(first.x, first.y)
                    for (i in 2 until xy.size step 2) {
                        val p = project(xy[i], xy[i + 1])
                        lineTo(p.x, p.y)
                    }
                    if (mark.kind == "region") close()
                }

            // Regions under paths under pins, like the web's SVG and its HTML pins.
            // Selection halos are opaque: the light halo keeps 3:1 against the map only at full
            // strength. Strokes are in dp so paths and halos stay legible on compact widths.
            for (mark in marks.filter { it.kind == "region" }) {
                val color = palette.seriesColor(mark.color)
                val path = outline(mark)
                if (mark.id == focus)
                    drawPath(path, palette.halo, style = Stroke(7 * unit, join = StrokeJoin.Round))
                drawPath(path, color.copy(alpha = 0.24f))
                drawPath(path, color, style = Stroke(2.5f * unit, join = StrokeJoin.Round))
            }
            for (mark in marks.filter { it.kind == "path" }) {
                val color = palette.seriesColor(mark.color)
                val path = outline(mark)
                if (mark.id == focus) {
                    drawPath(
                        path,
                        palette.halo,
                        style = Stroke(9 * unit, cap = StrokeCap.Round, join = StrokeJoin.Round),
                    )
                    // A surface gap keeps the dashed path readable inside its halo, as on the web.
                    drawPath(
                        path,
                        palette.surface,
                        style = Stroke(5 * unit, cap = StrokeCap.Round, join = StrokeJoin.Round),
                    )
                }
                drawPath(
                    path,
                    color,
                    style =
                        Stroke(
                            3.5f * unit,
                            cap = StrokeCap.Round,
                            join = StrokeJoin.Round,
                            pathEffect =
                                PathEffect.dashPathEffect(floatArrayOf(9 * unit, 7 * unit)),
                        ),
                )
            }
            // The selected pin comes last so its body and label sit above its neighbours.
            val pins = marks.filter { it.kind == "point" }.sortedBy { it.id == focus }
            for (mark in pins) {
                val tip = project(mark.coordinates[0], mark.coordinates[1])
                val selected = mark.id == focus
                val color = palette.seriesColor(mark.color)
                val size = if (selected) 1f + 0.2f * grow else 1f
                if (selected)
                    drawOval(
                        palette.halo.copy(alpha = 0.55f),
                        Offset(tip.x - 11 * unit, tip.y - 6 * unit),
                        Size(22 * unit, 12 * unit),
                    )
                withTransform({
                    translate(tip.x, tip.y)
                    scale(unit * size, unit * size, Offset.Zero)
                }) {
                    // The drop shadow, then the pin outlined in white, its tip on the point.
                    translate(-12f, -29.5f) { drawPath(pin, Color.Black.copy(alpha = 0.18f)) }
                    translate(-12f, -31f) {
                        drawPath(pin, color)
                        drawPath(pin, Color.White, style = Stroke(2f))
                    }
                }
                val bulb = Offset(tip.x, tip.y - 19 * unit * size)
                if (mark.count <= 1) drawCircle(Color.White, 4 * unit * size, bulb)
                else {
                    val count =
                        measurer.measure(
                            mark.count.toString(),
                            countStyle.copy(color = palette.onSeriesColor(mark.color)),
                        )
                    drawText(
                        count,
                        topLeft =
                            Offset(bulb.x - count.size.width / 2f, bulb.y - count.size.height / 2f),
                    )
                }
            }
            // Labels follow every pin body, so no pin covers a neighbour's label, as on the web.
            for (mark in pins) {
                val tip = project(mark.coordinates[0], mark.coordinates[1])
                val selected = mark.id == focus
                val label = label(mark.id, unit)
                val chip = chip(label.size, unit)
                val left = pinChipLeft(tip.x, chip.width, size.width, unit)
                val corner = Offset(left, tip.y + 6 * unit)
                if (selected)
                    drawRoundRect(
                        palette.halo,
                        corner - Offset(4 * unit, 4 * unit),
                        Size(chip.width + 8 * unit, chip.height + 8 * unit),
                        CornerRadius(11 * unit),
                    )
                else
                    drawRoundRect(
                        Color.Black.copy(alpha = if (palette.dark) 0.4f else 0.12f),
                        corner + Offset(0f, 2 * unit),
                        chip,
                        CornerRadius(8 * unit),
                    )
                drawRoundRect(palette.surface, corner, chip, CornerRadius(8 * unit))
                drawText(label, topLeft = corner + Offset(7 * unit, unit))
            }
        }
    }
}

/** One trace row: its label, its spans' marks and the shared vertical band they occupy. */
private class TraceLane(val label: String, val level: Int, val marks: List<ExplorerMark>)

@Composable
private fun ExplorerTrace(
    marks: List<ExplorerMark>,
    entries: Map<String, JsonObject>,
    view: JsonObject,
    focus: String,
    zoom: Float,
    origin: Offset,
    enabled: Boolean,
    pan: (Float, Float) -> Unit,
    select: (String) -> Unit,
) {
    val palette = replyPalette()
    val measurer = rememberTextMeasurer()
    val mode = view.string("mode")
    val flame = mode == "flame"
    val lanes =
        remember(marks, entries) {
            marks
                .groupBy { it.coordinates[1] }
                .toSortedMap()
                .values
                .map { row ->
                    val first = entries[row.first().id]
                    TraceLane(
                        first?.string("label").orEmpty(),
                        first?.number("level")?.toInt() ?: 0,
                        row,
                    )
                }
        }
    val laneHeight = 28.dp
    val gap = 6.dp
    val labelStyle = TextStyle(color = palette.ink, fontSize = 13.sp)
    val barStyle = TextStyle(fontSize = 11.sp, fontWeight = FontWeight.Bold)
    val currentPan by rememberUpdatedState(pan)
    val choose by rememberUpdatedState(select)
    val start by rememberUpdatedState(origin)
    val height = laneHeight * lanes.size + gap * (lanes.size - 1).coerceAtLeast(0)
    fun Density.track(width: Float) =
        if (flame) 0f to width else (width * 0.32f + 8.dp.toPx()) to width * 0.68f - 8.dp.toPx()

    Canvas(
        Modifier.fillMaxWidth()
            .height(height)
            .pointerInput(lanes, zoom, enabled, flame) {
                if (enabled)
                    detectTapGestures { point ->
                        val step = (laneHeight + gap).toPx()
                        val lane =
                            lanes.getOrNull((point.y / step).toInt()) ?: return@detectTapGestures
                        val (left, width) = track(size.width.toFloat())
                        // Ignore taps in the label column so clipped offscreen bars are not hit.
                        if (!flame && point.x < left - 8.dp.toPx()) return@detectTapGestures
                        if (width <= 0f) return@detectTapGestures
                        val x = start.x + (point.x - left) / width / zoom
                        val xy = lane.marks.first().coordinates
                        val frame = MarkFrame(width, step, 1.dp.toPx())
                        nearestMark(lane.marks, Offset(x, xy[1] + xy[3] / 2), zoom, frame)?.let {
                            choose(it.id)
                        }
                    }
            }
            .pointerInput(zoom, enabled, flame) {
                if (enabled && zoom > 1)
                    detectDragGestures { _, delta ->
                        val (_, width) = track(size.width.toFloat())
                        if (width <= 0f) return@detectDragGestures
                        currentPan(-delta.x / width / zoom, 0f)
                    }
            }
    ) {
        val (left, width) = track(size.width)
        val lane = laneHeight.toPx()
        val unit = 1.dp.toPx()
        lanes.forEachIndexed { row, item ->
            val top = row * (lane + gap.toPx())
            if (!flame) {
                val indent = item.level * 9 * unit
                val label =
                    measurer.measure(
                        (if (item.level > 0) "↳ " else "") + item.label,
                        labelStyle.copy(
                            color = if (item.level > 0) palette.muted else palette.ink,
                            fontWeight =
                                if (item.level > 0) FontWeight.Normal else FontWeight.SemiBold,
                        ),
                        overflow = TextOverflow.Ellipsis,
                        maxLines = 1,
                        constraints =
                            Constraints(
                                maxWidth = (left - 8 * unit - indent).toInt().coerceAtLeast(1)
                            ),
                    )
                drawText(label, topLeft = Offset(indent, top + (lane - label.size.height) / 2))
            }
            drawRoundRect(
                palette.surface,
                Offset(left, top),
                Size(width, lane),
                CornerRadius(9 * unit),
            )
            for (mark in item.marks) {
                val entry = entries[mark.id] ?: continue
                val xy = mark.coordinates
                val x = left + (xy[0] - origin.x) * zoom * width
                // Neighbouring flame spans keep a hairline gap between them.
                val w =
                    (xy[2] * zoom * width -
                            if (flame && xy[2] * zoom * width > 8 * unit) 2 * unit else 0f)
                        .coerceAtLeast(3 * unit)
                val selected = mark.id == focus
                val corner = CornerRadius(6 * unit)
                val barTop = top + 4 * unit
                val barSize = Size(w, lane - 8 * unit)
                val text =
                    when (mode) {
                        "flame" -> entry.string("label")
                        "resources" -> "${entry.string("resource")} ${view.string("resourceUnit")}"
                        else -> "${entry.string("duration")} ms"
                    }
                clipRect(left, top - 4 * unit, left + width, top + lane + 4 * unit) {
                    if (selected)
                        drawRoundRect(
                            palette.halo,
                            Offset(x - 3 * unit, barTop - 3 * unit),
                            Size(w + 6 * unit, barSize.height + 6 * unit),
                            CornerRadius(9 * unit),
                        )
                    drawRoundRect(
                        palette.seriesColor(mark.color),
                        Offset(x, barTop),
                        barSize,
                        corner,
                    )
                }
                val visibleLeft = x.coerceAtLeast(left)
                val visibleRight = (x + w).coerceAtMost(left + width)
                val visibleWidth = (visibleRight - visibleLeft).coerceAtLeast(0f)
                val measured = measurer.measure(text, barStyle, maxLines = 1)
                val inside = measured.size.width + 14 * unit <= visibleWidth
                val onScreen = x + w > left && x < left + width
                if (inside || (!flame && onScreen)) {
                    val shown =
                        measurer.measure(
                            text,
                            barStyle.copy(
                                color =
                                    if (inside) palette.onSeriesColor(mark.color)
                                    else palette.muted,
                                fontWeight = if (inside) FontWeight.Bold else FontWeight.SemiBold,
                            ),
                            maxLines = 1,
                        )
                    val rightSpace = left + width - (x + w)
                    val leftSpace = x - left
                    val textX =
                        when {
                            inside -> visibleLeft + 7 * unit
                            rightSpace >= shown.size.width + 8 * unit || rightSpace >= leftSpace ->
                                x + w + 6 * unit
                            else -> x - 6 * unit - shown.size.width
                        }
                    clipRect(left, top, left + width, top + lane) {
                        drawText(
                            shown,
                            topLeft = Offset(textX, top + (lane - shown.size.height) / 2),
                        )
                    }
                }
            }
        }
    }
}

/** The machine's states in a wrapping flow joined by dashed arrows; the current one glows. */
@Composable
private fun ExplorerMachine(entries: List<JsonObject>, current: String) {
    val palette = replyPalette()
    val motion = replyMotion()
    val ring =
        if (motion) {
            val transition = rememberInfiniteTransition("state")
            transition.animateFloat(
                0f,
                1f,
                infiniteRepeatable(tween(900, easing = FastOutSlowInEasing), RepeatMode.Reverse),
                "pulse",
            )
        } else null
    FlowRow(
        Modifier.fillMaxWidth().padding(vertical = 8.dp, horizontal = 4.dp).clearAndSetSemantics {},
        verticalArrangement = Arrangement.spacedBy(14.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        entries.forEachIndexed { i, item ->
            if (i > 0) {
                val line = palette.muted
                Canvas(Modifier.padding(start = 8.dp, end = 10.dp).width(36.dp).height(12.dp)) {
                    val y = size.height / 2
                    val head = 6.dp.toPx()
                    drawLine(
                        line,
                        Offset(0f, y),
                        Offset(size.width - head, y),
                        strokeWidth = 2.dp.toPx(),
                        pathEffect =
                            PathEffect.dashPathEffect(floatArrayOf(6.dp.toPx(), 5.dp.toPx())),
                    )
                    drawPath(
                        Path().apply {
                            moveTo(size.width, y)
                            lineTo(size.width - head, y - head / 1.4f)
                            lineTo(size.width - head, y + head / 1.4f)
                            close()
                        },
                        line,
                    )
                }
            }
            val active = item.string("id") == current
            val shape = RoundedCornerShape(16.dp)
            Text(
                (if (active) "🟠 " else "") + item.string("label"),
                Modifier.then(
                        if (active)
                            Modifier.drawBehind {
                                val pulse = ring?.value ?: 0f
                                val spread = (6 + 4 * pulse).dp.toPx()
                                drawRoundRect(
                                    palette.halo.copy(alpha = 0.22f - 0.14f * pulse),
                                    Offset(-spread, -spread),
                                    Size(size.width + spread * 2, size.height + spread * 2),
                                    CornerRadius(16.dp.toPx() + spread),
                                )
                            }
                        else Modifier
                    )
                    .background(if (active) palette.sun.background else palette.surface, shape)
                    .border(2.dp, if (active) palette.halo else palette.line, shape)
                    .padding(horizontal = 14.dp, vertical = 9.dp),
                color = if (active) palette.sun.ink else palette.ink,
                style = replyHeading(14).copy(fontWeight = FontWeight.ExtraBold),
            )
        }
    }
}

/**
 * A round zoom level that keeps its visible text as its name: a radio button among the levels, a
 * single choice like the web's pressed button.
 */
@Composable
private fun ExplorerZoom(text: String, selected: Boolean, enabled: Boolean, onClick: () -> Unit) {
    val palette = replyPalette()
    Box(
        Modifier.minimumInteractiveComponentSize()
            .clip(CircleShape)
            .selectable(selected, enabled, Role.RadioButton, onClick = onClick)
            .graphicsLayer { alpha = if (enabled) 1f else 0.45f },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(44.dp)
                .clip(CircleShape)
                .background(if (selected) palette.sky.background else palette.surface)
                .border(
                    1.dp,
                    if (selected) palette.sky.ink.copy(alpha = 0.45f) else palette.line,
                    CircleShape,
                ),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text,
                color = if (selected) palette.sky.ink else palette.ink,
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
            )
        }
    }
}

@Composable
internal fun ReplyExplorer(node: JsonObject, state: ReplyState, enabled: Boolean) {
    val palette = replyPalette()
    val id = node.string("id")
    val kind = node.string("kind")
    val view = node.getValue("explorer").jsonObject
    val entries = view.items("entries")
    val byId = remember(entries) { entries.associateBy { it.string("id") } }
    val focus = view.string("focus")
    val cursor = entries.indexOfFirst { it.string("id") == focus }
    val active = entries[cursor]
    val machine = kind == "machine"
    val marks = remember(view) { view.items("marks").map(::ExplorerMark) }
    val steps =
        if (machine) active.elements("next").map { it.jsonPrimitive.content }
        else listOfNotNull(entries.getOrNull(cursor + 1)?.string("id"))
    val zoom = view.number("zoom")!!.toFloat()
    val interval = view.number("interval")!!.toLong()
    var origin by
        remember(state, focus, zoom, view.string("mode")) {
            val coords = marks.find { it.id == focus }?.coordinates
            val middle = 0.5f / zoom
            fun start(i: Int) = ((coords?.get(i) ?: 0.5f) - middle).coerceIn(0f, 1f - 1f / zoom)
            mutableStateOf(Offset(start(0), start(1)))
        }
    fun pan(dx: Float, dy: Float) {
        val bound = 1f - 1f / zoom
        origin = Offset((origin.x + dx).coerceIn(0f, bound), (origin.y + dy).coerceIn(0f, bound))
    }

    var ticks by remember(state, enabled, entries, interval) { mutableIntStateOf(0) }
    var visible by remember { mutableStateOf(false) }
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val resumed = lifecycle.isAtLeast(Lifecycle.State.RESUMED)
    val animate = replyMotion()
    val mayPlay = enabled && animate && resumed && visible && steps.isNotEmpty()
    fun play() {
        ticks = if (ticks > 0 || !mayPlay) 0 else minOf(60, (120000 / interval).toInt())
    }

    fun change(key: String, value: JsonElement?, automatic: Boolean = false) {
        if (!enabled) return
        if (!automatic) ticks = 0
        val current = state.edits()[id] as? JsonObject ?: JsonObject(emptyMap())
        val next = JsonObject(if (value == null) current - key else current + (key to value))
        if (automatic) state.play(id, next) else state.edit(id, next)
    }
    fun choose(item: String) = change("focus", JsonPrimitive(item))

    // Wait for the shared evaluator to accept the next state before timing another step.
    LaunchedEffect(mayPlay, ticks > 0, focus, state) {
        if (!mayPlay) ticks = 0
        if (ticks == 0) return@LaunchedEffect
        delay(interval)
        if (!ValueAnimator.areAnimatorsEnabled()) {
            ticks = 0
            return@LaunchedEffect
        }
        ticks--
        change("focus", JsonPrimitive(steps.first()), automatic = true)
    }

    val small = MaterialTheme.typography.bodySmall
    // The step interval in seconds, written the French way (1,5 s), as the web shows seconds.
    val seconds = (interval / 1000.0).toString().removeSuffix(".0").replace('.', ',')
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            ReplyIcon(
                when (kind) {
                    "map" -> "🗺"
                    "trace" -> "⏱"
                    else -> "🔁"
                },
                style = replyHeading(15),
            )
            Text(
                node.string("label"),
                Modifier.semantics { heading() },
                style = replyHeading(15).copy(fontWeight = FontWeight.ExtraBold),
                color = palette.ink,
            )
        }
        Text(view.string("source"), style = small, color = palette.muted)
    }
    val controls = node.getValue("value").jsonObject
    val layers = view.elements("layers")
    val from = byId[controls.string("measure")]
    val measured =
        if (
            from != null &&
                active.string("shape") == "point" &&
                active.string("id") != from.string("id") &&
                "distance" in active
        )
            "${active.number("distance")?.let(::explorerDistance) ?: active.string("distance")} km · ${from.string("label")} → ${active.string("label")}"
        else ""
    if (layers.isNotEmpty() || measured.isNotEmpty())
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            val hidden = controls.elements("hidden")
            layers.forEachIndexed { index, layer ->
                ReplyChoice(
                    layer.jsonPrimitive.content,
                    layer !in hidden,
                    {
                        ticks = 0
                        val next = if (layer in hidden) hidden - layer else hidden + layer
                        val kept = controls.filterKeys { key ->
                            when (key) {
                                "focus" -> active["layer"] != layer
                                "measure" ->
                                    entries.none {
                                        it["layer"] == layer && it["id"] == controls["measure"]
                                    }
                                else -> true
                            }
                        }
                        state.edit(id, JsonObject(kept + ("hidden" to JsonArray(next))))
                    },
                    enabled = enabled && (layer in hidden || hidden.size + 1 < layers.size),
                    toggle = true,
                    filter = true,
                    tone = palette.seriesTone(index),
                    leading = {
                        Box(
                            Modifier.size(10.dp)
                                .background(palette.seriesColor(index), CircleShape)
                                .clearAndSetSemantics {}
                        )
                    },
                )
            }
            // The distance also reads in the selection's caption below.
            if (measured.isNotEmpty())
                ReplyPill(measured, palette.lilac, Modifier.clearAndSetSemantics {}, icon = "📏")
        }
    if ("mode" in view)
        ReplySegmented {
            val modes = mutableMapOf("waterfall" to "Cascade", "flame" to "Flammes")
            if ("resourceUnit" in view)
                modes["resources"] = "Ressources · " + view.string("resourceUnit")
            modes.forEach { (key, title) ->
                ReplyChoice(
                    title,
                    view.string("mode") == key,
                    { change("mode", JsonPrimitive(key)) },
                    enabled = enabled,
                    segmented = true,
                )
            }
        }

    var frameFocused by remember { mutableStateOf(false) }
    Column(
        Modifier.fillMaxWidth()
            .background(palette.inset, ReplyCardShape)
            .border(
                if (frameFocused) 2.dp else 1.dp,
                if (frameFocused) palette.accent else palette.line,
                ReplyCardShape,
            )
            .onGloballyPositioned { visible = it.isAttached && !it.boundsInWindow().isEmpty }
            // Only the frame's own focus takes these keys, like `@keydown.self` on the web, so
            // arrows and Space still reach the buttons and chips inside it.
            .onFocusChanged { frameFocused = it.isFocused }
            .onKeyEvent { event ->
                if (
                    !enabled ||
                        !frameFocused ||
                        event.type != KeyEventType.KeyDown ||
                        event.isAltPressed ||
                        event.isCtrlPressed ||
                        event.isMetaPressed
                )
                    return@onKeyEvent false
                val delta = 0.25f / zoom
                // A hardware "+" is usually Shift and "=".
                val key =
                    when {
                        event.key == Key.NumPadAdd ||
                            (event.key == Key.Equals && event.isShiftPressed) -> Key.Plus
                        event.key == Key.NumPadSubtract -> Key.Minus
                        else -> event.key
                    }
                when (key) {
                    Key.Spacebar -> play()
                    Key.DirectionLeft ->
                        if (marks.isEmpty()) return@onKeyEvent false else pan(-delta, 0f)
                    Key.DirectionRight ->
                        if (marks.isEmpty()) return@onKeyEvent false else pan(delta, 0f)
                    // A trace scrolls along time only, as on the web; a machine has no pan.
                    Key.DirectionUp,
                    Key.DirectionDown -> {
                        if (kind == "trace" || marks.isEmpty()) return@onKeyEvent false
                        pan(0f, if (key == Key.DirectionUp) -delta else delta)
                    }
                    Key.Plus ->
                        if (zoom < 4 && !machine) change("zoom", JsonPrimitive(zoom.toInt() * 2))
                    Key.Minus -> if (zoom > 1) change("zoom", JsonPrimitive(zoom.toInt() / 2))
                    Key.Enter -> choose(steps.firstOrNull() ?: return@onKeyEvent false)
                    else -> return@onKeyEvent false
                }
                true
            }
            .focusable(enabled)
            .semantics {
                contentDescription =
                    if (marks.isNotEmpty())
                        "Entrée avance, Espace lance, plus et moins zooment, flèches déplacent"
                    else "Entrée avance, Espace lance"
            }
            .padding(10.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val labels =
            remember(entries) { entries.associate { it.string("id") to it.string("label") } }
        when {
            machine -> ExplorerMachine(entries, active.string("id"))
            kind == "trace" ->
                ExplorerTrace(marks, byId, view, focus, zoom, origin, enabled, ::pan, ::choose)
            else -> ExplorerMap(marks, labels, focus, zoom, origin, enabled, ::pan, ::choose)
        }
        if (layers.isNotEmpty())
            Text(
                "Projection locale · Nord en haut · Distances approximatives",
                style = small,
                color = palette.muted,
            )
        if (view.string("mode") == "flame")
            Text(
                "Chaque niveau répartit la largeur du parent selon les durées relatives.",
                style = small,
                color = palette.muted,
            )
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            ReplyRoundButton(
                if (ticks > 0) "⏸" else "▶",
                if (ticks > 0) "Pause" else "Lecture",
                ::play,
                primary = true,
                enabled = mayPlay,
            )
            Text(
                "${cursor + 1} / ${entries.size} · $seconds s",
                Modifier.padding(end = 4.dp),
                style = small,
                color = palette.muted,
            )
            if (!machine)
                ReplyButton(
                    "Précédent",
                    { choose(entries[cursor - 1].string("id")) },
                    icon = "←",
                    enabled = enabled && cursor > 0,
                )
            steps.forEach { next ->
                if (machine)
                    ReplyButton(
                        byId[next]?.string("label").orEmpty(),
                        { choose(next) },
                        style = ReplyButtonStyle.Primary,
                        icon = "→",
                        enabled = enabled,
                    )
                else ReplyButton("Suivant", { choose(next) }, trailing = "→", enabled = enabled)
            }
            ReplyButton(
                "Recommencer",
                {
                    ticks = 0
                    state.edit(id, JsonObject(emptyMap()))
                },
                icon = "↺",
                enabled = enabled,
            )
        }
        if (!animate)
            Text("Animations réduites · Avance manuelle", style = small, color = palette.muted)
        if (marks.isNotEmpty())
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(2.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    Modifier.selectableGroup(),
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    listOf(1, 2, 4).forEach { size ->
                        ExplorerZoom("$size×", zoom == size.toFloat(), enabled) {
                            change("zoom", JsonPrimitive(size))
                        }
                    }
                }
                if (zoom > 1) {
                    val delta = 0.25f / zoom
                    // A trace zooms along time only, so it pans left and right.
                    listOfNotNull(
                            Triple("←", "Gauche", Offset(-delta, 0f)),
                            Triple("→", "Droite", Offset(delta, 0f)),
                            Triple("↑", "Haut", Offset(0f, -delta)).takeIf { kind == "map" },
                            Triple("↓", "Bas", Offset(0f, delta)).takeIf { kind == "map" },
                        )
                        .forEach { (icon, name, step) ->
                            ReplyRoundButton(icon, name, { pan(step.x, step.y) }, enabled = enabled)
                        }
                }
            }
    }

    Column(
        Modifier.fillMaxWidth()
            .background(palette.sky.background, ReplyCardShape)
            .padding(horizontal = 14.dp, vertical = 10.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            active.string("label"),
            style = replyHeading(15).copy(fontWeight = FontWeight.ExtraBold),
            color = palette.ink,
        )
        if ("caption" in active)
            Text(
                active.string("caption"),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.ink,
            )
        if ("detail" in active)
            Text(
                active.string("detail"),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.ink,
            )
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        if (active.string("shape") == "point")
            ReplyButton(
                if ("measure" in controls) "Effacer la distance" else "Mesurer à partir d’ici",
                { change("measure", if ("measure" in controls) null else JsonPrimitive(focus)) },
                icon = "📏",
                enabled = enabled,
            )
        ReplyButton(
            "Question sur la sélection",
            {
                state.ask(
                    "${node.string("label")} · ${view.string("selection")}\n${view.string("source")}"
                )
            },
            icon = "❓",
            enabled = enabled,
        )
    }
    val details = listOfNotNull(active["source"], active["snippet"]) + active.elements("logs")
    val points = active.elements("points")
    if (details.isNotEmpty() || points.isNotEmpty()) {
        var open by remember(state, focus) { mutableStateOf(false) }
        ReplyDisclosure(
            if (points.isNotEmpty()) "Coordonnées" else "Source et journaux associés",
            open,
            { open = !open },
        ) {
            SelectionContainer {
                Text(
                    if (points.isEmpty()) details.joinToString("\n") { it.jsonPrimitive.content }
                    else
                        points.joinToString("\n") { point ->
                            point.jsonArray.joinToString(", ") { it.jsonPrimitive.content }
                        },
                    fontFamily = FontFamily.Monospace,
                    style = small,
                    color = palette.ink,
                )
            }
        }
    }
    if (!machine)
        LazyColumn(
            Modifier.fillMaxWidth().heightIn(max = 260.dp),
            state = state.pane(id).rows,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            itemsIndexed(entries, key = { _, item -> item.string("id") }) { i, item ->
                val selected = item.string("id") == focus
                val indent = (item.number("level")?.toInt() ?: 0) * 10
                val parent = entries.firstOrNull { it["id"] == item["parent"] }
                val shape = RoundedCornerShape(12.dp)
                Column(
                    Modifier.fillMaxWidth()
                        .heightIn(min = 48.dp)
                        .clip(shape)
                        .background(if (selected) palette.sun.background else Color.Transparent)
                        .border(1.dp, if (selected) palette.halo else Color.Transparent, shape)
                        .then(
                            // Beyond colour, the selected row shows a check and a thick bar on its
                            // start side, as on the web.
                            if (selected)
                                Modifier.drawBehind {
                                    val bar = 4.dp.toPx()
                                    val start =
                                        if (layoutDirection == LayoutDirection.Rtl) size.width - bar
                                        else 0f
                                    drawRect(
                                        palette.halo,
                                        Offset(start, 0f),
                                        Size(bar, size.height),
                                    )
                                }
                            else Modifier
                        )
                        .clickable(enabled = enabled, role = Role.Button) {
                            choose(item.string("id"))
                        }
                        .semantics { this.selected = selected }
                        .padding(start = (10 + indent).dp, end = 10.dp, top = 6.dp, bottom = 6.dp),
                    verticalArrangement = Arrangement.Center,
                ) {
                    val ink = if (selected) palette.sun.ink else palette.ink
                    Row {
                        if (selected)
                            ReplyIcon(
                                "✓ ",
                                style =
                                    MaterialTheme.typography.bodyMedium.copy(
                                        color = ink,
                                        fontWeight = FontWeight.Bold,
                                    ),
                            )
                        Text(
                            buildAnnotatedString {
                                withStyle(SpanStyle(fontWeight = FontWeight.Bold)) {
                                    append("${i+1} · ${item.string("label")}")
                                }
                                if (parent != null)
                                    withStyle(SpanStyle(color = palette.muted, fontSize = 12.sp)) {
                                        append(" ↳ " + parent.string("label"))
                                    }
                            },
                            color = ink,
                            style = MaterialTheme.typography.bodyMedium,
                        )
                    }
                    Text(item.string("caption"), style = small, color = palette.muted)
                }
            }
        }
}
