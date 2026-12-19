package build.cairn.app.ui

import android.text.SpannableString
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.AnnotatedString

private val containerPrefix = Regex("""^\s*(?:(?:>|[-*+]|\d+[.)])\s*)+""")
private val listMarker = Regex("""^ {0,3}(?:>[ \t]?|(?:[-*+]|\d+[.)])[ \t]+)*""")
private val pipeRow = Regex("""^ {0,3}\|.*""")
private val partialDelimiter = Regex("""^ {0,3}\|[\s:|-]*$""")
private val delimiterCell = Regex("""^:?-+:?$""")

private fun delimiterRow(row: String) =
    row.trim().removePrefix("|").removeSuffix("|").split('|').all {
        delimiterCell.matches(it.trim())
    }

// Reveal a table with its header, delimiter and first row at once. Its pipes never
// flash as a paragraph, and its column sample matches the reply once it is stored.
// Later rows appear once complete, never as a half-filled row.
private fun pendingTable(source: String, end: Int, line: String): Int {
    if (line.isNotEmpty() && !pipeRow.matches(line)) return -1

    val rows = ArrayDeque<String>()
    var start = end
    while (start > 0 && rows.size < 3) {
        val previous = source.lastIndexOf('\n', start - 2) + 1
        val row = source.substring(previous, start - 1)
        if (!pipeRow.matches(row)) break
        rows.addFirst(row)
        start = previous
    }

    if (rows.size == 3) return if (line.isNotEmpty()) end else -1

    val table =
        if (rows.size < 2) rows.isEmpty() || line.isEmpty() || partialDelimiter.matches(line)
        else delimiterRow(rows[1])
    return if ((rows.isNotEmpty() || line.isNotEmpty()) && table) start else -1
}

// A lone block marker can turn the paragraph above into a heading (setext `-`, `=`)
// or add an empty block. Hold it until the line has content.
// A bare number may be the start of the next list item, before its dot arrives.
private val lonelyMarker =
    Regex("""^[ \t]*(?:[-+*>]|\d{1,9}[.)]?|#{1,6}|=+|-+|`{1,2}|~{1,2})[ \t]*$""")
private val listItem = Regex("""^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t].*)?$""")
private val escaped = Regex("""\\[\\`*_~\[\]()!]""")

private fun indented(line: String) = line.startsWith("    ") || line.startsWith("\t")

// Four spaces open a code block only after a blank line and outside a list item;
// otherwise they nest a list or continue a paragraph.
private fun indentedCode(source: String, end: Int): Boolean {
    val lines = source.substring(0, end).split('\n').dropLast(1)
    var index = lines.lastIndex
    while (index >= 0 && indented(lines[index])) index--
    if (index >= 0 && lines[index].isNotBlank()) return false
    while (index >= 0 && (lines[index].isBlank() || indented(lines[index]))) index--
    return index < 0 || !listItem.matches(lines[index])
}

private fun openFence(text: String): Boolean {
    var fence = ""
    for (part in text.lineSequence()) {
        val body = part.replaceFirst(containerPrefix, "").trimStart()
        val ch = body.firstOrNull() ?: continue
        if (ch != '`' && ch != '~') continue
        val marker = body.takeWhile { it == ch }
        if (marker.length < 3) continue
        if (fence.isEmpty()) fence = marker
        else if (marker.startsWith(fence) && body.trimEnd() == marker) fence = ""
    }
    return fence.isNotEmpty()
}

// Keep the original reply for copying, history, and the final Markdown parse.
internal fun streamingText(source: String): String {
    val end = source.lastIndexOf('\n') + 1
    val line = source.substring(end)
    val table = pendingTable(source, end, line)
    val lonely = lonelyMarker.matches(line)
    if ((table < 0 && !lonely && line.none { it in "`*[~_" }) || line.length > 4096) return source
    if (
        openFence(source.substring(0, end)) ||
            line.trimStart().startsWith("```") ||
            line.trimStart().startsWith("~~~")
    )
        return source
    if (table >= 0) return source.substring(0, table)
    if (lonely) return source.substring(0, end)

    if ((indented(line) && indentedCode(source, end)) || escaped.containsMatchIn(line))
        return source
    if ("``" in line) return source
    if (line.count { it == '`' } % 2 == 1)
        return if (line.endsWith('`')) source.dropLast(1) else "$source`"
    // Code spans and a list or quote marker never open emphasis.
    val prefix = listMarker.find(line)?.value?.length ?: 0
    val codeEnd = maxOf(line.lastIndexOf('`') + 1, prefix)
    var visible = line
    val bracket = line.lastIndexOf('[')
    if (
        bracket >= codeEnd &&
            line.getOrNull(bracket + 1) != '^' &&
            (bracket == 0 || line[bracket - 1].isWhitespace() || line[bracket - 1] in "!*_~(") &&
            ')' !in line.substring(bracket) &&
            line.getOrNull(bracket - 1) != '\\'
    ) {
        // Show a link label once `](` proves it is one. Until then hold the bracketed
        // text, so a citation or task box never loses its brackets for a frame.
        val tail = line.substring(bracket + 1)
        val start = if (line.getOrNull(bracket - 1) == '!') bracket - 1 else bracket
        if ("](" in tail) visible = line.take(start) + tail.substringBefore(']')
        else if (']' !in tail || tail.endsWith("]")) visible = line.take(start)
    }
    // Underscores inside a word never open emphasis; the preceding-space rule skips them.
    for (marker in listOf("***", "**", "__", "~~", "*", "_")) {
        val start = visible.lastIndexOf(marker)
        if (start < codeEnd || visible.substring(codeEnd).split(marker).size % 2 != 0) continue
        if (start > 0 && !visible[start - 1].isWhitespace()) continue
        val body = visible.substring(start + marker.length)
        if (body.isEmpty()) visible = visible.take(start)
        else if (!body.first().isWhitespace()) {
            val value = if (marker.length > 1) visible.trimEnd(marker[0]) else visible
            visible = value.trimEnd() + marker
        }
        break
    }
    // Hiding a bracket or delimiter can leave only a list marker behind.
    return source.take(end) + if (lonelyMarker.matches(visible)) "" else visible
}

internal fun highlightSnippet(block: MarkdownBlock, syntax: RuleSyntax): MarkdownBlock {
    val language = block.codeLanguage?.lowercase() ?: return block
    if (language in listOf("text", "plaintext", "code")) return block
    val styled = syntax.highlight(AnnotatedString(block.text.toString()), language)
    val result = SpannableString(block.text)
    for (span in styled.spanStyles) {
        result.setSpan(
            ForegroundColorSpan(span.item.color.toArgb()),
            span.start,
            span.end,
            Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
        )
    }
    return MarkdownBlock(block.signature, result, codeLanguage = block.codeLanguage)
}
