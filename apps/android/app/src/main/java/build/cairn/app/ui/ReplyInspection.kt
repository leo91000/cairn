@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import build.cairn.app.data.path
import kotlin.math.roundToInt
import kotlinx.serialization.json.*

private val inspectionFields =
    mapOf(
        "query" to "Rechercher",
        "through" to "Jusqu’à la ligne",
        "mode" to "Affichage",
        "severity" to "Gravité",
        "attempt" to "Tentative",
        "from" to "Depuis",
        "to" to "Jusqu’à",
        "file" to "Fichier",
        "start" to "Début (s)",
        "end" to "Fin (s)",
        "page" to "Page PDF",
        "zoom" to "Zoom %",
        "panX" to "Déplacement horizontal",
        "panY" to "Déplacement vertical",
        "image" to "Image citée",
        "split" to "Séparation",
        "x" to "Gauche %",
        "y" to "Haut %",
        "width" to "Largeur %",
        "height" to "Hauteur %",
        "note" to "Note sur la zone",
    )

private val inspectionModes =
    mapOf(
        "split" to "Côte à côte",
        "overlay" to "Superposition",
        "wipe" to "Curseur",
        "unified" to "Unifié",
        "inline" to "En ligne",
        "timeline" to "Chronologie",
        "group" to "Grouper",
        "compare" to "Comparer",
    )

internal fun inspectionEdit(current: JsonObject, field: String, value: JsonElement): JsonObject {
    val result = current.toMutableMap()
    result[field] = value
    when (field) {
        "file" -> {
            result.remove("focus")
            result.remove("through")
        }
        "focus" -> result.remove("through")
        "start" -> result.remove("end")
        "x",
        "y" -> {
            val size = if (field == "x") "width" else "height"
            current.number(size)?.let {
                result[size] = JsonPrimitive(minOf(it.toInt(), 100 - value.jsonPrimitive.int))
            }
        }
        "reviews" -> result.remove("review")
    }
    return JsonObject(result)
}

@Composable
internal fun ReplyInspection(node: JsonObject, state: ReplyState, enabled: Boolean) {
    val id = node.string("id")
    val kind = node.string("kind")
    val view = node.getValue("inspect").jsonObject
    val current = (state.edits()[id] ?: node.getValue("value")).jsonObject
    val entries = view.items("entries")
    val pane = state.pane(id)
    val list = pane.rows
    fun edit(field: String, value: JsonElement) {
        val latest = (state.edits()[id] ?: current).jsonObject
        state.edit(id, inspectionEdit(latest, field, value))
    }
    val palette = replyPalette()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        ReplyIcon(if (kind in listOf("visual", "upload", "media")) "🖼" else "🔍")
        Text(node.string("label"), Modifier.semantics { heading() }, style = replyHeading(15))
    }
    val files = view.items("tree")
    if (files.isNotEmpty()) {
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 180.dp), state = pane.files) {
            items(files, key = { it.string("path") }) { file ->
                val name = file.string("path")
                TextButton(
                    { edit("file", JsonPrimitive(name)) },
                    enabled = enabled,
                    shape = ReplyFieldShape,
                ) {
                    Text("  ".repeat(name.count { it == '/' }) + "↳ " + name.replace("/", " › "))
                }
            }
        }
    }
    for (control in view.items("controls")) {
        val field = control.string("field")
        key(field) {
            InspectionControl(
                control,
                if (field in current) current.string(field) else control.string("value"),
                enabled,
            ) {
                edit(field, it)
            }
        }
    }
    if ("breadcrumb" in view)
        Text(
            view.string("breadcrumb"),
            style = MaterialTheme.typography.bodySmall,
            color = palette.muted,
        )
    InspectionSource(view, enabled)
    var jump by remember { mutableStateOf("") }
    LaunchedEffect(entries, jump) {
        if (jump.isNotEmpty()) {
            val position = entries.indexOfFirst { it.string("id") == jump }
            if (position >= 0) {
                list.scrollToItem(position)
                jump = ""
            }
        }
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        view.items("symbols").forEach { symbol ->
            ReplyButton(
                symbol.string("label"),
                {
                    jump = symbol.string("id")
                    state.edit(
                        id,
                        JsonObject(
                            inspectionEdit(current, "focus", JsonPrimitive(jump)) -
                                listOf("toggled", "query")
                        ),
                    )
                },
                style = ReplyButtonStyle.Chip,
                tone = palette.lilac,
                enabled = enabled,
            )
        }
    }
    if (kind in listOf("visual", "upload", "media")) ReplyMedia(node, state, enabled)
    if (entries.isEmpty() && kind !in listOf("visual", "upload", "media"))
        Text("Aucun résultat", color = palette.muted)
    if (entries.isNotEmpty()) {
        LazyColumn(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .border(1.dp, palette.line, RoundedCornerShape(14.dp))
                .heightIn(max = 360.dp),
            state = list,
        ) {
            items(entries, key = { it.string("id") }) { entry ->
                val entryId = entry.string("id")
                val selected = current.string("focus") == entryId
                val highlighted = selected || entry.flag("inRange")
                val color = if (highlighted) palette.sky.background else palette.surface
                Surface(color = color) {
                    Column(
                        Modifier.fillMaxWidth()
                            .padding(start = ((entry.number("depth")?.toInt() ?: 0) * 8).dp)
                    ) {
                        FlowRow {
                            if ("folded" in entry) {
                                TextButton(
                                    {
                                        val marks = (current["toggled"] as? JsonArray).orEmpty()
                                        val mark = JsonPrimitive(entryId)
                                        edit(
                                            "toggled",
                                            JsonArray(
                                                if (mark in marks) marks - mark else marks + mark
                                            ),
                                        )
                                    },
                                    enabled = enabled,
                                ) {
                                    Text(if (entry.flag("folded")) "Développer" else "Replier")
                                }
                            }
                            TextButton(
                                {
                                    var next =
                                        inspectionEdit(current, "focus", JsonPrimitive(entryId))
                                    entry["at"]?.let { next = inspectionEdit(next, "start", it) }
                                    state.edit(id, next)
                                },
                                Modifier.semantics { this.selected = selected },
                                enabled = enabled,
                            ) {
                                Text(
                                    entry.string("label") +
                                        entry.number("count")?.let { " ×${it.toInt()}" }.orEmpty()
                                )
                            }
                            if ("hint" in entry)
                                Text(
                                    entry.string("hint"),
                                    Modifier.align(Alignment.CenterVertically),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (highlighted) palette.sky.ink else palette.muted,
                                )
                        }
                        if ("previous" in entry)
                            Text(
                                "− " + entry.string("previous"),
                                Modifier.padding(horizontal = 8.dp)
                                    .background(palette.peach.background, ReplyFieldShape)
                                    .padding(horizontal = 8.dp, vertical = 2.dp),
                                color = palette.peach.ink,
                            )
                        if ("text" in entry)
                            SelectionContainer {
                                Text(
                                    entry.string("text"),
                                    Modifier.padding(horizontal = 8.dp),
                                    fontFamily = FontFamily.Monospace,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                        InspectionSource(entry, enabled)
                        if ("evidence" in entry) {
                            var show by remember(entry) { mutableStateOf(false) }
                            ReplyButton(
                                "Preuve du test",
                                { show = !show },
                                style = ReplyButtonStyle.Quiet,
                                icon = "🧪",
                                enabled = enabled,
                            )
                            if (show) SelectionContainer { Text(entry.string("evidence")) }
                        }
                        if (!entry.flag("folded")) {
                            entry.items("related").forEach { related ->
                                Text(related.string("label") + " · " + related.string("evidence"))
                                InspectionSource(related, enabled)
                            }
                        }
                        if ("copy" in entry) {
                            val context = LocalContext.current
                            ReplyButton(
                                "Copier la valeur",
                                { context.copyReply(entry.string("copy")) },
                                style = ReplyButtonStyle.Quiet,
                                icon = "📋",
                                enabled = enabled,
                            )
                        }
                        if (kind == "diff")
                            Hunk(entry, current, selected, enabled) { edit("reviews", it) }
                        HorizontalDivider(color = palette.line)
                    }
                }
            }
        }
    }
    if (kind == "diff") {
        ReplyButton(
            if (current.flag("review")) "Retirer du brouillon"
            else "Vérifier le correctif pour le brouillon",
            { edit("review", JsonPrimitive(!current.flag("review"))) },
            icon = if (current.flag("review")) "✖" else "🩹",
            enabled = enabled,
        )
        Text(
            "Décisions locales. Aucun correctif appliqué.",
            style = MaterialTheme.typography.bodySmall,
            color = palette.muted,
        )
        if (current.flag("review"))
            ReplyCard {
                Text(
                    view.string("review").ifEmpty {
                        "Sélectionnez un bloc et ajoutez une décision ou une note."
                    }
                )
            }
    }
    if (kind != "upload" && "selection" in view) {
        ReplyPill(view.string("selection"), palette.sky, icon = "📌")
        ReplyButton(
            "Interroger sur la sélection",
            { state.ask(node.string("label") + " · " + view.string("selection")) },
            style = ReplyButtonStyle.Quiet,
            icon = "❓",
            enabled = enabled,
        )
    }
}

@Composable
private fun InspectionSource(entry: JsonObject, enabled: Boolean) {
    if ("source" !in entry) return
    val files = LocalMessageFiles.current ?: return
    val file =
        files.items.find { it.chatId == files.chatId && it.id == entry.string("source") } ?: return
    val open = LocalArtifactLinks.current
    ReplyButton(
        "Ouvrir la source",
        { open("/api" + file.path()) },
        style = ReplyButtonStyle.Quiet,
        icon = "📂",
        enabled = enabled,
    )
}

@Composable
private fun Hunk(
    entry: JsonObject,
    current: JsonObject,
    selected: Boolean,
    enabled: Boolean,
    edit: (JsonObject) -> Unit,
) {
    val before = "− " + entry.string("before")
    val after = "+ " + entry.string("after")
    val palette = replyPalette()
    @Composable
    fun line(text: String, tone: ReplyTone, modifier: Modifier = Modifier) =
        Text(
            text,
            modifier
                .background(tone.background, RoundedCornerShape(8.dp))
                .padding(horizontal = 8.dp, vertical = 4.dp),
            color = tone.ink,
            fontFamily = FontFamily.Monospace,
            style = MaterialTheme.typography.bodySmall,
        )
    SelectionContainer {
        when (entry.string("mode")) {
            "split" ->
                Row(Modifier.padding(horizontal = 8.dp), Arrangement.spacedBy(4.dp)) {
                    line(before, palette.peach, Modifier.weight(1f))
                    line(after, palette.mint, Modifier.weight(1f))
                }
            "inline" -> Text("$before $after", Modifier.padding(horizontal = 8.dp))
            else ->
                Column(Modifier.padding(horizontal = 8.dp), Arrangement.spacedBy(2.dp)) {
                    line(before, palette.peach, Modifier.fillMaxWidth())
                    line(after, palette.mint, Modifier.fillMaxWidth())
                }
        }
    }
    if (!selected) return
    val id = entry.string("id")
    val reviews = (current["reviews"] as? JsonObject).orEmpty()
    val review = (reviews[id] as? JsonObject).orEmpty()
    fun patch(field: String, value: String?) {
        val next = if (value == null) review - field else review + (field to JsonPrimitive(value))
        edit(JsonObject(reviews + (id to JsonObject(next))))
    }
    FlowRow(Modifier.padding(horizontal = 8.dp), Arrangement.spacedBy(6.dp)) {
        for ((value, label) in listOf("accept" to "Accepter", "reject" to "Refuser")) {
            val checked = review["decision"]?.jsonPrimitive?.content == value
            ReplyChoice(
                label,
                checked,
                { patch("decision", value.takeUnless { checked }) },
                enabled = enabled,
                toggle = true,
                tone = if (value == "accept") palette.mint else palette.peach,
                icon = if (value == "accept") "✅" else "⛔",
            )
        }
    }
    OutlinedTextField(
        review["note"]?.jsonPrimitive?.content.orEmpty(),
        { patch("note", it.replyPrefix(300)) },
        Modifier.padding(horizontal = 8.dp),
        enabled = enabled,
        label = { Text("Annotation") },
        shape = ReplyFieldShape,
        colors = replyFieldColors(),
    )
}

@Composable
private fun InspectionControl(
    control: JsonObject,
    value: String,
    enabled: Boolean,
    edit: (JsonElement) -> Unit,
) {
    val field = control.string("field")
    val label = inspectionFields[field] ?: field
    val options = control["options"] as? JsonArray
    val max = control.number("max")?.toInt()
    if (options != null) {
        fun display(item: String) =
            if (field == "mode") inspectionModes[item] ?: item else item.ifEmpty { "Tout" }
        var expanded by remember { mutableStateOf(false) }
        Box {
            ReplyButton(
                "$label · ${display(value)}",
                { expanded = true },
                trailing = "▾",
                enabled = enabled,
            )
            DropdownMenu(expanded, { expanded = false }) {
                options.forEach { option ->
                    DropdownMenuItem(
                        { Text(display(option.jsonPrimitive.content)) },
                        {
                            expanded = false
                            edit(option)
                        },
                        enabled = enabled,
                    )
                }
            }
        }
    } else if (max != null) {
        val min = control.number("min")!!.toInt()
        val number = value.toIntOrNull()?.coerceIn(min, max) ?: min
        var raw by remember(value, min, max) { mutableStateOf(value) }
        val invalid = raw.toIntOrNull()?.let { it !in min..max } ?: true
        OutlinedTextField(
            raw,
            { next ->
                if (next.length <= 7) {
                    raw = next
                    next.toIntOrNull()?.takeIf { it in min..max }?.let { edit(JsonPrimitive(it)) }
                }
            },
            modifier =
                Modifier.onFocusChanged { focus ->
                    if (!focus.isFocused && invalid) raw = value
                },
            enabled = enabled,
            isError = invalid,
            supportingText =
                if (invalid) {
                    { Text("Valeur inchangée · $value") }
                } else null,
            label = { Text("$label ($min–$max)") },
            singleLine = true,
            shape = ReplyFieldShape,
            colors = replyFieldColors(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        )
        if (
            max > min &&
                field in listOf("x", "y", "width", "height", "zoom", "panX", "panY", "split")
        ) {
            ReplySlider(
                number.toFloat(),
                { edit(JsonPrimitive(it.roundToInt())) },
                Modifier.semantics { contentDescription = label },
                enabled = enabled,
                valueRange = min.toFloat()..max.toFloat(),
            )
        }
    } else
        OutlinedTextField(
            value,
            { edit(JsonPrimitive(it.replyPrefix(160))) },
            enabled = enabled,
            label = { Text(label) },
            singleLine = true,
            shape = ReplyFieldShape,
            colors = replyFieldColors(),
        )
}
