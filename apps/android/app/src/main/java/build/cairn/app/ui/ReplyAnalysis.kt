@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.*

private fun operationLabel(op: String) =
    when (op) {
        "count" -> "Nombre"
        "sum" -> "Somme"
        "min" -> "Minimum"
        "max" -> "Maximum"
        "mean" -> "Moyenne"
        "percentile" -> "Centile"
        else -> op
    }

@Composable
private fun StatisticChoice(
    label: String,
    values: List<String>,
    selected: String,
    enabled: Boolean,
    display: (String) -> String = { it },
    onSelect: (String) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        ReplyButton(
            label + " · " + display(selected).ifEmpty { "—" },
            { open = true },
            trailing = "▾",
            enabled = enabled,
        )
        DropdownMenu(open, { open = false }) {
            values.forEach { value ->
                DropdownMenuItem(
                    text = { Text(display(value).ifEmpty { "—" }) },
                    onClick = {
                        onSelect(value)
                        open = false
                    },
                )
            }
        }
    }
}

@Composable
internal fun ReplyAnalysis(
    node: JsonObject,
    pane: ReplyPane,
    enabled: Boolean,
    apply: (JsonObject?) -> Unit,
) {
    val columns = node.items("columns")
    val analysis = node["analysis"] as? JsonObject
    val numbers = replyNumbers()
    var edit by pane.analysisOpen
    val palette = replyPalette()
    ReplyDisclosure("Regrouper, croiser et calculer", edit, { edit = !edit }, icon = "🧮") {
        val initial = analysis?.get("spec") as? JsonObject
        val ids = columns.map { it.string("id") }
        var by by pane.field("by", initial?.string("by").orEmpty())
        var pivot by pane.field("pivot", initial?.string("pivot").orEmpty())
        var value by pane.field("value", initial?.string("column") ?: ids.first())
        var op by pane.field("op", initial?.string("op") ?: "count")
        var p by pane.field("p", initial?.string("p")?.ifEmpty { "50" } ?: "50")
        val numeric = columns.find { it.string("id") == value }?.string("type") == "number"
        val percentile = numeric && op == "percentile"
        FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            StatisticChoice("Grouper", listOf("") + ids, by, enabled) { by = it }
            StatisticChoice("Croiser", listOf("") + ids, pivot, enabled) { pivot = it }
            StatisticChoice("Valeurs", ids, value, enabled) { value = it }
            if (numeric)
                StatisticChoice(
                    "Opération",
                    listOf("count", "sum", "min", "max", "mean", "percentile"),
                    op,
                    enabled,
                    ::operationLabel,
                ) {
                    op = it
                }
            if (percentile)
                OutlinedTextField(
                    p,
                    { p = it.take(8) },
                    singleLine = true,
                    label = { Text("Centile") },
                    enabled = enabled,
                    shape = ReplyFieldShape,
                    colors = replyFieldColors(),
                )
            ReplyButton(
                "Calculer",
                {
                    apply(
                        buildJsonObject {
                            put("column", value)
                            put("op", if (numeric) op else "count")
                            if (by.isNotEmpty()) put("by", by)
                            if (pivot.isNotEmpty()) put("pivot", pivot)
                            if (percentile) put("p", p.toDouble())
                        }
                    )
                    pane.analysisFields.clear()
                    edit = false
                },
                style = ReplyButtonStyle.Primary,
                icon = "🧮",
                enabled =
                    enabled &&
                        (!percentile || p.toDoubleOrNull()?.let { it in 0.0..100.0 } == true),
            )
            if ("aggregate" in node.getValue("value").jsonObject)
                ReplyButton(
                    "Rétablir",
                    {
                        apply(null)
                        pane.analysisFields.clear()
                        edit = false
                    },
                    style = ReplyButtonStyle.Quiet,
                    icon = "↺",
                    enabled = enabled,
                )
        }
    }
    if (analysis != null) {
        val spec = analysis.getValue("spec").jsonObject
        ReplyPill(
            listOf(
                    spec.string("column"),
                    operationLabel(spec.string("op")),
                    spec.string("p"),
                    analysis.getValue("total").displayValue(numbers),
                )
                .filter(String::isNotEmpty)
                .joinToString(" · "),
            palette.lilac,
            icon = "🧮",
        )
        if ("pivot" in spec || "by" in spec) {
            Column(
                Modifier.clip(RoundedCornerShape(14.dp))
                    .border(1.dp, palette.line, RoundedCornerShape(14.dp))
                    .heightIn(max = 240.dp)
                    .verticalScroll(pane.analysisVertical)
                    .horizontalScroll(pane.analysisHorizontal)
            ) {
                Row(Modifier.background(palette.lilac.background).padding(vertical = 6.dp)) {
                    Text(
                        spec.string("by") + " " + spec.string("pivot"),
                        Modifier.width(120.dp).padding(horizontal = 8.dp),
                        color = palette.lilac.ink,
                        style = MaterialTheme.typography.labelLarge,
                    )
                    analysis.elements("headings").forEach {
                        Text(
                            if ("pivot" in spec) it.displayValue(numbers)
                            else operationLabel(spec.string("op")),
                            Modifier.width(120.dp).padding(horizontal = 8.dp),
                            color = palette.lilac.ink,
                            style = MaterialTheme.typography.labelLarge,
                        )
                    }
                }
                analysis.items("groups").forEachIndexed { position, group ->
                    Row(
                        Modifier.background(
                                if (position % 2 == 1) palette.inset else palette.surface
                            )
                            .padding(vertical = 6.dp)
                    ) {
                        Text(
                            if ("by" in spec) group.getValue("key").displayValue(numbers)
                            else "Tout",
                            Modifier.width(120.dp).padding(horizontal = 8.dp),
                        )
                        group.elements("cells").forEach {
                            Text(
                                it.displayValue(numbers),
                                Modifier.width(120.dp).padding(horizontal = 8.dp),
                            )
                        }
                    }
                }
            }
        }
    }
}

internal fun cellChange(row: JsonObject, column: JsonObject, value: String) = buildJsonObject {
    put("row", row.getValue("id"))
    put("column", column.getValue("id"))
    put("value", value)
}

// QuickJS canonicalizes numbers such as 50.0 to 50. Compare the cell
// patches themselves, not unrelated table settings like the percentile.
internal fun reviewedGridCells(node: JsonObject, controls: JsonObject): Boolean {
    val evaluated = node["value"] as? JsonObject ?: return false
    return evaluated["pending"] == controls["pending"] &&
        evaluated["committed"] == controls["committed"]
}

internal fun mergeCells(before: List<JsonObject>, after: List<JsonObject>) =
    JsonArray(
        (before + after)
            .associateBy { it.string("row") + "." + it.string("column") }
            .values
            .toList()
    )

@Composable
internal fun ReplyGridChanges(
    node: JsonObject,
    pane: ReplyPane,
    controls: JsonObject,
    targets: List<JsonObject>,
    enabled: Boolean,
    apply: (JsonObject) -> Unit,
) {
    val numbers = replyNumbers()
    val editable = node.items("columns").filter { it.flag("editable") }
    if (editable.isEmpty()) return
    val pending = controls.items("pending")
    var edit by pane.bulkOpen
    val palette = replyPalette()
    ReplyDisclosure("Coller ou remplir les cellules", edit, { edit = !edit }, icon = "📋") {
        var paste by pane.bulkText
        OutlinedTextField(
            paste,
            { paste = it.replyPrefix(8000) },
            maxLines = 5,
            shape = ReplyFieldShape,
            colors = replyFieldColors(),
            label = { Text("Tabulations · " + editable.joinToString(", ") { it.caption() }) },
            enabled = enabled,
            modifier = Modifier.fillMaxWidth(),
        )
        val lines = paste.removeSuffix("\n").split("\n").map { it.removeSuffix("\r").split("\t") }
        val valid =
            lines.size <= targets.size &&
                lines.all { line -> line.size <= editable.size && line.all { it.length <= 200 } }
        Text(
            "Dans l’ordre des lignes visibles ou sélectionnées · ${targets.size}",
            style = MaterialTheme.typography.bodySmall,
            color = palette.muted,
        )
        fun fill(down: Boolean) {
            val changes =
                targets.take(if (down) targets.size else lines.size).flatMapIndexed { i, row ->
                    lines[if (down) 0 else i].mapIndexed { j, value ->
                        cellChange(row, editable[j], value)
                    }
                }
            apply(JsonObject(controls + ("pending" to mergeCells(pending, changes))))
        }
        FlowRow {
            ReplyButton(
                "Coller les lignes",
                { fill(false) },
                icon = "📥",
                enabled = enabled && valid,
            )
            ReplyButton(
                "Recopier vers le bas",
                { fill(true) },
                style = ReplyButtonStyle.Quiet,
                icon = "⬇",
                enabled = enabled && valid && lines.size == 1,
            )
        }
    }
    if (pending.isNotEmpty()) {
        val review = node.items("review")
        ReplyCallout("Vérifiez les modifications avant le calcul", palette.sun, icon = "📝")
        Column(Modifier.heightIn(max = 180.dp).verticalScroll(pane.changesScroll)) {
            review.forEach {
                Text(
                    it.string("row") +
                        " · " +
                        it.string("column") +
                        " · " +
                        it.getValue("before").displayValue(numbers) +
                        " → " +
                        it.string("value") +
                        if (it.flag("valid")) "" else " · Invalide",
                    color = if (it.flag("valid")) palette.ink else palette.peach.ink,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        FlowRow {
            val current = reviewedGridCells(node, controls)
            ReplyButton(
                "Appliquer localement",
                {
                    apply(
                        JsonObject(
                            controls - "pending" +
                                ("committed" to mergeCells(controls.items("committed"), pending))
                        )
                    )
                },
                style = ReplyButtonStyle.Primary,
                icon = "✓",
                enabled = enabled && current && review.all { it.flag("valid") },
            )
            ReplyButton(
                "Annuler les modifications",
                { apply(JsonObject(controls - "pending")) },
                style = ReplyButtonStyle.Danger,
                icon = "✖",
                enabled = enabled,
            )
        }
    }
}
