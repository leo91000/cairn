@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.graphics.Paint
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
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

@Composable
internal fun ReplyPlot(
    node: JsonObject,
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
    val colors =
        MaterialTheme.colorScheme.run {
            listOf(
                primary,
                tertiary,
                secondary,
                error,
                tertiary.copy(alpha = 0.7f),
                primary.copy(alpha = 0.7f),
                onSurface,
            )
        }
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

    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            listOf(node.string("plot"), node.string("zone"))
                .filter(String::isNotEmpty)
                .joinToString(" · "),
            style = MaterialTheme.typography.labelLarge,
        )
        if (node.flag("toggleSeries")) {
            columns.drop(1).forEachIndexed { index, col ->
                val key = col.getValue("id")
                val active = key !in hidden
                FilterChip(
                    selected = active,
                    onClick = {
                        update("hidden", JsonArray(if (active) hidden + key else hidden - key))
                    },
                    label = { Text("● " + col.caption(), color = colors[index]) },
                    enabled = enabled && (!active || hidden.size < columns.size - 2),
                )
            }
        } else if (node.string("zone").isEmpty()) {
            columns.drop(1).forEach {
                Text(it.caption(), style = MaterialTheme.typography.labelMedium)
            }
        }
        node.number("targetLine")?.let {
            Text("Cible · ${numbers.format(it)}", color = MaterialTheme.colorScheme.error)
        }
    }
    if ("scale" in scene)
        Text(
            scene.elements("scale").joinToString(" – ") { it.displayValue(numbers) } +
                if (node.string("plot") == "composition") " %" else "",
            style = MaterialTheme.typography.labelSmall,
        )
    val marks = remember(scene) { scene.elements("marks").map { PlotMark(it.jsonArray) } }
    val height = scene.number("height")!!.toFloat()
    val paint =
        remember(colors.last()) {
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = colors.last().toArgb()
                textSize = 12f
                textAlign = Paint.Align.CENTER
            }
        }
    val currentChoose by rememberUpdatedState<(Int) -> Unit>(::choose)
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val width = (maxWidth * zoom).coerceIn(48.dp, 2200.dp)
        val chartHeight = (width * (height / 480f)).coerceIn(30.dp, 4000.dp)
        Box(
            Modifier.heightIn(max = 300.dp)
                .verticalScroll(rememberScrollState())
                .horizontalScroll(rememberScrollState())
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
                scale(size.width / 480f, size.height / height, Offset.Zero) {
                    for (mark in marks) {
                        val color = colors[mark.tone]
                        val p = mark.points
                        val origin = Offset(p[0], p[1])
                        val active = rows.getOrNull(mark.index)?.get("id") in focused
                        val alpha =
                            mark.alpha *
                                (if (!active && focused.isNotEmpty() && mark.index >= 0) 0.35f
                                else 1f)
                        when (mark.kind) {
                            "d" -> {
                                if (active) drawCircle(colors.last(), 7f, origin)
                                drawCircle(color, 4f, origin, alpha)
                            }
                            "r" -> {
                                val bounds = Size(p[2], p[3])
                                drawRect(color, origin, bounds, alpha)
                                if (active)
                                    drawRect(colors.last(), origin, bounds, style = Stroke(2f))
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
        )
    scene.elements("notes").forEach {
        Text(it.jsonPrimitive.content, style = MaterialTheme.typography.bodySmall)
    }
    if ("critical" in node)
        Text(
            "Chemin critique · " +
                node.elements("critical").joinToString(" → ") { it.jsonPrimitive.content }
        )
    node.items("annotations").forEach { annotation ->
        val i = rows.indexOfFirst { it["id"] == annotation["row"] }
        TextButton({ select(listOf(annotation.getValue("row"))) }, enabled = selectable && i >= 0) {
            Text(annotation.string("row") + " · " + annotation.string("label"))
        }
    }
    FlowRow {
        TextButton(
            { update("zoom", JsonPrimitive(if (zoom == 4) 1 else zoom * 2)) },
            enabled = enabled,
        ) {
            Text("Zoom · ${zoom}×")
        }
        TextButton(
            { anchor = if (anchor == null) rows[cursor]["id"] else null },
            enabled = selectable,
        ) {
            Text(
                if (anchor == null) "Début de plage"
                else "Annuler · ${anchor?.jsonPrimitive?.content}"
            )
        }
        if ("edges" in node) {
            TextButton(
                { update("trace", JsonPrimitive(!controls.flag("trace"))) },
                enabled = enabled,
            ) {
                Text(if (controls.flag("trace")) "Arrêter le suivi" else "Suivre les liens")
            }
            val collapsed = controls.elements("collapsed").isNotEmpty()
            TextButton(
                { update("collapsed", JsonArray(if (collapsed) emptyList() else selected)) },
                enabled = enabled && (collapsed || selected.isNotEmpty()),
            ) {
                Text(if (collapsed) "Tout déplier" else "Replier la sélection")
            }
        }
    }
    if (rows.size > 1) {
        val label =
            (if (anchor == null) "Explorer" else "Fin de plage") +
                " · " +
                rows[scrub.roundToInt()].elements("cells").joinToString(" · ") {
                    it.displayValue(numbers)
                }
        Text(label, style = MaterialTheme.typography.labelMedium)
        Slider(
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
        TextButton({ open = !open }) {
            Text(if (open) "Masquer les liens" else "Afficher les liens")
        }
        if (open)
            node.elements("edges").forEach { edge ->
                Text(
                    edge.jsonArray.joinToString(" → ") { it.jsonPrimitive.content },
                    color =
                        if (edge.jsonArray.any { it in focused }) colors.first() else colors.last(),
                )
            }
    }
}
