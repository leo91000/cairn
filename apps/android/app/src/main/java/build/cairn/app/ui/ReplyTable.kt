package build.cairn.app.ui

import android.text.Spanned
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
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

internal fun tableCsv(rows: List<List<CharSequence>>) =
    rows.joinToString("\r\n") { row ->
        row.joinToString(",") { value ->
            val field = value.toString()
            val prefix =
                if (
                    field.trimStart().firstOrNull() in
                        listOf('=', '+', '-', '@', '＝', '＋', '－', '＠')
                )
                    "'"
                else ""
            "\"" + prefix + field.replace("\"", "\"\"") + "\""
        }
    }

@Composable
internal fun ReplyTable(rows: List<List<Spanned>>, streaming: Boolean, openLink: (String) -> Unit) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    var selected by rememberSaveable { mutableIntStateOf(-1) }
    val csv = remember(rows) { tableCsv(rows) }

    @Composable
    fun Panel(full: Boolean) {
        Column(if (full) Modifier.fillMaxSize().safeDrawingPadding() else Modifier.fillMaxWidth()) {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.End,
            ) {
                CopyButton("Copier CSV", csv)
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
                val count = rows.first().size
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
                        val minColumn = with(density) { 84.sp.toDp() }
                        val minimum = maxWidth / (maxWidth / minColumn).toInt().coerceAtLeast(1)
                        val spare = (maxWidth - minimum * count).coerceAtLeast(0.dp)
                        val sum = weights.sum()
                        weights.map {
                            minimum +
                                spare * (it.toFloat() / sum) +
                                if (spare.value == 0f) ((it - 9) * 5).dp else 0.dp
                        }
                    }
                val previousCount = remember { intArrayOf(rows.size) }
                SideEffect { previousCount[0] = rows.size }
                val scroll = rememberScrollState()
                val base =
                    if (full) MaterialTheme.colorScheme.surface
                    else MaterialTheme.colorScheme.background
                var shift by remember { mutableFloatStateOf(0f) }
                var headerHeight by remember { mutableIntStateOf(0) }
                val view = if (full) Modifier.verticalScroll(rememberScrollState()) else Modifier
                Column(
                    Modifier.fillMaxWidth()
                        .drawWithContent {
                            drawContent()
                            val fade = 16.dp.toPx()
                            val x = widths.first().toPx()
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
                            shift =
                                clipped.coerceIn(
                                    0f,
                                    (it.size.height - headerHeight).coerceAtLeast(0).toFloat(),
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
                                Modifier.clickable {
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
                                                streaming,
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
                                        MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.55f)
                                )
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
            }
        else shown,
        color = ink,
        style = MaterialTheme.typography.bodyLarge,
        fontWeight = if (strong) FontWeight.SemiBold else FontWeight.Normal,
    )
}
