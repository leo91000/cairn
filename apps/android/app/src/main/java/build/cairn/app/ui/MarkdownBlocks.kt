package build.cairn.app.ui

import android.animation.ValueAnimator
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.text.Selection
import android.text.Spannable
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.SpannedString
import android.text.TextPaint
import android.text.method.LinkMovementMethod
import android.text.style.CharacterStyle
import android.text.style.ClickableSpan
import android.text.style.LeadingMarginSpan
import android.view.ActionMode
import android.view.Menu
import android.view.MenuItem
import android.view.MotionEvent
import android.view.View
import android.widget.TextView
import androidx.compose.runtime.*
import build.cairn.app.diagnostics.PerfOperation
import build.cairn.app.diagnostics.Performance
import io.noties.markwon.Markwon
import io.noties.markwon.core.spans.BulletListItemSpan
import io.noties.markwon.core.spans.CodeBlockSpan
import io.noties.markwon.core.spans.OrderedListItemSpan
import io.noties.markwon.ext.tables.TableRowSpan
import io.noties.markwon.ext.tables.TableSpan
import io.noties.markwon.ext.tables.TableTheme
import kotlinx.coroutines.flow.first
import org.commonmark.ext.gfm.strikethrough.StrikethroughExtension
import org.commonmark.ext.gfm.tables.TableBlock
import org.commonmark.ext.gfm.tables.TableCell
import org.commonmark.ext.gfm.tables.TablesExtension
import org.commonmark.node.AbstractVisitor
import org.commonmark.node.BlockQuote
import org.commonmark.node.CustomBlock
import org.commonmark.node.Document
import org.commonmark.node.FencedCodeBlock
import org.commonmark.node.HardLineBreak
import org.commonmark.node.HtmlInline
import org.commonmark.node.Image
import org.commonmark.node.IndentedCodeBlock
import org.commonmark.node.Link
import org.commonmark.node.ListBlock
import org.commonmark.node.ListItem
import org.commonmark.node.Node
import org.commonmark.node.Paragraph
import org.commonmark.node.Text
import org.commonmark.renderer.html.HtmlRenderer

/** A rendered group is immutable and shared with the UI until its parsed content changes. */
private val lineBreak = Regex("""(?i)<br\s*/?>""")

/** Nested fences, streamed diagrams and indented code can share a block with prose. */
internal fun MarkdownBlock.endsInProse(): Boolean {
    val last = text.indexOfLast { !it.isWhitespace() }
    return last >= 0 && text.getSpans(last, last + 1, CodeBlockSpan::class.java).isEmpty()
}

internal class MarkdownBlock(
    val signature: String,
    val text: Spanned,
    val tableColumns: Int = 0,
    val grid: List<List<Spanned>>? = null,
    /** A closed Mermaid fence, drawn natively instead of its code. */
    val diagram: DiagramRender? = null,
    val artifact: ArtifactSpan? = null,
    val codeLanguage: String? = null,
    val sourceLink: String? = null,
)

/**
 * Parse the full document so references, unfinished fences and lists stay correct. Render small
 * groups of complete top-level nodes, retaining unchanged groups. HTML is only a canonical AST
 * fingerprint (never displayed or loaded in a WebView). Each instance belongs to one sequential
 * background collector.
 */
internal class MarkdownBlocks(
    private val markwon: Markwon,
    measure: TextMeasure = TextMeasure { text, size, _ -> text.length * size * 0.56 },
    private val reply: Boolean = false,
) {
    private val signatures =
        HtmlRenderer.builder()
            .extensions(listOf(TablesExtension.create(), StrikethroughExtension.create()))
            .build()
    private val diagrams = DiagramCache(measure)

    private class Group(val signature: String, val blocks: List<MarkdownBlock>)

    private var previous = emptyList<Group>()

    // A standalone label can be a source chip. Inline links, rich labels, images
    // and links to Cairn files keep their normal Markdown handling.
    private fun sourceLink(node: Node): String? {
        if (node !is Paragraph || node.firstChild !== node.lastChild) return null
        val link = node.firstChild as? Link ?: return null
        if (link.firstChild !== link.lastChild) return null
        val label = (link.firstChild as? Text)?.literal ?: return null
        val url = link.destination
        if (label.length !in 1..36 || label == url || "/artifacts/" in url) return null
        return url.takeIf { it.startsWith("https://") || it.startsWith("http://") }
    }

    // The streaming tail stays an inline link: its next words would turn a pill back.
    private fun standalone(node: Node, live: Boolean): Boolean =
        reply &&
            (node is FencedCodeBlock && !isDiagramLanguage(fenceLanguage(node.info)) ||
                sourceLink(node) != null && !(live && node.next == null))

    fun render(content: String, live: Boolean = false): List<MarkdownBlock> =
        Performance.measure(PerfOperation.MARKDOWN) {
            val document = markwon.parse(content)
            // A Mermaid fence still streaming stays code until its closing fence arrives, so
            // drawings never flicker. Its group's signature changes once the fence closes.
            val streaming = streamingFence(document, content)
            var streamingTop: Node? = streaming
            while (streamingTop != null && streamingTop.parent !== document) streamingTop =
                streamingTop.parent
            val result = mutableListOf<Group>()
            var node = document.firstChild
            while (node != null) {
                val group = Document()
                val separate = standalone(node, live)
                var count = 0
                var open = false
                // Fixed groups keep already displayed boundaries stable while appending.
                while (node != null && count < 8) {
                    if (count > 0 && (separate || standalone(node, live))) break
                    val next = node.next
                    open = open || node === streamingTop
                    group.appendChild(node)
                    node = next
                    count++
                }
                val signature =
                    signatures.render(group) +
                        when {
                            open -> "\u0000streaming"
                            separate -> "\u0000standalone"
                            else -> ""
                        }
                val cached = previous.getOrNull(result.size)
                result.add(
                    if (cached?.signature == signature) cached
                    else if (separate) {
                        val item = group.firstChild
                        val block =
                            if (item is FencedCodeBlock) {
                                val language =
                                    fenceLanguage(item.info).orEmpty().take(32).ifBlank { "Code" }
                                MarkdownBlock(
                                    signature,
                                    SpannedString(item.literal.removeSuffix("\n")),
                                    codeLanguage = language,
                                )
                            } else {
                                MarkdownBlock(
                                    signature,
                                    markwon.render(group),
                                    sourceLink = sourceLink(item),
                                )
                            }
                        Group(signature, listOf(block))
                    } else Group(signature, renderGroup(group, signature, streaming))
                )
            }
            previous = result
            result.flatMap { it.blocks }
        }

    /**
     * The document's trailing Mermaid fence while its closing fence has not arrived. Only the last
     * block can still be streaming; earlier fences were closed by later content.
     */
    private fun streamingFence(document: Node, content: String): FencedCodeBlock? {
        var node = document.lastChild
        while (node is BlockQuote || node is ListBlock || node is ListItem) node = node.lastChild
        val fence = node as? FencedCodeBlock ?: return null
        if (!isDiagramLanguage(fenceLanguage(fence.info))) return null
        // A real closing delimiter is present in raw Markdown but excluded from its parsed literal.
        fun trailingFences(text: String): Int {
            var count = 0
            var end = text.length
            while (end > 0) {
                val start = text.lastIndexOf('\n', end - 1)
                val line = text.substring(start + 1, end).trimStart(' ', '\t', '>').trim()
                end = start
                if (line.isEmpty()) continue
                if (line.length < fence.fenceLength || line.any { it != fence.fenceChar }) break
                count++
            }
            return count
        }
        // Literal lines may themselves end with indented ticks; count the entire trailing run.
        val closed = trailingFences(content) > trailingFences(fence.literal)
        return fence.takeUnless { closed }
    }

    /**
     * Split rendered spans, so tables at any nesting depth scroll without widening prose and closed
     * Mermaid fences become drawings between the text around them.
     */
    private fun renderGroup(
        group: Document,
        signature: String,
        streaming: FencedCodeBlock?,
    ): List<MarkdownBlock> {
        val text = markwon.render(group)
        val tables =
            text.getSpans(0, text.length, TableSpan::class.java).sortedBy { text.getSpanStart(it) }
        val codes =
            text.getSpans(0, text.length, CodeBlockSpan::class.java).sortedBy {
                text.getSpanStart(it)
            }
        val images = text.getSpans(0, text.length, ArtifactSpan::class.java)
        if (images.isEmpty() && tables.isEmpty() && codes.isEmpty())
            return listOf(MarkdownBlock(signature, text))

        val columns = mutableListOf<Int>()
        val gridNodes = mutableListOf<TableBlock>()
        // Markwon stores cell spans inside TableRowSpan. Keep the labels in the cells and
        // place their tappable previews immediately below the corresponding table.
        val tableMedia = mutableMapOf<Int, MutableList<MarkdownBlock>>()
        // One entry per code block, in document order like their spans.
        val fences = mutableListOf<DiagramRender?>()
        group.accept(
            object : AbstractVisitor() {
                private var insideTable = false

                override fun visit(image: Image) {
                    if (!insideTable) return
                    val label = markwon.render(image)
                    val artifact =
                        label.getSpans(0, label.length, ArtifactSpan::class.java).firstOrNull()
                            ?: return
                    val table = columns.lastIndex
                    val figures = tableMedia.getOrPut(table) { mutableListOf() }
                    figures.add(
                        MarkdownBlock(
                            "$signature#table$table-image${figures.size}",
                            label,
                            artifact = artifact,
                        )
                    )
                }

                override fun visit(block: CustomBlock) {
                    if (block is TableBlock) {
                        var cell = block.firstChild
                        while (cell != null && cell !is TableCell) cell = cell.firstChild
                        var count = 0
                        while (cell != null) {
                            count++
                            cell = cell.next
                        }
                        columns.add(count)
                        gridNodes.add(block)
                        insideTable = true
                    }
                    visitChildren(block)
                    if (block is TableBlock) insideTable = false
                }

                override fun visit(block: FencedCodeBlock) {
                    fences.add(
                        if (block === streaming || !isDiagramLanguage(fenceLanguage(block.info)))
                            null
                        else diagrams.render(block.literal.orEmpty().removeSuffix("\n"))
                    )
                }

                override fun visit(block: IndentedCodeBlock) {
                    fences.add(null)
                }
            }
        )
        val drawings =
            if (fences.size == codes.size)
                codes.zip(fences).mapNotNull { (span, diagram) -> diagram?.let { span to it } }
            else emptyList()
        if (images.isEmpty() && tables.isEmpty() && drawings.isEmpty())
            return listOf(MarkdownBlock(signature, text))

        // The normal Markwon render and media traversal are complete. Reuse its
        // inline renderer for cells without reparsing Markdown or duplicating URLs.
        fun grid(table: TableBlock): List<List<Spanned>> {
            val result = mutableListOf<List<Spanned>>()
            var section = table.firstChild
            while (section != null) {
                var row = section.firstChild
                while (row != null) {
                    var cell = row.firstChild
                    val values = mutableListOf<Spanned>()
                    while (cell != null) {
                        val paragraph = Paragraph()
                        while (cell.firstChild != null) {
                            val child = cell.firstChild
                            // A `<br>` is a line inside the cell, as on the web.
                            if (child is HtmlInline && lineBreak.matches(child.literal)) {
                                child.unlink()
                                paragraph.appendChild(HardLineBreak())
                            } else paragraph.appendChild(child)
                        }
                        values.add(markwon.render(paragraph))
                        cell = cell.next
                    }
                    if (values.isNotEmpty()) result.add(values)
                    row = row.next
                }
                section = section.next
            }
            return result
        }

        val blocks = mutableListOf<MarkdownBlock>()
        var tableIndex = 0
        fun append(
            from: Int,
            to: Int,
            tableColumns: Int = 0,
            diagram: DiagramRender? = null,
            artifact: ArtifactSpan? = null,
        ) {
            var start = from
            var end = to
            while (start < end && text[start] == '\n') start++
            while (end > start && text[end - 1] == '\n') end--
            if (start == end && diagram == null) return
            val part = SpannableStringBuilder(text, start, end)
            // Continued list items retain indentation without repeating a bullet or number.
            for (span in text.getSpans(start, end, LeadingMarginSpan::class.java)) {
                if (
                    text.getSpanStart(span) < start &&
                        (span is BulletListItemSpan || span is OrderedListItemSpan)
                ) {
                    part.removeSpan(span)
                    part.setSpan(
                        LeadingMarginSpan.Standard(span.getLeadingMargin(false)),
                        0,
                        minOf(end, text.getSpanEnd(span)) - start,
                        Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
                    )
                }
            }
            blocks.add(
                MarkdownBlock(
                    "$signature#${blocks.size}",
                    part,
                    tableColumns,
                    if (reply && tableColumns > 0)
                        grid(gridNodes[tableIndex]).takeIf { it.isNotEmpty() }
                    else null,
                    diagram,
                    artifact,
                )
            )
        }
        class Part(
            val start: Int,
            val end: Int,
            val columns: Int,
            val diagram: DiagramRender?,
            val artifact: ArtifactSpan? = null,
        )
        val parts =
            (tables.mapIndexed { index, table ->
                    Part(text.getSpanStart(table), text.getSpanEnd(table), columns[index], null)
                } +
                    drawings.map { (span, diagram) ->
                        Part(text.getSpanStart(span), text.getSpanEnd(span), 0, diagram)
                    } +
                    images.map { span ->
                        Part(text.getSpanStart(span), text.getSpanEnd(span), 0, null, span)
                    })
                .sortedBy { it.start }
        var start = 0
        for (part in parts) {
            if (part.start < start) continue
            append(start, part.start)
            append(part.start, part.end, part.columns, part.diagram, part.artifact)
            if (part.columns > 0) blocks.addAll(tableMedia[tableIndex++].orEmpty())
            start = part.end
        }
        append(start, text.length)
        return blocks
    }
}

internal fun markdownTableTheme(context: Context): TableTheme =
    TableTheme.buildWithDefaults(context)
        .tableCellPadding((8 * context.resources.displayMetrics.density).toInt())
        .tableBorderWidth(0)
        // Markwon treats zero as a request for its default zebra stripes.
        .tableOddRowBackgroundColor(0x00ffffff)
        .build()

/** Draw-only span. Fading a fragment must never change line breaks or the scroll position. */
private class Arrival : CharacterStyle() {
    var opacity = 0.25f

    override fun updateDrawState(paint: TextPaint) {
        paint.alpha = (paint.alpha * opacity).toInt()
    }
}

/** The trailing edge of an RTL paragraph is on the left of its final glyph. */
internal fun caretLeft(
    lines: android.text.Layout,
    end: Int,
    density: Float,
    padding: Int,
    width: Int,
): Float {
    val rtl = lines.getParagraphDirection(lines.getLineForOffset(end)) < 0
    val caretWidth = 2 * density
    val gap = 3 * density
    val offset = if (rtl) -gap - caretWidth else gap
    return (padding + lines.getPrimaryHorizontal(end) + offset).coerceIn(
        0f,
        (width - caretWidth).coerceAtLeast(0f),
    )
}

// Keep whole-document clipboard transactions within the same budget as the rule editor.
internal const val DOCUMENT_COPY_LIMIT = 320_000

/** Binding an unchanged group must not call TextView.setText or request a new text layout. */
internal class MarkdownTextView(context: Context, copyText: (() -> String)? = null) :
    TextView(context) {
    private var bound: MarkdownBlock? = null
    /** Asks a side question about the selected passage, while the agent works on a reply. */
    var askAbout: ((String) -> Unit)? = null

    init {
        textSize = 16f
        setLineSpacing(0f, 1.2f)
        includeFontPadding = false
        setTextIsSelectable(true)
        // Selectable text installs ArrowKeyMovementMethod, so Markwon's default
        // (only installed when movementMethod is null) never handles link taps.
        movementMethod =
            object : LinkMovementMethod() {
                override fun onTouchEvent(
                    widget: TextView,
                    buffer: Spannable,
                    event: MotionEvent,
                ): Boolean =
                    tableLink(widget, buffer, event) || super.onTouchEvent(widget, buffer, event)
            }
        if (copyText != null)
            customSelectionActionModeCallback =
                object : ActionMode.Callback {
                    private val copyAll = View.generateViewId()
                    private val askSelection = View.generateViewId()

                    override fun onCreateActionMode(mode: ActionMode, menu: Menu): Boolean {
                        if (askAbout != null)
                            menu.add(Menu.NONE, askSelection, Menu.NONE, "Demander à côté")
                        if (copyText().length <= DOCUMENT_COPY_LIMIT)
                            menu.add(Menu.NONE, copyAll, Menu.NONE, "Copier tout le texte")
                        return true
                    }

                    override fun onPrepareActionMode(mode: ActionMode, menu: Menu) = false

                    override fun onActionItemClicked(mode: ActionMode, item: MenuItem): Boolean {
                        if (item.itemId == askSelection) {
                            val start = minOf(selectionStart, selectionEnd).coerceAtLeast(0)
                            val end = maxOf(selectionStart, selectionEnd).coerceAtMost(text.length)
                            val quote = text.subSequence(start, end).toString().trim()
                            mode.finish()
                            if (quote.isNotEmpty()) askAbout?.invoke(quote)
                            return true
                        }
                        if (item.itemId != copyAll) return false
                        // A streaming reply can grow while the selection menu is open.
                        val document = copyText()
                        if (document.length <= DOCUMENT_COPY_LIMIT)
                            context
                                .getSystemService(ClipboardManager::class.java)
                                .setPrimaryClip(ClipData.newPlainText("Cairn", document))
                        mode.finish()
                        return true
                    }

                    override fun onDestroyActionMode(mode: ActionMode) = Unit
                }
    }

    // Markwon only supports a full grid. Draw separators at measured row boundaries
    // so wrapped cells and large fonts retain the same spacing as short rows.
    private val divider by lazy {
        Paint().apply { strokeWidth = resources.displayMetrics.density }
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        drawCaret(canvas)
        if (bound?.tableColumns == 0) return
        val lines = layout ?: return
        divider.color = currentTextColor
        divider.alpha = 35
        for (line in 1 until lines.lineCount) {
            val y = totalPaddingTop + lines.getLineTop(line).toFloat()
            canvas.drawLine(0f, y, width.toFloat(), y, divider)
        }
    }

    /**
     * The caret after the last words of a reply being written: fully shown while it streams, then
     * fading for a moment once the reply is complete. It is drawn over the text, never part of it,
     * so selecting or copying the reply never includes it. As on the web, it holds still.
     */
    internal var caretAlpha = 0f
        private set

    private var caretFade: ValueAnimator? = null

    internal val caretFading
        get() = caretFade?.isRunning == true

    private val caretPaint by lazy { Paint(Paint.ANTI_ALIAS_FLAG) }

    /**
     * Shows the caret while [live]. Otherwise it leaves: with a short fade when the reply has just
     * been completed ([fade]), at once when the text moved on to a following block or when the
     * system turned animations off.
     */
    fun showCaret(live: Boolean, fade: Boolean) {
        if (live) {
            caretFade?.cancel()
            caretFade = null
            if (caretAlpha != 1f) {
                caretAlpha = 1f
                invalidate()
            }
            return
        }

        if (caretAlpha == 0f || caretFade != null) return
        if (!fade || !ValueAnimator.areAnimatorsEnabled()) {
            caretAlpha = 0f
            invalidate()
            return
        }

        caretFade =
            ValueAnimator.ofFloat(caretAlpha, 0f).apply {
                duration = CARET_FADE_MS
                addUpdateListener {
                    caretAlpha = it.animatedValue as Float
                    invalidate()
                }
                start()
            }
    }

    private fun drawCaret(canvas: Canvas) {
        if (caretAlpha <= 0f) return
        val lines = layout ?: return
        val end = text.trimEnd().length
        val line = lines.getLineForOffset(end)
        val density = resources.displayMetrics.density
        val width = 2 * density
        val x = caretLeft(lines, end, density, totalPaddingLeft, this.width)
        val baseline = totalPaddingTop + lines.getLineBaseline(line).toFloat()
        val height = textSize * 1.1f
        caretPaint.color = currentTextColor
        caretPaint.alpha = (255 * 0.55f * caretAlpha).toInt()
        canvas.drawRoundRect(
            x,
            baseline + 0.2f * textSize - height,
            x + width,
            baseline + 0.2f * textSize,
            density,
            density,
            caretPaint,
        )
    }

    /** Markwon's table hit test omits the leading margin and the cell's drawing offsets. */
    private fun tableLink(widget: TextView, buffer: Spannable, event: MotionEvent): Boolean {
        if (event.action != MotionEvent.ACTION_UP) return false
        val layout = widget.layout ?: return false
        val y = event.y - widget.totalPaddingTop + widget.scrollY
        if (y < 0 || y >= layout.height) return false
        val line = layout.getLineForVertical(y.toInt())
        val row =
            buffer
                .getSpans(
                    layout.getLineStart(line),
                    layout.getLineEnd(line),
                    TableRowSpan::class.java,
                )
                .firstOrNull() ?: return false
        // Cell layouts are created on the first draw, which may still be pending.
        val width = runCatching { row.cellWidth() }.getOrDefault(0)
        if (width <= 0) return false
        val x =
            event.x - widget.totalPaddingLeft + widget.scrollX -
                layout.getPrimaryHorizontal(buffer.getSpanStart(row))
        if (x < 0) return false
        val cell = row.findLayoutForHorizontalOffset(x.toInt()) ?: return false
        val padding = markdownTableTheme(context).tableCellPadding()
        val rowHeight =
            (0 until (bound?.tableColumns ?: 0)).maxOfOrNull {
                row.findLayoutForHorizontalOffset(it * width)!!.height
            } ?: return false
        // TableRowSpan draws each cell after this additional quarter of the row's spare height.
        val spare = (layout.getLineBottom(line) - layout.getLineTop(line) - rowHeight) / 4
        val cellY = y - layout.getLineTop(line) - padding - spare
        val cellX = x % width - padding
        if (cellY < 0 || cellY >= cell.height) return false
        val cellLine = cell.getLineForVertical(cellY.toInt())
        if (cellX < cell.getLineLeft(cellLine) || cellX > cell.getLineRight(cellLine)) return false
        val offset = cell.getOffsetForHorizontal(cellLine, cellX)
        val text = cell.text as? Spanned ?: return false
        val link =
            text.getSpans(offset, offset, ClickableSpan::class.java).firstOrNull() ?: return false
        link.onClick(widget)
        return true
    }

    private var arrival: ValueAnimator? = null
    private var boundWidth = 0

    fun bind(
        markwon: Markwon,
        block: MarkdownBlock,
        streaming: Boolean = false,
        tableWidth: Int = 0,
    ) {
        if (bound === block && boundWidth == tableWidth) return
        arrival?.end()
        arrival = null

        // Markwon normally discovers cell heights on the first draw and posts a second
        // layout. Prime those layouts at the Compose width before publishing a growing
        // table, otherwise every update briefly collapses all rows to one line.
        if (tableWidth > 0) {
            val measure =
                object : Canvas() {
                    override fun getWidth() = tableWidth
                }
            // TextView applies currentTextColor to its paint during onDraw. Markwon
            // caches the paint earlier, when we measure the cells for the first time.
            val cellPaint =
                TextPaint().apply {
                    set(this@MarkdownTextView.paint)
                    color = currentTextColor
                }
            val cells = block.text
            for (row in cells.getSpans(0, cells.length, TableRowSpan::class.java)) {
                row.draw(
                    measure,
                    cells,
                    cells.getSpanStart(row),
                    cells.getSpanEnd(row),
                    0f,
                    0,
                    0,
                    0,
                    cellPaint,
                )
            }
        }

        val previous = bound?.text
        val append = previous != null && block.tableColumns == 0 && block.text.startsWith(previous)
        val start = selectionStart
        val end = selectionEnd
        markwon.setParsedMarkdown(this, block.text)
        bound = block
        boundWidth = tableWidth

        val displayed = text as? Spannable ?: return
        if (append && start >= 0 && end >= 0 && start != end)
            Selection.setSelection(displayed, start, end)

        val offset = previous?.length ?: 0
        if (
            !streaming ||
                !append ||
                offset == displayed.length ||
                !ValueAnimator.areAnimatorsEnabled()
        )
            return
        val span = Arrival()
        arrival =
            ValueAnimator.ofFloat(span.opacity, 1f).apply {
                duration = 144
                addUpdateListener {
                    // A plain invalidate can replay TextView's cached display list. Notify
                    // the spannable of the paint change and leave no span on the final frame.
                    displayed.removeSpan(span)
                    span.opacity = it.animatedValue as Float
                    if (span.opacity < 1f)
                        displayed.setSpan(
                            span,
                            offset,
                            displayed.length,
                            Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
                        )
                }
                start()
            }
    }
}

/** The web's `--duration-quick`: the caret's fade once a reply is complete. */
internal const val CARET_FADE_MS = 160L

/** Initial async measurement must finish before restoring a saved pixel offset. */
internal class MarkdownRendering {
    var pending by mutableIntStateOf(0)
        private set

    var revision by mutableIntStateOf(0)
        private set

    fun changed() {
        revision++
    }

    fun begin() {
        pending++
    }

    fun end() {
        pending--
    }

    suspend fun awaitLayout() {
        withFrameNanos {}
        snapshotFlow { pending }.first { it == 0 }
        withFrameNanos {}
    }
}

internal val LocalMarkdownRendering = compositionLocalOf<MarkdownRendering?> { null }

/** A render and its disposal can both finish the same initial layout. */
internal class MarkdownRenderPass(private val rendering: MarkdownRendering?) {
    private var pending = false

    fun begin() {
        if (!pending) {
            pending = true
            rendering?.begin()
        }
    }

    fun finish() {
        if (pending) {
            pending = false
            rendering?.end()
        }
    }
}
