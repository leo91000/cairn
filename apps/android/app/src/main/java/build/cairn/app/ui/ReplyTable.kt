@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.*

private fun JsonObject.caption() =
    listOf(string("label"), string("unit")).filter(String::isNotEmpty).joinToString(" · ")

@Composable
internal fun ReplyTable(node: JsonObject, state: ReplyState, enabled: Boolean) {
    val numbers = replyNumbers()
    val context = LocalContext.current
    val id = node.string("id")
    val rows = node.items("rows")
    val columns = node.items("columns")
    val controls = (state.edits()[id] ?: node.getValue("value")).jsonObject
    val selected = (controls["selected"] as? JsonArray).orEmpty()
    val sort = controls.string("sort")
    fun update(field: String, value: JsonElement) {
        state.edit(id, JsonObject(controls + (field to value)))
    }

    Text(
        node.string("label"),
        Modifier.semantics { heading() },
        style = MaterialTheme.typography.titleMedium,
    )
    Text("Source · ${node.string("source")}", style = MaterialTheme.typography.bodySmall)
    if (
        node.string("kind") == "chart" && rows.isNotEmpty() && state.errors().string(id).isEmpty()
    ) {
        ReplyChart(node.string("plot"), columns, rows)
    }
    OutlinedTextField(
        controls.string("query"),
        { if (it.length <= 200) update("query", JsonPrimitive(it)) },
        label = { Text("Rechercher dans le tableau") },
        modifier = Modifier.fillMaxWidth(),
        singleLine = true,
        enabled = enabled,
    )
    val filter = controls["filter"] as? JsonObject
    if (filter != null) {
        val label = columns.firstOrNull { it.string("id") == filter.string("column") }?.caption()
        TextButton({ state.edit(id, JsonObject(controls - "filter")) }, enabled = enabled) {
            Text("Effacer le filtre · $label = ${filter.string("value")}")
        }
    }
    Text(
        "${rows.size} / ${node.string("total")} · Sélection : ${selected.size}",
        style = MaterialTheme.typography.labelMedium,
    )
    if (rows.isEmpty()) {
        Text("Aucun résultat")
        return
    }

    var inspect by remember { mutableStateOf("") }
    val width = 124.dp
    // Keep headings visible during vertical scroll and aligned with the body on small screens.
    Column(Modifier.horizontalScroll(rememberScrollState())) {
        Row {
            Spacer(Modifier.width(112.dp))
            columns.forEach { column ->
                val field = column.string("id")
                val active = sort == field
                val descending = controls.flag("descending")
                TextButton(
                    {
                        state.edit(
                            id,
                            JsonObject(
                                controls +
                                    mapOf(
                                        "sort" to JsonPrimitive(field),
                                        "descending" to JsonPrimitive(active && !descending),
                                    )
                            ),
                        )
                    },
                    modifier =
                        Modifier.width(width).semantics {
                            stateDescription =
                                if (!active) "Non trié"
                                else if (descending) "Décroissant" else "Croissant"
                        },
                    enabled = enabled,
                ) {
                    Text(column.caption() + if (!active) "" else if (descending) " ↓" else " ↑")
                }
            }
        }
        LazyColumn(Modifier.width(width * columns.size + 112.dp).heightIn(max = 300.dp)) {
            items(rows, key = { it.string("id") }) { row ->
                val key = row.getValue("id")
                val checked = key in selected
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(
                        checked,
                        {
                            update(
                                "selected",
                                JsonArray(if (it) selected + key else selected - key),
                            )
                        },
                        modifier =
                            Modifier.width(48.dp).semantics {
                                contentDescription = "Ligne ${row.string("id")}"
                            },
                        enabled = enabled,
                    )
                    TextButton({ inspect = row.string("id") }, Modifier.width(64.dp)) {
                        Text("Voir")
                    }
                    row.getValue("cells").jsonArray.forEachIndexed { index, cell ->
                        val label = columns[index].caption()
                        Text(
                            cell.displayValue(numbers),
                            modifier =
                                Modifier.width(width).padding(6.dp).semantics {
                                    contentDescription = label
                                },
                            textAlign =
                                if (columns[index].string("type") == "number") TextAlign.End
                                else TextAlign.Start,
                        )
                    }
                }
            }
        }
    }

    rows
        .find { it.string("id") == inspect }
        ?.let { row ->
            val cells = row.getValue("cells").jsonArray
            val detail = columns.mapIndexed { index, col ->
                "${col.caption()} · ${cells[index].displayValue(numbers)}"
            }
            OutlinedCard(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(10.dp)) {
                    detail.forEachIndexed { index, text ->
                        SelectionContainer { Text(text) }
                        val cell = cells[index].jsonPrimitive.content
                        if (cell.length <= 200)
                            TextButton(
                                {
                                    update(
                                        "filter",
                                        buildJsonObject {
                                            put("column", columns[index].string("id"))
                                            put("value", cell)
                                        },
                                    )
                                },
                                enabled = enabled,
                            ) {
                                Text("Filtrer sur cette valeur")
                            }
                    }
                    FlowRow {
                        TextButton({ context.copyReply(detail.joinToString("\n")) }) {
                            Text("Copier la ligne")
                        }
                        TextButton({ inspect = "" }) { Text("Fermer") }
                    }
                }
            }
        }
}

@Composable
private fun ReplyChart(plot: String, columns: List<JsonObject>, rows: List<JsonObject>) {
    val numbers = replyNumbers()
    val series = columns.drop(1)
    val data = rows.map { it.getValue("cells").jsonArray }
    if (data.any { cells -> cells.any { it is JsonNull } }) return
    val xValues = data.map { it.first().jsonPrimitive.content }
    val yValues = data.map { row -> row.drop(1).map { it.jsonPrimitive.double } }
    val stacked = plot == "stacked"
    val bars = stacked || plot == "bar"
    val scatter = plot == "scatter"
    val maxY = yValues.maxOf { if (stacked) it.sum() else it.max() }.takeIf { it > 0 } ?: 1.0
    val minX = if (scatter) xValues.minOf { it.toDouble() } else 0.0
    val maxX = if (scatter) xValues.maxOf { it.toDouble() } else data.lastIndex.toDouble()
    val colors =
        MaterialTheme.colorScheme.run {
            listOf(
                primary,
                tertiary,
                secondary,
                error,
                primary.copy(alpha = 0.7f),
                tertiary.copy(alpha = 0.7f),
                onSurface,
            )
        }

    FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        series.forEachIndexed { i, column ->
            Text(
                "● ${column.caption()}",
                style = MaterialTheme.typography.labelMedium,
                color = colors[i],
            )
        }
    }
    Text(
        "0 – ${numbers.format(maxY)}",
        style = MaterialTheme.typography.labelSmall,
    )
    Canvas(
        Modifier.fillMaxWidth().height(if (plot == "sparkline") 54.dp else 144.dp).padding(5.dp)
    ) {
        val stride = size.width / data.size
        fun x(i: Int) =
            when {
                bars -> stride * (i + 0.5f)
                minX == maxX -> size.width / 2
                else ->
                    size.width *
                        (((if (scatter) xValues[i].toDouble() else i.toDouble()) - minX) /
                                (maxX - minX))
                            .toFloat()
            }
        fun y(value: Double) = size.height * (1 - value / maxY).toFloat()
        drawLine(colors.last(), Offset(0f, size.height), Offset(size.width, size.height))
        if (bars) {
            val width = stride * 0.8f / (if (stacked) 1 else series.size)
            yValues.forEachIndexed { i, values ->
                var base = 0.0
                values.forEachIndexed { j, v ->
                    val left = stride * (i + 0.1f) + (if (stacked) 0f else width * j)
                    val top = y(base + v)
                    drawRect(colors[j], Offset(left, top), Size(width, y(base) - top))
                    if (stacked) base += v
                }
            }
        } else {
            series.indices.forEach { j ->
                val path = Path()
                data.indices.forEach { i ->
                    val px = x(i)
                    val py = y(yValues[i][j])
                    if (i == 0) path.moveTo(px, py) else path.lineTo(px, py)
                    if (scatter || data.size == 1)
                        drawCircle(colors[j], 3.dp.toPx(), Offset(px, py))
                }
                if (!scatter) {
                    drawPath(path, colors[j], style = Stroke(2.dp.toPx()))
                    if (plot == "area") {
                        path.lineTo(x(data.lastIndex), size.height)
                        path.lineTo(x(0), size.height)
                        path.close()
                        drawPath(path, colors[j].copy(alpha = 0.18f))
                    }
                }
            }
        }
    }
    val from = if (scatter) numbers.format(minX) else data.first().first().displayValue(numbers)
    val to = if (scatter) numbers.format(maxX) else data.last().first().displayValue(numbers)
    Text("${columns.first().caption()} · $from – $to", style = MaterialTheme.typography.labelSmall)
}
