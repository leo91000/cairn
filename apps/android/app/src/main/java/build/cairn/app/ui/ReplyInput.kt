@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.serialization.json.*

@Composable
internal fun ReplyInput(node: JsonObject, state: ReplyState, enabled: Boolean, error: String) {
    val id = node.string("id")
    val kind = node.string("kind")
    val label = node.string("label") + if (node.flag("required")) " (obligatoire)" else ""
    val value = state.edits()[id] ?: node["value"]
    val current = (value as? JsonPrimitive)?.contentOrNull.orEmpty()
    val accessibility = Modifier.semantics {
        if (error.isNotEmpty()) this.error(replyError(error, node.flag("customError")))
    }

    when (kind) {
        "checkbox",
        "toggle" -> {
            val checked = current == "true"
            Row(
                accessibility.fillMaxWidth().heightIn(min = 48.dp).toggleable(
                    checked,
                    enabled,
                    if (kind == "toggle") Role.Switch else Role.Checkbox,
                ) {
                    state.edit(id, JsonPrimitive(it))
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(label, Modifier.weight(1f))
                if (kind == "toggle") Switch(checked, null, enabled = enabled)
                else Checkbox(checked, null, enabled = enabled)
            }
        }
        "slider",
        "number",
        "input",
        "textarea" -> {
            val numeric = kind == "slider" || kind == "number"
            val unit = node.string("unit")
            val title = if (unit.isEmpty()) label else "$label ($unit)"
            OutlinedTextField(
                value = current,
                onValueChange = { next ->
                    if (next.length <= 1000) state.edit(id, JsonPrimitive(next))
                },
                modifier = accessibility.fillMaxWidth(),
                label = { Text(title) },
                keyboardOptions =
                    KeyboardOptions(
                        keyboardType = if (numeric) KeyboardType.Decimal else KeyboardType.Text
                    ),
                enabled = enabled,
                isError = error.isNotEmpty(),
                singleLine = kind != "textarea",
                minLines = if (kind == "textarea") 3 else 1,
                maxLines = if (kind == "textarea") 8 else 1,
            )
            if (!numeric) {
                val hint =
                    when (node.string("format")) {
                        "date" -> "AAAA-MM-JJ"
                        "time" -> "HH:MM"
                        "zone" -> "UTC+02:00"
                        "tags" -> "Séparez les étiquettes par des virgules"
                        "color" -> "#123456"
                        else -> ""
                    }
                if (hint.isNotEmpty()) Text(hint, style = MaterialTheme.typography.bodySmall)
                FlowRow {
                    (node["suggestions"] as? JsonArray)
                        .orEmpty()
                        .filter { it.jsonPrimitive.content.contains(current, true) }
                        .take(6)
                        .forEach { suggestion ->
                            AssistChip(
                                onClick = { state.edit(id, suggestion) },
                                enabled = enabled,
                                label = { Text(suggestion.jsonPrimitive.content) },
                            )
                        }
                }
            }
            if (numeric) {
                val min = node.number("min")!!
                val step = node.number("step")!!
                Text(
                    "${node.string("min")} – ${node.string("max")} · pas ${node.string("step")}",
                    style = MaterialTheme.typography.bodySmall,
                )
                if (kind == "slider") {
                    val ticks = node.number("ticks")!!.toInt()
                    val numericValue =
                        current.replace(',', '.').toDoubleOrNull()?.takeIf { it.isFinite() } ?: min
                    // Use indices so Float's mantissa does not collapse nearby values.
                    if (ticks > 0)
                        Slider(
                            value =
                                (numericValue.toBigDecimal() - min.toBigDecimal())
                                    .divide(step.toBigDecimal(), 6, java.math.RoundingMode.HALF_UP)
                                    .toFloat()
                                    .coerceIn(0f, ticks.toFloat()),
                            onValueChange = {
                                val v =
                                    min.toBigDecimal() +
                                        step.toBigDecimal() * it.roundToInt().toBigDecimal()
                                state.edit(
                                    id,
                                    JsonPrimitive(v.stripTrailingZeros().toPlainString()),
                                )
                            },
                            modifier =
                                Modifier.semantics {
                                    contentDescription = title
                                    stateDescription = current
                                },
                            valueRange = 0f..ticks.toFloat(),
                            steps = if (ticks <= 100) ticks - 1 else 0,
                            enabled = enabled,
                        )
                }
            }
        }
        "radio",
        "select",
        "segmented",
        "multi" -> {
            Text(label, accessibility, style = MaterialTheme.typography.titleSmall)
            if (node.string("format") in listOf("gallery", "search", "rank")) {
                ReplyCollection(node, state, enabled)
                return
            }
            val choices = node.items("options")
            fun caption(choice: JsonObject) =
                choice.string("label") + if (choice.flag("recommended")) " (recommandé)" else ""
            fun select(choice: JsonObject) = state.edit(id, choice.getValue("id"))

            when (kind) {
                "select" -> {
                    var expanded by remember { mutableStateOf(false) }
                    Box {
                        OutlinedButton({ expanded = true }, enabled = enabled) {
                            Text(
                                choices.find { it.string("id") == current }?.let(::caption)
                                    ?: "Choisir…"
                            )
                        }
                        DropdownMenu(expanded, { expanded = false }) {
                            choices.forEach { option ->
                                DropdownMenuItem(
                                    { Text(caption(option)) },
                                    {
                                        select(option)
                                        expanded = false
                                    },
                                )
                            }
                        }
                    }
                }
                "segmented" ->
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        choices.forEach { option ->
                            FilterChip(
                                selected = option.string("id") == current,
                                onClick = { select(option) },
                                label = { Text(caption(option)) },
                                enabled = enabled,
                            )
                        }
                    }
                "radio" ->
                    Column(Modifier.selectableGroup()) {
                        choices.forEach { option ->
                            val chosen = option.string("id") == current
                            Row(
                                Modifier.fillMaxWidth().heightIn(min = 48.dp).selectable(
                                    chosen,
                                    enabled,
                                    Role.RadioButton,
                                ) {
                                    select(option)
                                },
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                RadioButton(chosen, null, enabled = enabled)
                                Text(caption(option))
                            }
                        }
                    }
                else -> {
                    val selected = (value as? JsonArray).orEmpty()
                    val max = node.number("max")?.toInt() ?: choices.size
                    Text("${node.string("min")} – $max", style = MaterialTheme.typography.bodySmall)
                    choices.forEach { option ->
                        val key = option.getValue("id")
                        val chosen = key in selected
                        val allowed = enabled && (chosen || selected.size < max)
                        Row(
                            Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(
                                chosen,
                                allowed,
                                Role.Checkbox,
                            ) {
                                state.edit(
                                    id,
                                    JsonArray(if (it) selected + key else selected - key),
                                )
                            },
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Checkbox(chosen, null, enabled = allowed)
                            Text(caption(option))
                        }
                    }
                }
            }
            if (kind != "multi" && current.isNotEmpty())
                TextButton({ state.edit(id, JsonNull) }, enabled = enabled) {
                    Text("Effacer le choix")
                }
            val selectedLabels =
                choices
                    .filter { if (value is JsonArray) it["id"] in value else it["id"] == value }
                    .map { it.string("label") }
            if (selectedLabels.isNotEmpty())
                TextButton({ state.ask(label + " · " + selectedLabels.joinToString()) }) {
                    Text("Question sur ce choix")
                }
        }
    }
}
