@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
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
    val palette = replyPalette()
    val small = MaterialTheme.typography.bodySmall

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
                Text(label, Modifier.weight(1f), color = palette.ink)
                if (kind == "toggle")
                    Switch(
                        checked,
                        null,
                        enabled = enabled,
                        colors =
                            SwitchDefaults.colors(
                                checkedThumbColor = Color.White,
                                checkedTrackColor = palette.seriesColor(2),
                                checkedBorderColor = palette.seriesColor(2),
                                uncheckedTrackColor = palette.inset,
                                uncheckedBorderColor = palette.line,
                                uncheckedThumbColor = palette.muted,
                            ),
                    )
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
            val ticks = if (kind == "slider") node.number("ticks")!!.toInt() else 0
            // A slider pairs its track with a compact pill input, as on the web.
            val paired = ticks > 0
            @Composable
            fun Field(modifier: Modifier) =
                OutlinedTextField(
                    value = current,
                    onValueChange = { next ->
                        if (next.length <= 1000) state.edit(id, JsonPrimitive(next))
                    },
                    modifier = modifier,
                    label = if (paired) null else ({ Text(title) }),
                    textStyle =
                        if (paired)
                            LocalTextStyle.current.copy(
                                textAlign = TextAlign.Center,
                                fontWeight = FontWeight.Bold,
                            )
                        else LocalTextStyle.current,
                    keyboardOptions =
                        KeyboardOptions(
                            keyboardType = if (numeric) KeyboardType.Decimal else KeyboardType.Text
                        ),
                    enabled = enabled,
                    isError = error.isNotEmpty(),
                    shape = if (paired) CircleShape else ReplyFieldShape,
                    colors = replyFieldColors(),
                    singleLine = kind != "textarea",
                    minLines = if (kind == "textarea") 3 else 1,
                    maxLines = if (kind == "textarea") 8 else 1,
                )
            if (paired)
                Text(
                    title,
                    style =
                        MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                    color = palette.ink,
                )
            else Field(accessibility.fillMaxWidth())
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
                if (hint.isNotEmpty()) Text(hint, style = small, color = palette.muted)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    (node["suggestions"] as? JsonArray)
                        .orEmpty()
                        .filter { it.jsonPrimitive.content.contains(current, true) }
                        .take(6)
                        .forEach { suggestion ->
                            ReplyButton(
                                suggestion.jsonPrimitive.content,
                                { state.edit(id, suggestion) },
                                style = ReplyButtonStyle.Chip,
                                enabled = enabled,
                            )
                        }
                }
            }
            if (numeric) {
                val min = node.number("min")!!
                val step = node.number("step")!!
                val range =
                    "${node.string("min")} – ${node.string("max")} · pas ${node.string("step")}"
                if (!paired) Text(range, style = small, color = palette.muted)
                if (paired) {
                    val numericValue =
                        current.replace(',', '.').toDoubleOrNull()?.takeIf { it.isFinite() } ?: min
                    // Use indices so Float's mantissa does not collapse nearby values.
                    @Composable
                    fun Track(modifier: Modifier) =
                        ReplySlider(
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
                                modifier.semantics {
                                    contentDescription = title
                                    stateDescription = current
                                },
                            valueRange = 0f..ticks.toFloat(),
                            steps = if (ticks <= 100) ticks - 1 else 0,
                            enabled = enabled,
                        )
                    // Beside its pill input when there is room, above it in narrow columns.
                    BoxWithConstraints(Modifier.fillMaxWidth()) {
                        val input =
                            accessibility.width(88.dp).semantics { contentDescription = title }
                        if (maxWidth >= 220.dp)
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                Track(Modifier.weight(1f))
                                Field(input)
                            }
                        else
                            Column {
                                Track(Modifier.fillMaxWidth())
                                Field(input)
                            }
                    }
                    Text(range, style = small, color = palette.muted)
                }
            }
        }
        "radio",
        "select",
        "segmented",
        "multi" -> {
            Text(
                label,
                accessibility,
                style = MaterialTheme.typography.titleSmall,
                color = palette.ink,
            )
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
                        ReplyButton(
                            choices.find { it.string("id") == current }?.let(::caption)
                                ?: "Choisir…",
                            { expanded = true },
                            trailing = "▾",
                            enabled = enabled,
                        )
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
                    ReplySegmented {
                        choices.forEach { option ->
                            ReplyChoice(
                                caption(option),
                                option.string("id") == current,
                                { select(option) },
                                enabled = enabled,
                                segmented = true,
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
                                Text(caption(option), color = palette.ink)
                            }
                        }
                    }
                else -> {
                    val selected = (value as? JsonArray).orEmpty()
                    val max = node.number("max")?.toInt() ?: choices.size
                    Text("${node.string("min")} – $max", style = small, color = palette.muted)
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
                            Text(caption(option), color = palette.ink)
                        }
                    }
                }
            }
            val selectedLabels =
                choices
                    .filter { if (value is JsonArray) it["id"] in value else it["id"] == value }
                    .map { it.string("label") }
            FlowRow {
                if (kind != "multi" && current.isNotEmpty())
                    ReplyButton(
                        "Effacer le choix",
                        { state.edit(id, JsonNull) },
                        style = ReplyButtonStyle.Quiet,
                        icon = "✖",
                        enabled = enabled,
                    )
                if (selectedLabels.isNotEmpty())
                    ReplyButton(
                        "Question sur ce choix",
                        { state.ask(label + " · " + selectedLabels.joinToString()) },
                        style = ReplyButtonStyle.Quiet,
                        icon = "❓",
                    )
            }
        }
    }
}
