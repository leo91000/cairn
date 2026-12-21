package build.cairn.app.ui

import android.text.Spanned
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.contextmenu.builder.item
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuItem
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuKeys
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuSession
import androidx.compose.foundation.text.contextmenu.modifier.appendTextContextMenuComponents
import androidx.compose.foundation.text.contextmenu.modifier.filterTextContextMenuComponents
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.*
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.Clipboard
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.zIndex
import io.noties.markwon.core.spans.LinkSpan

// The conversation history extends behind the header. Other Markdown surfaces
// use their own clipping bounds, including the expanded table dialog.
internal val LocalHistoryTopInRoot = compositionLocalOf { 0 }

private val plainNumber = Regex("""^[-+]?\d+(?:[.,]\d+)*%?$""")

// Signed numbers and a lone dash placeholder cannot call a function; keep them numeric.
private fun spreadsheetSafe(value: CharSequence): String {
    val field = value.toString()
    val trimmed = field.trim()
    val formula =
        trimmed != "-" &&
            !plainNumber.matches(trimmed) &&
            trimmed.firstOrNull() in listOf('=', '+', '-', '@', '＝', '＋', '－', '＠')
    return if (formula) "'$field" else field
}

// Quote every field, including embedded lines, and neutralise spreadsheet formulas.
internal fun tableCsv(rows: List<List<CharSequence>>) =
    rows.joinToString("\r\n") { row ->
        row.joinToString(",") { "\"" + spreadsheetSafe(it).replace("\"", "\"\"") + "\"" }
    }

// Spreadsheets split pasted HTML into cells; plain-text editors receive the CSV.
internal fun tableHtml(rows: List<List<CharSequence>>) =
    rows.withIndex().joinToString("", "<table>", "</table>") { (index, row) ->
        val tag = if (index == 0) "th" else "td"
        row.joinToString("", "<tr>", "</tr>") {
            "<$tag>" +
                android.text.TextUtils.htmlEncode(spreadsheetSafe(it)).replace("\n", "<br>") +
                "</$tag>"
        }
    }

// On a narrow pane, scale the columns so a boundary meets the right edge: the first
// view never ends on a sliver. Boundaries are rounded once, so pixel errors never add up.
internal fun tableWidths(weights: List<Int>, viewport: Float, minColumn: Float): List<Float> {
    val count = weights.size
    val slots = (viewport / minColumn).toInt().coerceAtLeast(1)
    val total = weights.sum().toFloat()
    val columns =
        if (count <= slots) {
            val minimum = viewport / slots
            val spare = viewport - minimum * count
            weights.map { minimum + spare * it / total }
        } else {
            val natural = viewport / slots * count
            val narrowest = weights.min() / total
            var best = natural
            var distance = Float.MAX_VALUE
            var edge = 0f
            for (weight in weights.dropLast(1)) {
                edge += weight / total
                val scaled = viewport / edge
                val change = kotlin.math.abs(kotlin.math.ln(scaled / natural))
                if (narrowest * scaled >= minColumn * 6 / 7 && change < distance) {
                    best = scaled
                    distance = change
                }
            }
            weights.map { best * it / total }
        }

    var edge = 0f
    var previous = 0f
    return columns.map {
        edge += it
        val bound = kotlin.math.round(edge)
        (bound - previous).also { previous = bound }
    }
}

@Composable
internal fun ReplyTable(rows: List<List<Spanned>>, streaming: Boolean, openLink: (String) -> Unit) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    var selected by rememberSaveable { mutableIntStateOf(-1) }
    val animate = streaming && LocalLiveMoments.current() && !animationsOff()
    val csv = remember(rows) { tableCsv(rows) }
    val html = remember(rows) { tableHtml(rows) }
    val askAbout = LocalSideQuestionAsk.current

    @Composable
    fun Panel(full: Boolean) {
        Column(if (full) Modifier.fillMaxSize().safeDrawingPadding() else Modifier.fillMaxWidth()) {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.End,
            ) {
                CopyButton("Copier CSV", csv, html = html)
                ActionIcon(
                    if (full) "Fermer le tableau" else "Agrandir le tableau",
                    if (full) CairnIcons.Close else CairnIcons.Expand,
                ) {
                    expanded = !full
                }
            }
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val density = androidx.compose.ui.platform.LocalDensity.current
                val viewport = maxWidth
                // Freeze the first sample until the header or viewport changes.
                val widths =
                    remember(rows.first().map { it.toString() }, maxWidth, density) {
                        val weights =
                            rows.first().mapIndexed { i, heading ->
                                (maxOf(
                                        heading.length,
                                        rows.getOrNull(1)?.getOrNull(i)?.length ?: 0,
                                    ) + 2)
                                    .coerceIn(9, 24)
                            }
                        with(density) {
                            tableWidths(weights, maxWidth.toPx(), 84.sp.toPx()).map { it.toDp() }
                        }
                    }
                val previousCount = remember { intArrayOf(rows.size) }
                SideEffect { previousCount[0] = rows.size }
                val scroll = rememberScrollState()
                val base =
                    if (full) MaterialTheme.colorScheme.surface
                    else MaterialTheme.colorScheme.background
                val readableTop = if (full) 0 else LocalHistoryTopInRoot.current
                var shift by remember { mutableFloatStateOf(0f) }
                var headerHeight by remember { mutableIntStateOf(0) }
                val view = if (full) Modifier.verticalScroll(rememberScrollState()) else Modifier
                TableSelection(askAbout) {
                    Column(
                        Modifier.fillMaxWidth()
                            .drawWithContent {
                                drawContent()
                                val fade = 16.dp.toPx()
                                // The fade starts after the pinned first column, or at the edge.
                                val x =
                                    if (widths.first() < viewport * 0.6f) widths.first().toPx()
                                    else 0f
                                if (scroll.canScrollForward)
                                    drawRect(
                                        Brush.horizontalGradient(
                                            listOf(base.copy(alpha = 0f), base),
                                            size.width - fade,
                                            size.width,
                                        ),
                                        Offset(size.width - fade, 0f),
                                        Size(fade, size.height),
                                    )
                                if (scroll.canScrollBackward)
                                    drawRect(
                                        Brush.horizontalGradient(
                                            listOf(base, base.copy(alpha = 0f)),
                                            x,
                                            x + fade,
                                        ),
                                        Offset(x, 0f),
                                        Size(fade, size.height),
                                    )
                            }
                            .horizontalScroll(scroll)
                            .testTag("markdown-table")
                            .then(view)
                            .onGloballyPositioned {
                                val clipped = it.boundsInWindow().top - it.positionInWindow().y
                                val obscured =
                                    if (readableTop > 0) readableTop - it.positionInRoot().y else 0f
                                shift =
                                    maxOf(clipped, obscured)
                                        .coerceIn(
                                            0f,
                                            (it.size.height - headerHeight)
                                                .coerceAtLeast(0)
                                                .toFloat(),
                                        )
                            }
                    ) {
                        rows.forEachIndexed { index, row ->
                            val header = index == 0
                            val background =
                                if (index == selected) MaterialTheme.colorScheme.secondaryContainer
                                else base
                            val rowModifier =
                                if (header)
                                    Modifier.zIndex(2f)
                                        .onSizeChanged { headerHeight = it.height }
                                        .graphicsLayer { translationY = shift }
                                else
                                    Modifier.rowArrival(animate && index >= previousCount[0])
                                        .clickable {
                                            selected = if (selected == index) -1 else index
                                        }
                            Column(
                                rowModifier
                                    .width(widths.reduce { a, b -> a + b })
                                    .background(background)
                            ) {
                                Row(Modifier.height(IntrinsicSize.Min)) {
                                    widths.forEachIndexed { i, width ->
                                        val cell = row.getOrNull(i)
                                        val pin = i == 0 && width < viewport * 0.6f
                                        Box(
                                            Modifier.width(width)
                                                .then(
                                                    if (header) Modifier.testTag("table-heading")
                                                    else Modifier
                                                )
                                                .fillMaxHeight()
                                                .then(
                                                    if (pin)
                                                        Modifier.zIndex(1f).graphicsLayer {
                                                            translationX = scroll.value.toFloat()
                                                        }
                                                    else Modifier
                                                )
                                                .background(background)
                                                .padding(horizontal = 7.dp, vertical = 10.dp)
                                        ) {
                                            if (cell != null)
                                                GridText(
                                                    cell,
                                                    animate,
                                                    index >= previousCount[0],
                                                    header || i == 0,
                                                    openLink,
                                                )
                                        }
                                    }
                                }
                                if (index < rows.lastIndex)
                                    HorizontalDivider(
                                        color =
                                            MaterialTheme.colorScheme.outlineVariant.copy(
                                                alpha = 0.55f
                                            )
                                    )
                            }
                        }
                    }
                }
            }
        }
    }
    Panel(false)
    if (expanded)
        Dialog(
            onDismissRequest = { expanded = false },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Surface(Modifier.fillMaxSize()) { Panel(true) }
        }
}

/** The web's `--duration-quick`: a row added to a table being written comes into place. */
internal const val TABLE_ROW_ARRIVAL_MS = 160

/**
 * A row added to a table being written fades in as it rises the last 4 dp into place, as on the
 * web. Rows shown with the table stay still. Compose scales the tween by the system animator
 * duration scale, so turning animations off shows the row at once.
 */
@Composable
private fun Modifier.rowArrival(arriving: Boolean): Modifier {
    val entrance = remember { Animatable(if (arriving) 0f else 1f) }
    LaunchedEffect(Unit) {
        if (entrance.value < 1f)
            entrance.animateTo(1f, tween(TABLE_ROW_ARRIVAL_MS, easing = ArrivalEasing))
    }
    // Its frames only redraw the row's layer; the row recomposes once, when it comes to rest.
    val resting by remember { derivedStateOf { entrance.value >= 1f } }
    if (resting) return this

    val rise = with(androidx.compose.ui.platform.LocalDensity.current) { 4.dp.toPx() }
    return graphicsLayer {
        alpha = entrance.value
        translationY = rise * (1f - entrance.value)
    }
}

// Keep the Markdown emphasis Markwon rendered into the cell: bold, italic, code, strikethrough.
private fun AnnotatedString.Builder.inlineStyles(
    cell: Spanned,
    accent: androidx.compose.ui.graphics.Color,
) {
    for (span in cell.getSpans(0, cell.length, Any::class.java)) {
        val style =
            when (span) {
                is io.noties.markwon.core.spans.StrongEmphasisSpan ->
                    SpanStyle(fontWeight = FontWeight.Bold)
                is io.noties.markwon.core.spans.EmphasisSpan ->
                    SpanStyle(fontStyle = androidx.compose.ui.text.font.FontStyle.Italic)
                is io.noties.markwon.core.spans.CodeSpan ->
                    SpanStyle(
                        fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
                        background = accent.copy(alpha = 0.12f),
                    )
                is android.text.style.StrikethroughSpan ->
                    SpanStyle(textDecoration = TextDecoration.LineThrough)
                else -> null
            } ?: continue
        addStyle(style, cell.getSpanStart(span), cell.getSpanEnd(span))
    }
}

@Composable
private fun GridText(
    cell: Spanned,
    streaming: Boolean,
    arriving: Boolean,
    strong: Boolean,
    openLink: (String) -> Unit,
) {
    val ink = MaterialTheme.colorScheme.onSurface
    val accent = MaterialTheme.colorScheme.primary
    val currentOpen by rememberUpdatedState(openLink)
    val raw = cell.toString()
    val shown =
        remember(cell, accent) {
            buildAnnotatedString {
                append(raw)
                inlineStyles(cell, accent)
                for (link in cell.getSpans(0, cell.length, LinkSpan::class.java)) {
                    val style =
                        TextLinkStyles(
                            SpanStyle(color = accent, textDecoration = TextDecoration.Underline)
                        )
                    addLink(
                        LinkAnnotation.Clickable(link.link, style) { currentOpen(link.link) },
                        cell.getSpanStart(link),
                        cell.getSpanEnd(link),
                    )
                }
            }
        }
    val previous = remember { arrayOf(if (arriving && streaming) "" else raw) }
    val prefix = remember(raw) { previous[0] }
    SideEffect { previous[0] = raw }
    val opacity = remember { Animatable(if (arriving && streaming) 0.35f else 1f) }
    LaunchedEffect(raw) {
        if (streaming && raw.startsWith(prefix) && raw.length > prefix.length) {
            opacity.snapTo(0.35f)
            opacity.animateTo(1f, tween(150))
        } else opacity.snapTo(1f)
    }
    Text(
        if (opacity.value < 1f && raw.startsWith(prefix) && raw.length > prefix.length)
            buildAnnotatedString {
                append(shown)
                addStyle(
                    SpanStyle(color = ink.copy(alpha = opacity.value)),
                    prefix.length,
                    raw.length,
                )
                // A link fades from its own colour.
                for (link in cell.getSpans(0, cell.length, LinkSpan::class.java)) {
                    val start = maxOf(prefix.length, cell.getSpanStart(link))
                    val end = cell.getSpanEnd(link)
                    if (start < end)
                        addStyle(SpanStyle(color = accent.copy(alpha = opacity.value)), start, end)
                }
            }
        else shown,
        color = ink,
        style = MaterialTheme.typography.bodyLarge,
        fontWeight = if (strong) FontWeight.SemiBold else FontWeight.Normal,
    )
}

// Copy routes through the clipboard; asking captures that copy instead of replacing
// the reader's clipboard, so table cells offer the same actions as reply text.
private class CapturingClipboard(private val system: Clipboard) : Clipboard {
    var capture: ((String) -> Unit)? = null

    override suspend fun getClipEntry() = system.getClipEntry()

    override suspend fun setClipEntry(clipEntry: ClipEntry?) {
        val target = capture ?: return system.setClipEntry(clipEntry)
        capture = null
        val quote = clipEntry?.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text
        quote?.toString()?.trim()?.takeIf { it.isNotEmpty() }?.let(target)
    }

    override val nativeClipboard
        get() = system.nativeClipboard
}

private object AskAboutSelection

@Composable
private fun TableSelection(askAbout: ((String) -> Unit)?, content: @Composable () -> Unit) {
    val system = LocalClipboard.current
    val clipboard = remember(system) { CapturingClipboard(system) }
    // Filters run after every component is collected, so the item reads the copy at click time.
    val copy = remember { arrayOfNulls<TextContextMenuSession.() -> Unit>(1) }
    val menu =
        if (askAbout == null) Modifier
        else
            Modifier.filterTextContextMenuComponents {
                    if (it is TextContextMenuItem && it.key == TextContextMenuKeys.CopyKey)
                        copy[0] = it.onClick
                    true
                }
                .appendTextContextMenuComponents {
                    item(AskAboutSelection, "Demander à côté") {
                        copy[0]?.let { selectionCopy ->
                            clipboard.capture = askAbout
                            selectionCopy()
                        }
                        close()
                    }
                }
    CompositionLocalProvider(LocalClipboard provides clipboard) {
        SelectionContainer(menu) { content() }
    }
}
