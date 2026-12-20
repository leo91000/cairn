@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.*

internal fun JsonObject.caption() =
    listOf(string("label"), string("unit")).filter(String::isNotEmpty).joinToString(" · ")

// Read through the owner on every event. QuickJS can still be evaluating the previous tap.
internal fun JsonObject.tableSelection(owner: JsonObject): List<JsonElement> =
    if (flag("locked")) elements("selection") else owner.elements("selected")

internal fun JsonObject.toggleRow(owner: JsonObject, key: JsonElement): List<JsonElement> {
    val selected = tableSelection(owner)
    return if (flag("locked")) selected else if (key in selected) selected - key else selected + key
}

@Composable
internal fun ReplyTable(node: JsonObject, state: ReplyState, enabled: Boolean) {
    val numbers = replyNumbers()
    val context = LocalContext.current
    val id = node.string("id")
    val pane = state.pane(id)
    val rows = node.items("rows")
    val columns = node.items("columns")
    val controls = (state.edits()[id] ?: node.getValue("value")).jsonObject
    val selectionId = node.string("selectionId").ifEmpty { id }
    fun owner() = state.edits()[selectionId] as? JsonObject ?: JsonObject(emptyMap())
    val selected = node.tableSelection(owner())
    val chosen = rows.filter { it["id"] in selected }
    val selectable = enabled && !node.flag("locked")
    fun select(ids: List<JsonElement>) {
        if (selectable)
            state.edit(selectionId, JsonObject(owner() + ("selected" to JsonArray(ids))))
    }
    val sort = controls.string("sort")
    fun update(field: String, value: JsonElement) {
        state.edit(id, JsonObject(controls + (field to value)))
    }

    val palette = replyPalette()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        ReplyIcon(if ("scene" in node) "📈" else "🗂")
        Text(node.string("label"), Modifier.semantics { heading() }, style = replyHeading(15))
    }
    Text(
        "Source · ${node.string("source")}",
        style = MaterialTheme.typography.bodySmall,
        color = palette.muted,
    )
    if ("scene" in node) {
        ReplyPlot(node, pane, controls, node.elements("selected"), enabled, ::update, ::select)
    }
    if (selected.isNotEmpty()) {
        val summary =
            chosen.take(3).joinToString("\n") { row ->
                row.string("id") +
                    " · " +
                    row.elements("cells")
                        .mapIndexed { i, cell ->
                            columns[i].caption() + " = " + cell.displayValue(numbers)
                        }
                        .joinToString(", ")
            }
        if (summary.isNotEmpty())
            Text(
                summary,
                Modifier.fillMaxWidth()
                    .background(palette.sky.background, ReplyFieldShape)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                style = MaterialTheme.typography.bodySmall,
                color = palette.sky.ink,
            )
        FlowRow {
            ReplyButton(
                "Désélectionner",
                { select(emptyList()) },
                style = ReplyButtonStyle.Quiet,
                icon = "✖",
                enabled = selectable,
            )
            ReplyButton(
                if (controls.flag("drill")) "Tout afficher" else "Isoler la sélection",
                { update("drill", JsonPrimitive(!controls.flag("drill"))) },
                style = ReplyButtonStyle.Quiet,
                icon = "🔍",
                enabled = enabled,
            )
            ReplyButton(
                "Question sur la sélection",
                {
                    state.ask(
                        node.string("label") +
                            " · " +
                            selected.joinToString(", ") { it.jsonPrimitive.content } +
                            "\n" +
                            summary
                    )
                },
                style = ReplyButtonStyle.Quiet,
                icon = "❓",
            )
        }
    }
    OutlinedTextField(
        controls.string("query"),
        { if (it.length <= 200) update("query", JsonPrimitive(it)) },
        label = { Text("Rechercher dans le tableau") },
        modifier = Modifier.fillMaxWidth(),
        singleLine = true,
        enabled = enabled,
        leadingIcon = { ReplyIcon("🔎") },
        shape = ReplyFieldShape,
        colors = replyFieldColors(),
    )
    val filter = controls["filter"] as? JsonObject
    if (filter != null) {
        val label = columns.firstOrNull { it.string("id") == filter.string("column") }?.caption()
        ReplyButton(
            "Effacer le filtre · $label = ${if(filter["value"] is JsonNull)"—" else filter.string("value")}",
            { state.edit(id, JsonObject(controls - "filter")) },
            style = ReplyButtonStyle.Chip,
            icon = "✖",
            enabled = enabled,
        )
    }
    FlowRow(
        verticalArrangement = Arrangement.Center,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        ReplyPill(
            "${rows.size} / ${node.string("total")} · Sélection : ${selected.size}",
            palette.sky,
        )
        ReplyButton(
            "Réinitialiser la vue",
            {
                state.edit(
                    id,
                    JsonObject(controls.filterKeys { it == "pending" || it == "committed" }),
                )
            },
            style = ReplyButtonStyle.Quiet,
            icon = "↺",
            enabled = enabled,
        )
    }
    ReplyAnalysis(node, pane, enabled) { spec ->
        state.edit(
            id,
            JsonObject(
                if (spec == null) controls - "aggregate" else controls + ("aggregate" to spec)
            ),
        )
    }
    ReplyGridChanges(node, pane, controls, if (selected.isEmpty()) rows else chosen, enabled) {
        state.edit(id, it)
    }
    if (rows.isEmpty()) {
        Text("Aucun résultat", color = palette.muted)
        return
    }

    var inspect by pane.inspecting
    val width = 124.dp
    // Keep headings visible during vertical scroll and aligned with the body on small screens.
    val frame = RoundedCornerShape(14.dp)
    Column(
        Modifier.fillMaxWidth()
            .clip(frame)
            .border(1.dp, palette.line, frame)
            .horizontalScroll(pane.horizontal)
    ) {
        Row(Modifier.background(palette.sky.background)) {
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
                    colors = ButtonDefaults.textButtonColors(contentColor = palette.sky.ink),
                ) {
                    Text(
                        column.caption() + if (!active) "" else if (descending) " ↓" else " ↑",
                        style =
                            MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                    )
                }
            }
        }
        LazyColumn(
            Modifier.width(width * columns.size + 112.dp).heightIn(max = 300.dp),
            state = pane.rows,
        ) {
            itemsIndexed(rows, key = { _, item -> item.string("id") }) { position, row ->
                val key = row.getValue("id")
                val checked = key in selected
                val highlight = checked || key in node.elements("related")
                Row(
                    modifier =
                        Modifier.background(
                            when {
                                highlight -> palette.sky.background
                                position % 2 == 1 -> palette.inset
                                else -> palette.surface
                            }
                        ),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Checkbox(
                        checked,
                        {
                            select(node.toggleRow(owner(), key))
                        },
                        modifier =
                            Modifier.width(48.dp).semantics {
                                contentDescription = "Ligne ${row.string("id")}"
                            },
                        enabled = selectable,
                    )
                    TextButton({ inspect = row.string("id") }, Modifier.width(64.dp)) {
                        Text("Voir")
                    }
                    row.getValue("cells").jsonArray.forEachIndexed { index, cell ->
                        val label = columns[index].caption()
                        val column = columns[index]
                        if (column.flag("editable")) {
                            val pending = controls.items("pending")
                            val staged = pending.find {
                                it["row"] == key && it["column"] == column["id"]
                            }
                            val invalid =
                                node.items("review").any {
                                    it["row"] == key &&
                                        it["column"] == column["id"] &&
                                        !it.flag("valid")
                                }
                            val bounds =
                                listOf(column.string("min"), column.string("max"))
                                    .filter(String::isNotEmpty)
                                    .joinToString("–")
                            OutlinedTextField(
                                staged?.string("value")
                                    ?: cell.jsonPrimitive.contentOrNull.orEmpty(),
                                {
                                    if (it.length <= 200)
                                        update(
                                            "pending",
                                            mergeCells(
                                                pending,
                                                listOf(cellChange(row, column, it)),
                                            ),
                                        )
                                },
                                label = { Text(label + " " + bounds) },
                                modifier = Modifier.width(width),
                                enabled = enabled,
                                isError = invalid,
                                singleLine = true,
                                shape = ReplyFieldShape,
                                colors = replyFieldColors(),
                            )
                        } else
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
            ReplyCard(spacing = 2.dp) {
                Column {
                    detail.forEachIndexed { index, text ->
                        SelectionContainer { Text(text, color = palette.ink) }
                        val cell = cells[index].jsonPrimitive.content
                        if (cell.length <= 200)
                            ReplyButton(
                                "Filtrer sur cette valeur",
                                {
                                    update(
                                        "filter",
                                        buildJsonObject {
                                            put("column", columns[index].string("id"))
                                            put(
                                                "value",
                                                if (cells[index] is JsonNull) JsonNull
                                                else JsonPrimitive(cell),
                                            )
                                        },
                                    )
                                },
                                style = ReplyButtonStyle.Chip,
                                icon = "🔎",
                                enabled = enabled,
                            )
                    }
                    FlowRow {
                        ReplyButton(
                            "Copier la ligne",
                            { context.copyReply(detail.joinToString("\n")) },
                            icon = "📋",
                        )
                        ReplyButton(
                            "Fermer",
                            { inspect = "" },
                            style = ReplyButtonStyle.Quiet,
                            icon = "✖",
                        )
                    }
                }
            }
        }
}
