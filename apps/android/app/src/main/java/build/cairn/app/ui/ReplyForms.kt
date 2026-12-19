@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.*

@Composable
internal fun ReplyRepeat(node: JsonObject, state: ReplyState) {
    val id = node.string("id")
    val rows = ((state.edits()[id] ?: node.getValue("value")).jsonArray).map { it.jsonObject }
    val max = node.number("max")!!.toInt()
    val fields = node.items("fields")
    fun store(next: List<JsonObject>) = state.edit(id, JsonArray(next))
    fun move(index: Int, offset: Int) {
        val copy = rows.toMutableList()
        val entry = copy.removeAt(index)
        if (offset != 0) copy.add(index + offset, entry)
        store(copy)
    }
    fun add(row: JsonObject? = null) {
        val used = rows.map { it.string("id") }.toSet()
        val next = (1..max).firstOrNull { "row$it" !in used } ?: return
        store(
            rows +
                buildJsonObject {
                    row?.forEach { (key, value) -> put(key, value) }
                    put("id", "row$next")
                }
        )
    }
    Text(
        node.string("label") + " · " + rows.size + " / " + max,
        style = MaterialTheme.typography.titleMedium,
    )
    rows.forEachIndexed { index, row ->
        key(row.string("id")) {
            OutlinedCard(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(10.dp)) {
                    fields.forEach { field ->
                        val name = field.string("id")
                        OutlinedTextField(
                            row.string(name),
                            { value ->
                                if (value.length <= 120)
                                    store(
                                        rows.mapIndexed { i, r ->
                                            if (index == i)
                                                JsonObject(r + (name to JsonPrimitive(value)))
                                            else r
                                        }
                                    )
                            },
                            modifier = Modifier.fillMaxWidth(),
                            singleLine = true,
                            label = {
                                Text(
                                    field.string("label") +
                                        " " +
                                        (index + 1) +
                                        (if (field.flag("required")) " *" else "")
                                )
                            },
                        )
                    }
                    FlowRow {
                        TextButton({ move(index, -1) }, enabled = index > 0) { Text("Monter") }
                        TextButton({ move(index, 1) }, enabled = index + 1 < rows.size) {
                            Text("Descendre")
                        }
                        TextButton({ add(row) }, enabled = rows.size < max) { Text("Dupliquer") }
                        TextButton({ move(index, 0) }) { Text("Retirer") }
                    }
                }
            }
        }
    }
    OutlinedButton({ add() }, enabled = rows.size < max) { Text("Ajouter une ligne") }
}

internal class ReplyGalleryState(format: String) {
    var query by mutableStateOf("")
    var mode by mutableStateOf(if (format == "gallery") "Grille" else "Liste")
    var page by mutableIntStateOf(0)
}

@Composable
internal fun ReplyCollection(node: JsonObject, state: ReplyState, enabled: Boolean) {
    val choices = node.items("options")
    val id = node.string("id")
    val format = node.string("format")
    val gallery = state.galleries.getOrPut(id) { ReplyGalleryState(format) }
    val query = gallery.query
    val mode = gallery.mode
    val results = choices.filter {
        (it.string("label") + " " + it.string("caption")).contains(query, true)
    }
    val size = if (mode == "Carrousel") 1 else 6
    val page = gallery.page
    val multi = node.string("kind") == "multi"
    val raw = state.edits()[id] ?: node.getValue("value")
    val selected =
        if (multi) raw.jsonArray.toList() else listOfNotNull(raw.takeUnless { it is JsonNull })
    fun toggle(key: JsonElement) {
        if (multi)
            state.edit(id, JsonArray(if (key in selected) selected - key else selected + key))
        else state.edit(id, if (key in selected) JsonNull else key)
    }
    fun reorder(i: Int, delta: Int) {
        val items = selected.toMutableList()
        items.add(i + delta, items.removeAt(i))
        state.edit(id, JsonArray(items))
    }
    OutlinedTextField(
        query,
        {
            gallery.query = it.replyPrefix(120)
            gallery.page = 0
        },
        Modifier.fillMaxWidth(),
        singleLine = true,
        label = { Text("Rechercher") },
    )
    if (format == "gallery")
        FlowRow {
            listOf("Liste", "Grille", "Carrousel", "Compact").forEach { style ->
                FilterChip(
                    selected = mode == style,
                    onClick = {
                        gallery.mode = style
                        gallery.page = 0
                    },
                    label = { Text(style) },
                )
            }
        }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        results.drop(page * size).take(size).forEach { item ->
            val option = item.getValue("id")
            val title = item.string("label") + if (item.flag("recommended")) " (recommandé)" else ""
            FilterChip(
                selected = option in selected,
                onClick = { toggle(option) },
                enabled = enabled,
                modifier =
                    if (mode == "Grille") Modifier.widthIn(max = 156.dp)
                    else Modifier.fillMaxWidth(),
                label = {
                    Column {
                        Text(title)
                        if (mode != "Compact" && "caption" in item)
                            Text(item.string("caption"), style = MaterialTheme.typography.bodySmall)
                    }
                },
            )
        }
    }
    if (results.isEmpty()) Text("Aucun résultat")
    if (results.size > size)
        FlowRow {
            TextButton({ gallery.page-- }, enabled = page > 0) { Text("Précédent") }
            TextButton({ gallery.page++ }, enabled = (page + 1) * size < results.size) {
                Text("Suivant")
            }
        }
    selected.forEachIndexed { index, option ->
        choices
            .find { it["id"] == option }
            ?.let { choice ->
                val label = choice.string("label")
                Text(
                    (if (format == "rank") "${index+1}. " else "") +
                        label +
                        " " +
                        choice.string("caption")
                )
                FlowRow {
                    if (format == "rank") {
                        TextButton({ reorder(index, -1) }, enabled = enabled && index > 0) {
                            Text("Monter")
                        }
                        TextButton(
                            { reorder(index, 1) },
                            enabled = enabled && index + 1 < selected.size,
                        ) {
                            Text("Descendre")
                        }
                    }
                    TextButton({ toggle(option) }, enabled = enabled) { Text("Retirer") }
                    TextButton({ state.ask(node.string("label") + " · " + label) }) {
                        Text("Question")
                    }
                }
            }
    }
}

@Composable
internal fun ReplySteps(
    node: JsonObject,
    state: ReplyState,
    active: Boolean,
    content: @Composable (JsonObject) -> Unit,
) {
    val children = node.items("children")
    val id = node.string("id")
    val chosen = state.section()[id]
    val index =
        if (chosen == "#review") children.size
        else children.indexOfFirst { it.string("id") == chosen }.coerceAtLeast(0)
    fun show(at: Int) = state.open(id, children.getOrNull(at)?.string("id") ?: "#review")
    FlowRow {
        TextButton({ show(index - 1) }, enabled = active && index > 0) { Text("Précédent") }
        TextButton({ show(index + 1) }, enabled = active && index < children.size) {
            Text(if (index + 1 == children.size) "Vérifier" else "Suivant")
        }
    }
    Text("Étape ${index+1} / ${children.size+1}")
    if (index < children.size) key(children[index].string("id")) { content(children[index]) }
    else Text(state.summary().ifBlank { "Renseignez les champs obligatoires." })
}
