@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.graphics.Paint
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.serialization.json.*

internal fun JsonObject.elements(key: String) = (this[key] as? JsonArray).orEmpty()

private class PlotMark(values: JsonArray) {
    val kind = values[0].jsonPrimitive.content
    val index = values[1].jsonPrimitive.int
    val tone = values[2].jsonPrimitive.int
    val alpha = values[3].jsonPrimitive.float
    val points = values.drop(4).map { it.jsonPrimitive.float }

    fun contains(x: Float, y: Float): Boolean {
        if (index < 0) return false
        val dx = x - points[0]
        val dy = y - points[1]
        return if (kind == "r") dx in 0f..points[2] && dy in 0f..points[3]
        else dx * dx + dy * dy < 100f
    }
}

internal const val PlotDanger = -1
internal const val PlotMuted = -2

/** The tone of the chart program's guides, after the seven series tones 0 to 6. */
internal const val PlotGuide = 7

/**
 * What draws a chart mark, as on the web: [PlotDanger], [PlotMuted] or a series index. Data series
 * take tones 0 to 6, the seven chart colours of the reply series palette in order (navy, coral,
 * mint, lilac, sun, teal, rose). The chart program also draws targets, negative waterfall steps and
 * the critical path with tone 3: only those keep the danger colour, so no series shares it. Tone 7
 * ([PlotGuide]) draws muted guides.
 */
internal fun plotPaint(plot: String, target: Boolean, tone: Int, kind: String, i: Int, count: Int) =
    when {
        tone == PlotGuide -> PlotMuted
        // The target line comes last, after every series.
        tone == 3 &&
            (plot in setOf("waterfall", "calendar", "timeline", "gantt") ||
                (target && kind == "l" && i == count - 1)) -> PlotDanger
        else -> tone
    }

@Composable
internal fun ReplyPlot(
    node: JsonObject,
    pane: ReplyPane,
    controls: JsonObject,
    selected: List<JsonElement>,
    enabled: Boolean,
    update: (String, JsonElement) -> Unit,
    select: (List<JsonElement>) -> Unit,
) {
    val scene = node["scene"] as? JsonObject ?: return
    val numbers = replyNumbers()
    val rows = node.items("rows")
    val columns = node.items("columns")
    val hidden = controls.elements("hidden")
    val zoom = controls.number("zoom")?.toInt() ?: 1
    val selectable = enabled && !node.flag("locked")
    val focused = selected + node.elements("related")
    val palette = replyPalette()
    val danger = MaterialTheme.colorScheme.error
    val ink = palette.ink
    var anchor by remember { mutableStateOf<JsonElement?>(null) }
    val cursor = rows.indexOfFirst { it["id"] == selected.lastOrNull() }.coerceAtLeast(0)
    var scrub by remember(cursor, rows.size) { mutableFloatStateOf(cursor.toFloat()) }
    fun choose(i: Int) {
        if (!selectable || i !in rows.indices) return
        val start = rows.indexOfFirst { it["id"] == anchor }.takeIf { it >= 0 } ?: i
        select(rows.subList(minOf(start, i), maxOf(start, i) + 1).map { it.getValue("id") })
        scrub = i.toFloat()
        anchor = null
    }

    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        ReplyPill(
            listOf(node.string("plot"), node.string("zone"))
                .filter(String::isNotEmpty)
                .joinToString(" · "),
            palette.lilac,
        )
        if (node.flag("toggleSeries")) {
            columns.drop(1).forEachIndexed { index, col ->
                val key = col.getValue("id")
                val active = key !in hidden
                ReplyChoice(
                    col.caption(),
                    active,
                    { update("hidden", JsonArray(if (active) hidden + key else hidden - key)) },
                    enabled = enabled && (!active || hidden.size < columns.size - 2),
                    toggle = true,
                    filter = true,
                    leading = { ReplyDot(palette.chartColor(index)) },
                )
            }
        } else if (node.string("zone").isEmpty()) {
            columns.drop(1).forEachIndexed { index, column ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    ReplyDot(palette.chartColor(index))
                    Text(column.caption(), style = MaterialTheme.typography.labelMedium)
                }
            }
        }
        node.number("targetLine")?.let {
            ReplyPill("Cible · ${numbers.format(it)}", palette.peach, icon = "🎯")
        }
    }
    if ("scale" in scene)
        Text(
            scene.elements("scale").joinToString(" – ") { it.displayValue(numbers) } +
                if (node.string("plot") == "composition") " %" else "",
            style = MaterialTheme.typography.labelSmall,
            color = palette.muted,
        )
    val marks = remember(scene) { scene.elements("marks").map { PlotMark(it.jsonArray) } }
    val target = "targetLine" in node
    fun paint(mark: PlotMark, i: Int) =
        when (
            val role = plotPaint(node.string("plot"), target, mark.tone, mark.kind, i, marks.size)
        ) {
            PlotDanger -> danger
            PlotMuted -> palette.muted
            else -> palette.chartColor(role)
        }
    val height = scene.number("height")!!.toFloat()
    val paint =
        remember(ink) {
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = ink.toArgb()
                textSize = 12f
                textAlign = Paint.Align.CENTER
            }
        }
    val currentChoose by rememberUpdatedState<(Int) -> Unit>(::choose)
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val width = (maxWidth * zoom).coerceIn(48.dp, 2200.dp)
        val chartHeight = (width * (height / 480f)).coerceIn(30.dp, 4000.dp)
        Box(
            Modifier.clip(ReplyCardShape)
                .background(palette.inset)
                .border(1.dp, palette.line, ReplyCardShape)
                .heightIn(max = 300.dp)
                .verticalScroll(pane.chartVertical)
                .horizontalScroll(pane.chartHorizontal)
        ) {
            Canvas(
                Modifier.size(width, chartHeight).padding(5.dp).pointerInput(marks, selectable) {
                    if (selectable)
                        detectTapGestures { point ->
                            val hit = marks.lastOrNull {
                                it.contains(
                                    point.x * 480f / size.width,
                                    point.y * height / size.height,
                                )
                            }
                            if (hit != null) currentChoose(hit.index)
                        }
                }
            ) {
                val sx = size.width / 480f
                val sy = size.height / height
                val corner = 3.dp.toPx()
                scale(sx, sy, Offset.Zero) {
                    marks.forEachIndexed { i, mark ->
                        val color = paint(mark, i)
                        val p = mark.points
                        val origin = Offset(p[0], p[1])
                        val active = rows.getOrNull(mark.index)?.get("id") in focused
                        val alpha =
                            mark.alpha *
                                (if (!active && focused.isNotEmpty() && mark.index >= 0) 0.35f
                                else 1f)
                        when (mark.kind) {
                            "d" -> {
                                if (active) drawCircle(ink, 7f, origin)
                                drawCircle(color, 4f, origin, alpha)
                            }
                            "r" -> {
                                // Rounded bar corners, kept round under the non-uniform scale.
                                val bounds = Size(p[2], p[3])
                                val radius =
                                    CornerRadius(
                                        minOf(corner / sx, kotlin.math.abs(p[2]) / 2),
                                        minOf(corner / sy, kotlin.math.abs(p[3]) / 2),
                                    )
                                drawRoundRect(color, origin, bounds, radius, alpha = alpha)
                                if (active)
                                    drawRoundRect(ink, origin, bounds, radius, style = Stroke(2f))
                            }
                            else -> {
                                val line = Path()
                                line.moveTo(p[0], p[1])
                                for (i in 2 until p.size step 2) line.lineTo(p[i], p[i + 1])
                                if (mark.kind == "p") {
                                    line.close()
                                    drawPath(line, color, alpha)
                                } else drawPath(line, color, alpha, style = Stroke(2f))
                            }
                        }
                    }
                    scene.elements("labels").forEach { entry ->
                        val values = entry.jsonArray
                        drawContext.canvas.nativeCanvas.drawText(
                            values[2].jsonPrimitive.content,
                            values[0].jsonPrimitive.float,
                            values[1].jsonPrimitive.float + 4f,
                            paint,
                        )
                    }
                }
            }
        }
    }
    if ("axis" in scene)
        Text(
            scene.elements("axis").joinToString(" – ") { it.displayValue(numbers) },
            style = MaterialTheme.typography.labelSmall,
            color = palette.muted,
        )
    scene.elements("notes").forEach {
        Text(it.jsonPrimitive.content, style = MaterialTheme.typography.bodySmall)
    }
    if ("critical" in node)
        ReplyCallout(
            "Chemin critique · " +
                node.elements("critical").joinToString(" → ") { it.jsonPrimitive.content },
            palette.sun,
            icon = "🛤",
        )
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        node.items("annotations").forEach { annotation ->
            val i = rows.indexOfFirst { it["id"] == annotation["row"] }
            ReplyButton(
                annotation.string("row") + " · " + annotation.string("label"),
                { select(listOf(annotation.getValue("row"))) },
                style = ReplyButtonStyle.Chip,
                tone = palette.lilac,
                icon = "📌",
                enabled = selectable && i >= 0,
            )
        }
    }
    FlowRow {
        ReplyButton(
            "Zoom · ${zoom}×",
            { update("zoom", JsonPrimitive(if (zoom == 4) 1 else zoom * 2)) },
            style = ReplyButtonStyle.Quiet,
            icon = "🔍",
            enabled = enabled,
        )
        ReplyButton(
            if (anchor == null) "Début de plage" else "Annuler · ${anchor?.jsonPrimitive?.content}",
            { anchor = if (anchor == null) rows.getOrNull(cursor)?.get("id") else null },
            style = ReplyButtonStyle.Quiet,
            icon = if (anchor == null) "⇤" else "✖",
            enabled = selectable && rows.isNotEmpty(),
        )
        if ("edges" in node) {
            ReplyButton(
                if (controls.flag("trace")) "Arrêter le suivi" else "Suivre les liens",
                { update("trace", JsonPrimitive(!controls.flag("trace"))) },
                style = ReplyButtonStyle.Quiet,
                icon = "🔗",
                enabled = enabled,
            )
            val collapsed = controls.elements("collapsed").isNotEmpty()
            ReplyButton(
                if (collapsed) "Tout déplier" else "Replier la sélection",
                { update("collapsed", JsonArray(if (collapsed) emptyList() else selected)) },
                style = ReplyButtonStyle.Quiet,
                icon = if (collapsed) "⊞" else "⊟",
                enabled = enabled && (collapsed || selected.isNotEmpty()),
            )
        }
    }
    if (rows.size > 1) {
        val label =
            (if (anchor == null) "Explorer" else "Fin de plage") +
                " · " +
                rows[scrub.roundToInt()].elements("cells").joinToString(" · ") {
                    it.displayValue(numbers)
                }
        Text(label, style = MaterialTheme.typography.labelMedium, color = palette.muted)
        ReplySlider(
            scrub,
            { scrub = it },
            Modifier.semantics { contentDescription = label },
            enabled = selectable,
            valueRange = 0f..rows.lastIndex.toFloat(),
            steps = rows.size - 2,
            onValueChangeFinished = { choose(scrub.roundToInt()) },
        )
    }
    if ("edges" in node) {
        var open by remember { mutableStateOf(false) }
        ReplyDisclosure(
            if (open) "Masquer les liens" else "Afficher les liens",
            open,
            { open = !open },
            icon = "🔗",
        ) {
            node.elements("edges").forEach { edge ->
                Text(
                    edge.jsonArray.joinToString(" → ") { it.jsonPrimitive.content },
                    color =
                        if (edge.jsonArray.any { it in focused }) palette.seriesColor(0) else ink,
                )
            }
        }
    }
}

/** A small colour dot: decorative, the series or layer name stays the label. */
@Composable
internal fun ReplyDot(color: androidx.compose.ui.graphics.Color) {
    Box(
        Modifier.size(9.dp)
            .background(color, androidx.compose.foundation.shape.CircleShape)
            .clearAndSetSemantics {}
    )
}
