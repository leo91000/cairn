@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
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
    Text(node.string("label") + " · " + rows.size + " / " + max, style = replyHeading(15))
    rows.forEachIndexed { index, row ->
        key(row.string("id")) {
            ReplyCard {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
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
                            shape = ReplyFieldShape,
                            colors = replyFieldColors(),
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
                        ReplyButton(
                            "Monter",
                            { move(index, -1) },
                            style = ReplyButtonStyle.Quiet,
                            icon = "↑",
                            enabled = index > 0,
                        )
                        ReplyButton(
                            "Descendre",
                            { move(index, 1) },
                            style = ReplyButtonStyle.Quiet,
                            icon = "↓",
                            enabled = index + 1 < rows.size,
                        )
                        ReplyButton(
                            "Dupliquer",
                            { add(row) },
                            style = ReplyButtonStyle.Quiet,
                            icon = "⧉",
                            enabled = rows.size < max,
                        )
                        ReplyButton(
                            "Retirer",
                            { move(index, 0) },
                            style = ReplyButtonStyle.Danger,
                            icon = "✖",
                        )
                    }
                }
            }
        }
    }
    ReplyButton("Ajouter une ligne", { add() }, icon = "➕", enabled = rows.size < max)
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
        leadingIcon = { ReplyIcon("🔎") },
        shape = ReplyFieldShape,
        colors = replyFieldColors(),
    )
    if (format == "gallery")
        ReplySegmented {
            listOf("Liste", "Grille", "Carrousel", "Compact").forEach { style ->
                ReplyChoice(
                    style,
                    mode == style,
                    {
                        gallery.mode = style
                        gallery.page = 0
                    },
                    segmented = true,
                )
            }
        }
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        results.drop(page * size).take(size).forEach { item ->
            val option = item.getValue("id")
            val chosen = option in selected
            val palette = replyPalette()
            val title = item.string("label") + if (item.flag("recommended")) " (recommandé)" else ""
            ReplyChoice(
                title,
                chosen,
                { toggle(option) },
                if (mode == "Grille") Modifier.widthIn(max = 156.dp) else Modifier.fillMaxWidth(),
                enabled = enabled,
                toggle = true,
                icon = if (chosen) "✓" else null,
            ) {
                if (mode != "Compact" && "caption" in item)
                    Text(
                        item.string("caption"),
                        style = MaterialTheme.typography.bodySmall,
                        color = if (chosen) palette.sky.ink else palette.muted,
                    )
            }
        }
    }
    if (results.isEmpty()) Text("Aucun résultat", color = replyPalette().muted)
    if (results.size > size)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ReplyButton("Précédent", { gallery.page-- }, icon = "←", enabled = page > 0)
            ReplyButton(
                "Suivant",
                { gallery.page++ },
                trailing = "→",
                enabled = (page + 1) * size < results.size,
            )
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
                        choice.string("caption"),
                    style = MaterialTheme.typography.titleSmall,
                )
                FlowRow {
                    if (format == "rank") {
                        ReplyButton(
                            "Monter",
                            { reorder(index, -1) },
                            style = ReplyButtonStyle.Quiet,
                            icon = "↑",
                            enabled = enabled && index > 0,
                        )
                        ReplyButton(
                            "Descendre",
                            { reorder(index, 1) },
                            style = ReplyButtonStyle.Quiet,
                            icon = "↓",
                            enabled = enabled && index + 1 < selected.size,
                        )
                    }
                    ReplyButton(
                        "Retirer",
                        { toggle(option) },
                        style = ReplyButtonStyle.Danger,
                        icon = "✖",
                        enabled = enabled,
                    )
                    ReplyButton(
                        "Question",
                        { state.ask(node.string("label") + " · " + label) },
                        style = ReplyButtonStyle.Quiet,
                        icon = "❓",
                    )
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
    val palette = replyPalette()
    val review = index + 1 == children.size
    // Back and next share the first row; the dots and "Étape 1 / 3" go under them, so a 320 dp
    // screen with many steps never squeezes them. As on the web, only the button leading to the
    // review is primary.
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        ReplyButton("Précédent", { show(index - 1) }, icon = "←", enabled = active && index > 0)
        ReplyButton(
            if (review) "Vérifier" else "Suivant",
            { show(index + 1) },
            style = if (review) ReplyButtonStyle.Primary else ReplyButtonStyle.Secondary,
            trailing = "→",
            enabled = active && index < children.size,
        )
    }
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalArrangement = Arrangement.spacedBy(2.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        ReplyIcon(
            (0..children.size).joinToString("") { if (it == index) "●" else "○" },
            style = MaterialTheme.typography.labelMedium.copy(color = palette.accent),
        )
        Text(
            "Étape ${index+1} / ${children.size+1}",
            style = MaterialTheme.typography.labelSmall,
            color = palette.muted,
        )
    }
    if (index < children.size) key(children[index].string("id")) { content(children[index]) }
    else
        ReplyCallout(
            state.summary().ifBlank { "Renseignez les champs obligatoires." },
            palette.sky,
            icon = "🧾",
        )
}
