@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import kotlinx.serialization.json.*

@Composable
internal fun replyNumbers(): NumberFormat {
    val locale = LocalConfiguration.current.locales[0]
    return remember(locale) { replyNumberFormat(locale) }
}

internal fun replyNumberFormat(locale: java.util.Locale) =
    NumberFormat.getNumberInstance(locale).apply {
        maximumFractionDigits = 6
        roundingMode = java.math.RoundingMode.HALF_UP
    }

internal fun JsonElement.displayValue(numbers: NumberFormat): String {
    val item = jsonPrimitive
    if (!item.isString)
        item.doubleOrNull?.let {
            return numbers.format(it.toBigDecimal())
        }
    return item.contentOrNull ?: "—"
}

@Composable
internal fun ReplyNodes(nodes: List<JsonObject>, state: ReplyState, enabled: Boolean = true) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        nodes.forEach { child -> key(child.string("id")) { ReplyNode(child, state, enabled) } }
    }
}

private fun JsonObject.containsTarget(target: String): Boolean =
    string("id") == target || items("children").any { it.containsTarget(target) }

@Composable
private fun ReplyNode(node: JsonObject, state: ReplyState, parentEnabled: Boolean) {
    val id = node.string("id")
    val kind = node.string("kind")
    val label = node.string("label")
    val children = node.items("children")
    val active = parentEnabled && !node.flag("disabled")
    val error = state.errors().string(id)
    val color =
        when (node.string("tone")) {
            "accent" -> MaterialTheme.colorScheme.primary
            "warning" -> MaterialTheme.colorScheme.error
            else -> MaterialTheme.colorScheme.onSurface
        }
    val anchor = remember { BringIntoViewRequester() }
    val target = state.target
    LaunchedEffect(target) {
        if (target == id) {
            anchor.bringIntoView()
            state.target = null
        }
    }

    Column(
        Modifier.fillMaxWidth().bringIntoViewRequester(anchor),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (children.isNotEmpty() && label.isNotEmpty() && kind != "details")
            Text(
                label,
                Modifier.semantics { heading() },
                color = color,
                style = MaterialTheme.typography.titleSmall,
            )
        when (kind) {
            "stack" -> ReplyNodes(children, state, active)
            "row",
            "wrap",
            "grid" -> {
                BoxWithConstraints(Modifier.fillMaxWidth()) {
                    val count =
                        minOf(
                            if (kind == "grid") node.number("columns")!!.toInt()
                            else children.size.coerceAtLeast(1),
                            (maxWidth / 148.dp).toInt().coerceAtLeast(1),
                        )
                    val width = (maxWidth - 8.dp * (count - 1)) / count
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        children.forEach { child ->
                            key(child.string("id")) {
                                Box(Modifier.width(width)) { ReplyNode(child, state, active) }
                            }
                        }
                    }
                }
            }
            "card" ->
                ElevatedCard {
                    Box(Modifier.fillMaxWidth().padding(10.dp)) {
                        ReplyNodes(children, state, active)
                    }
                }
            "details" -> {
                val open = state.section()[id] == "open"
                LaunchedEffect(target) {
                    if (target != null && target != id && node.containsTarget(target))
                        state.open(id, "open")
                }
                TextButton({ state.open(id, if (open) "" else "open") }, enabled = active) {
                    Text((if (open) "Masquer " else "Afficher ") + label.ifBlank { "les détails" })
                }
                if (open) ReplyNodes(children, state, active)
            }
            "repeat" -> ReplyRepeat(node, state)
            "steps" -> {
                LaunchedEffect(target) {
                    if (target != null)
                        children
                            .find { it.containsTarget(target) }
                            ?.let { state.open(id, it.string("id")) }
                }
                ReplySteps(node, state, active) { ReplyNode(it, state, active) }
            }
            "tabs" -> {
                val current =
                    children.find { it.string("id") == state.section()[id] }
                        ?: children.firstOrNull()
                LaunchedEffect(target) {
                    if (target != null)
                        children
                            .find { it.containsTarget(target) }
                            ?.let { state.open(id, it.string("id")) }
                }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    children.forEach { child ->
                        FilterChip(
                            selected = child == current,
                            onClick = { state.open(id, child.string("id")) },
                            label = { Text(child.string("label")) },
                            enabled = active,
                        )
                    }
                }
                if (current != null) key(current.string("id")) { ReplyNode(current, state, active) }
            }
            "jump" ->
                TextButton({ state.target = node.string("target") }, enabled = active) {
                    Text(label)
                }
            "divider" -> HorizontalDivider()
            "spacer" -> Spacer(Modifier.height(12.dp))
            "text" -> SelectionContainer { Text(label, color = color) }
            "heading" ->
                Text(
                    label,
                    Modifier.semantics { heading() },
                    style = MaterialTheme.typography.titleMedium,
                    color = color,
                )
            "code" ->
                SelectionContainer { Text(label, fontFamily = FontFamily.Monospace, color = color) }
            "quote" -> SelectionContainer { Text("« $label »", color = color) }
            "badge",
            "callout" ->
                Surface(
                    shape = MaterialTheme.shapes.small,
                    color = MaterialTheme.colorScheme.surfaceContainerHighest,
                ) {
                    Text(
                        label,
                        Modifier.padding(8.dp),
                        color = color,
                        style =
                            if (kind == "badge") MaterialTheme.typography.labelMedium
                            else MaterialTheme.typography.bodyMedium,
                    )
                }
            "list" -> {
                Text(label, style = MaterialTheme.typography.titleSmall)
                node.getValue("items").jsonArray.forEach {
                    Text("• " + it.jsonPrimitive.content, color = color)
                }
            }
            "metric",
            "bar",
            "progress" -> {
                val numbers = replyNumbers()
                val value = node.getValue("value").displayValue(numbers)
                val unit = node.string("unit")
                Column(
                    Modifier.semantics(mergeDescendants = true) {
                        liveRegion = LiveRegionMode.Polite
                    }
                ) {
                    Text(label, style = MaterialTheme.typography.labelLarge)
                    Text(
                        "$value $unit".trimEnd(),
                        style = MaterialTheme.typography.titleLarge,
                        color = color,
                    )
                    if (kind != "metric" && node.number("value") != null) {
                        val fraction = node.number("value")!! / node.number("max")!!
                        LinearProgressIndicator(
                            progress = { fraction.toFloat() },
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Text(
                            "0 – ${node.getValue("max").displayValue(numbers)} $unit",
                            style = MaterialTheme.typography.labelSmall,
                        )
                    }
                    if ("detail" in node)
                        Text(node.string("detail"), style = MaterialTheme.typography.bodySmall)
                }
            }
            "sourceTree",
            "diff",
            "json",
            "logs",
            "visual",
            "media",
            "upload" -> ReplyInspection(node, state, active)
            "table",
            "chart" -> ReplyTable(node, state, active)
            else -> ReplyInput(node, state, active, error)
        }
        if ("help" in node) Text(node.string("help"), style = MaterialTheme.typography.bodySmall)
        if (error.isNotEmpty())
            Text(
                replyError(error, node.flag("customError")),
                color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall,
            )
    }
}
