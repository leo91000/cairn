@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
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
    val palette = replyPalette()
    val color =
        when (node.string("tone")) {
            "accent" -> MaterialTheme.colorScheme.primary
            "warning" -> palette.peach.ink
            else -> MaterialTheme.colorScheme.onSurface
        }
    // As on the web: a warning is sun; other badges are sky and other callouts lilac.
    val warning = node.string("tone") == "warning"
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
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (children.isNotEmpty() && label.isNotEmpty() && kind != "details")
            Text(label, Modifier.semantics { heading() }, color = color, style = replyHeading(15))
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
            "card" -> ReplyCard { ReplyNodes(children, state, active) }
            "details" -> {
                val open = state.section()[id] == "open"
                LaunchedEffect(target) {
                    if (target != null && target != id && node.containsTarget(target))
                        state.open(id, "open")
                }
                ReplyDisclosure(
                    (if (open) "Masquer " else "Afficher ") + label.ifBlank { "les détails" },
                    open,
                    { state.open(id, if (open) "" else "open") },
                    enabled = active,
                ) {
                    ReplyNodes(children, state, active)
                }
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
                ReplySegmented {
                    children.forEach { child ->
                        ReplyChoice(
                            child.string("label"),
                            child == current,
                            { state.open(id, child.string("id")) },
                            enabled = active,
                            segmented = true,
                            tab = true,
                        )
                    }
                }
                if (current != null) key(current.string("id")) { ReplyNode(current, state, active) }
            }
            "jump" ->
                ReplyButton(
                    label,
                    { state.target = node.string("target") },
                    style = ReplyButtonStyle.Quiet,
                    icon = "↪",
                    enabled = active,
                )
            "divider" -> HorizontalDivider(color = palette.line)
            "spacer" -> Spacer(Modifier.height(12.dp))
            "text" -> SelectionContainer { Text(label, color = color) }
            "heading" ->
                Text(
                    label,
                    Modifier.semantics { heading() },
                    style = replyHeading(17),
                    color = color,
                )
            "code" ->
                SelectionContainer {
                    Text(
                        label,
                        Modifier.fillMaxWidth()
                            .background(palette.inset, ReplyFieldShape)
                            .border(1.dp, palette.line, ReplyFieldShape)
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                        fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.bodySmall,
                        color = color,
                    )
                }
            "quote" ->
                SelectionContainer {
                    Text(
                        "« $label »",
                        Modifier.fillMaxWidth()
                            .background(palette.inset, ReplyFieldShape)
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                        color = color,
                        fontStyle = FontStyle.Italic,
                    )
                }
            "badge" -> ReplyPill(label, if (warning) palette.sun else palette.sky)
            "callout" ->
                ReplyCallout(
                    label,
                    if (warning) palette.sun else palette.lilac,
                    icon = if (warning) "⚠️" else "💡",
                )
            "list" -> {
                Text(label, style = MaterialTheme.typography.titleSmall)
                node.getValue("items").jsonArray.forEach {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        ReplyIcon("•", style = LocalTextStyle.current.copy(color = palette.accent))
                        Text(it.jsonPrimitive.content, color = color)
                    }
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
                    },
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            label,
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.labelLarge,
                            color = palette.ink,
                        )
                        ReplyMetricValue(
                            "$value $unit".trimEnd(),
                            if (node.string("tone") == "warning") palette.peach else palette.sky,
                        )
                    }
                    if (kind != "metric" && node.number("value") != null) {
                        ReplyProgress(
                            node.number("value")!!.toFloat(),
                            node.number("max")!!.toFloat(),
                        )
                        Text(
                            "0 – ${node.getValue("max").displayValue(numbers)} $unit",
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.muted,
                        )
                    }
                    if ("detail" in node)
                        Text(
                            node.string("detail"),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.muted,
                        )
                }
            }
            "sourceTree",
            "diff",
            "json",
            "logs",
            "visual",
            "media",
            "upload" -> ReplyInspection(node, state, active)
            "map",
            "trace",
            "machine" -> ReplyExplorer(node, state, active)
            "table",
            "chart" -> ReplyTable(node, state, active)
            else -> ReplyInput(node, state, active, error)
        }
        if ("help" in node)
            Text(
                node.string("help"),
                style = MaterialTheme.typography.bodySmall,
                color = palette.muted,
            )
        if (error.isNotEmpty())
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                ReplyIcon(
                    "•",
                    style = MaterialTheme.typography.bodySmall.copy(color = palette.peach.ink),
                )
                Text(
                    replyError(error, node.flag("customError")),
                    color = palette.peach.ink,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
    }
}

/** A metric value in a pill that "pops" when it changes, unless animations are off. */
@Composable
private fun ReplyMetricValue(text: String, tone: ReplyTone) {
    val scale = remember { Animatable(1f) }
    var shown by remember { mutableStateOf(text) }
    val motion = replyMotion()
    LaunchedEffect(text) {
        if (text == shown) return@LaunchedEffect
        shown = text
        if (motion) {
            scale.snapTo(1.06f)
            scale.animateTo(1f, tween(200))
        }
    }
    Text(
        text,
        Modifier.graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
            }
            .background(tone.background, CircleShape)
            .padding(horizontal = 12.dp, vertical = 4.dp),
        style = replyHeading(18),
        color = tone.ink,
    )
}
