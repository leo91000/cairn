package build.cairn.app.ui

import android.text.SpannableString
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.AnnotatedString

private val containerPrefix = Regex("""^\s*(?:(?:>|[-*+]|\d+[.)])\s*)+""")
private val listMarker = Regex("""^ {0,3}(?:>[ \t]?|(?:[-*+]|\d+[.)])[ \t]+)*""")
private val pipeRow = Regex("""^ {0,3}\|[\s\S]*""")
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
// Spaced markers (`* *`) may become a rule, a reference label its definition.
private val lonelyMarker =
    Regex(
        """^[ \t]*(?:[-+*>_]|\d{1,9}[.)]?|#{1,6}|=+|([-*_])(?:[ \t]*\1)+|`{1,2}|~{1,2}|\[[^\]]+\]:)[ \t]*$"""
    )
// An empty task box renders as literal brackets until its text arrives.
private val taskBox = Regex("""^[ \t]*(?:[-+*]|\d{1,9}[.)])[ \t]+\[[ xX]?\]?[ \t]*$""")
private val listItem = Regex("""^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t][\s\S]*)?$""")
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

private fun openFence(text: String): String {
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
    return fence
}

// The line as Markdown sees it: code spans and link destinations become neutral
// letters, so their brackets and asterisks never count. Indices stay aligned.
// An unclosed code span is closed with its own run, or dropped while empty.
// A link label is its own inline context: its delimiter runs never pair outside it.
private val labelRuns = Regex("[*_~]")

private class MaskedLine(val visible: String, val masked: String, val plain: String)

private fun maskLine(line: String): MaskedLine {
    var visible = line
    val masked = StringBuilder()
    var index = 0
    while (index < line.length) {
        if (line[index] != '`') {
            masked.append(line[index++])
            continue
        }
        var after = index
        while (line.getOrNull(after) == '`') after++
        val run = after - index
        var close = after
        while (close < line.length) {
            var next = close
            while (line.getOrNull(next) == '`') next++
            if (next - close == run) break
            close = if (next > close) next else close + 1
        }
        if (close >= line.length) {
            // Trailing backticks may begin the closing run: leave them out until it is whole.
            val body = line.substring(after).trimEnd('`')
            val empty = body.isBlank()
            visible =
                if (empty) line.take(index)
                else line.take(after) + body + line.substring(index, after)
            if (!empty) masked.append("a".repeat(visible.length - index))
            break
        }
        // The closing backtick stays: Markdown sees punctuation before what follows.
        masked.append("a".repeat(close + run - index - 1)).append('`')
        index = close + run
    }
    // A complete destination, with any balanced parentheses, is neutral too.
    val links = mutableListOf<Triple<Int, Int, Int>>()
    var start = masked.indexOf("](")
    while (start >= 0) {
        var depth = 0
        var close = start + 2
        while (close < masked.length && (masked[close] != ')' || depth > 0)) {
            if (masked[close] == '(') depth++ else if (masked[close] == ')') depth--
            close++
        }
        if (close < masked.length) {
            var open = start - 1
            var nested = 0
            while (open >= 0 && (masked[open] != '[' || nested > 0)) {
                if (masked[open] == ']') nested++ else if (masked[open] == '[') nested--
                open--
            }
            for (at in start + 2 until close) masked.setCharAt(at, 'a')
            if (open >= 0) links.add(Triple(open, start, close))
        }
        start = masked.indexOf("](", start + 2)
    }
    // A bare address is an automatic link: its underscores and brackets are not Markdown.
    // As in GFM it starts after a space or delimiter and leaves trailing punctuation out.
    var from = 0
    while (from < masked.length) {
        val before = masked.getOrNull(from - 1)
        val address =
            masked.startsWith("http://", from) ||
                masked.startsWith("https://", from) ||
                masked.startsWith("www.", from)
        if (!address || (before != null && !before.isWhitespace() && before !in "*_~(")) {
            from++
            continue
        }
        var stop = from
        while (stop < masked.length && !masked[stop].isWhitespace() && masked[stop] !in "<]") stop++
        while (stop > from && masked[stop - 1] in "*_~?!.,:;'\"") stop--
        while (
            stop > from &&
                masked[stop - 1] == ')' &&
                masked.substring(from, stop).count { it == '(' } <
                    masked.substring(from, stop).count { it == ')' }
        ) stop--
        for (at in from until stop) masked.setCharAt(at, 'a')
        from = stop + 1
    }
    // Brackets are resolved on that mask. For emphasis a complete link reads like a
    // quoted word, so a run may open or close at its edges. Runs inside its label
    // belong to the label alone.
    val plain = masked.toString()
    for ((open, start, close) in links) {
        for (at in open + 1 until start) if (masked[at] in "*_~") masked.setCharAt(at, 'a')
        masked.setCharAt(open, '"')
        masked.setCharAt(start, 'a')
        masked.setCharAt(start + 1, 'a')
        masked.setCharAt(close, '"')
    }
    return MaskedLine(visible, masked.toString(), plain)
}

private class Opener(val index: Int, val end: Int, val char: Char, var size: Int)

private val quote = Regex("""^(?: {0,3}>[ \t]?)+""")
private val fenceStart = Regex("""^\s*(?:`{3,}|~{3,})""")

// A quote marker alone, or followed by a lone marker, waits for the quoted text.
private fun lonelyLine(text: String): Boolean {
    val bare = text.replaceFirst(quote, "")
    return lonelyMarker.matches(text) ||
        (bare != text && (bare.isBlank() || lonelyMarker.matches(bare) || taskBox.matches(bare)))
}

// A destination is still streaming until a `)` closes it; balanced pairs belong to it.
private fun destinationOpen(destination: String): Boolean {
    var depth = 0
    for (char in destination) {
        if (char == '(') depth++ else if (char == ')' && depth-- == 0) return false
    }
    return true
}

// Keep the original reply for copying, history, and the final Markdown parse.
internal fun streamingText(source: String): String {
    val end = source.lastIndexOf('\n') + 1
    val line = source.substring(end)
    val table = pendingTable(source, end, line)
    val lonely = lonelyLine(line) || taskBox.matches(line)
    if ((table < 0 && !lonely && line.none { it in "`*[~_!" }) || line.length > 4096) return source
    val fence = openFence(source.substring(0, end))
    if (fence.isNotEmpty()) {
        // A closing fence split across chunks would add a line of backticks to the code.
        val partial = line.replaceFirst(containerPrefix, "").trim()
        val closing =
            partial.isNotEmpty() && partial.all { it == fence[0] } && partial.length < fence.length
        return if (closing) source.substring(0, end) else source
    }
    if (fenceStart.containsMatchIn(line.replaceFirst(containerPrefix, ""))) return source
    if (table >= 0) return source.substring(0, table)
    if (lonely) return source.substring(0, end)
    if ((indented(line) && indentedCode(source, end)) || escaped.containsMatchIn(line))
        return source

    val line0 = maskLine(line)
    var visible = line0.visible
    var masked = line0.masked
    var plain = line0.plain
    fun keep(start: Int, vararg parts: IntRange) {
        fun cut(text: String) = text.take(start) + parts.joinToString("") { text.substring(it) }
        visible = cut(visible)
        masked = cut(masked)
        plain = cut(plain)
    }

    // A list or quote marker never opens emphasis.
    val prefix = listMarker.find(masked)?.value?.length ?: 0
    // The brackets of a complete link never hold the line.
    val bracket = lastBracket(masked)
    val image = plain.getOrNull(bracket - 1) == '!'
    // A complete link inside alt text is part of that text; elsewhere it starts a
    // new bracketed text.
    val scan = if (image) masked else plain
    val label = scan.indexOf("](", bracket)
    // An image waits for its destination: its alt text is never body text.
    val alt = openImage(masked)
    if (alt >= prefix) {
        keep(alt - 1)
    } else if (
        bracket >= prefix &&
            plain.getOrNull(bracket + 1) != '^' &&
            (bracket == 0 || !wordChar(plain[bracket - 1])) &&
            (label < 0 || destinationOpen(plain.substring(label + 2)))
    ) {
        // Show a link label once `](` proves it is one. Until then hold the bracketed
        // text, so a citation or task box never loses its brackets for a frame.
        // A label after a closing run waits too: without the bracket it could join
        // that run (`` `a`[`b` ``) or stop it from closing (`**Source:**[docs`).
        val start = if (image) bracket - 1 else bracket
        val before = visible.getOrNull(start - 1) ?: ' '
        var run = start - 1
        while (run >= 0 && visible[run] == before) run--
        val closer = before in "*_~" && run >= prefix && !visible[run].isWhitespace()
        val joins = closer || (before in "`*_~" && visible.getOrNull(bracket + 1) == before)
        if (label >= 0 && !image && !joins) {
            keep(start, bracket + 1 until label)
            // The label is complete once `](` arrives.
            masked = masked.take(start) + labelRuns.replace(masked.drop(start), "a")
        } else if (label >= 0 || ']' !in scan.substring(bracket) || scan.endsWith("]")) keep(start)
    }
    // A lone `!` may be the start of an image.
    if (masked.endsWith("!") && (masked.length == 1 || !wordChar(masked[masked.length - 2])))
        keep(masked.length - 1)

    // Close every open emphasis in reverse order, so nested italics stay inside bold.
    // A closing run uses up the nearest openers of its character, as Markdown does.
    // A run at the very end that opens nothing yet, or begins a longer closer, waits.
    val open = mutableListOf<Opener>()
    var strip = -1
    var index = prefix
    while (index < masked.length) {
        val char = masked[index]
        if (char != '*' && char != '_' && char != '~') {
            index++
            continue
        }
        var after = index
        while (masked.getOrNull(after) == char) after++
        val size = after - index
        val before = if (index == prefix) ' ' else masked.getOrNull(index - 1) ?: ' '
        val next = masked.getOrNull(after)
        val closes = !before.isWhitespace()
        val nearest = open.indexOfLast { it.char == char }
        if (char == '~' && size != 2) {
            if (next == null && (!closes || nearest >= 0 || !wordChar(before))) strip = index
        } else if (closes && nearest >= 0) {
            if (next == null && open[nearest].size > size) strip = index
            else {
                var left = size
                while (left > 0) {
                    val at = open.indexOfLast { it.char == char }
                    if (at < 0) break
                    open.subList(at + 1, open.size).clear()
                    val used = minOf(open[at].size, left)
                    open[at].size -= used
                    left -= used
                    if (open[at].size == 0) open.removeAt(at)
                }
            }
        } else if (next != null && !next.isWhitespace() && opens(before, char, size, next)) {
            open.add(Opener(index, after, char, size))
        } else if (next == null && (!closes || !wordChar(before))) {
            strip = index
        }
        index = after
    }
    if (strip >= 0) keep(strip)
    // An opener with nothing after it yet waits for its text.
    while (open.isNotEmpty() && open.last().end >= visible.trimEnd().length) keep(
        open.removeAt(open.lastIndex).index
    )
    if (open.isNotEmpty())
        visible =
            visible.trimEnd() +
                open.asReversed().joinToString("") { it.char.toString().repeat(it.size) }

    // Hiding a bracket or delimiter can leave only a list marker behind.
    return source.take(end) + if (lonelyLine(visible) || taskBox.matches(visible)) "" else visible
}

private val cjkScripts =
    setOf(
        Character.UnicodeScript.HAN,
        Character.UnicodeScript.HIRAGANA,
        Character.UnicodeScript.KATAKANA,
        Character.UnicodeScript.HANGUL,
    )
private val punctuationTypes =
    setOf(
        Character.CONNECTOR_PUNCTUATION,
        Character.DASH_PUNCTUATION,
        Character.START_PUNCTUATION,
        Character.END_PUNCTUATION,
        Character.INITIAL_QUOTE_PUNCTUATION,
        Character.FINAL_QUOTE_PUNCTUATION,
        Character.OTHER_PUNCTUATION,
        Character.MATH_SYMBOL,
        Character.CURRENCY_SYMBOL,
        Character.MODIFIER_SYMBOL,
        Character.OTHER_SYMBOL,
    )

private fun cjk(char: Char) =
    !char.isSurrogate() && Character.UnicodeScript.of(char.code) in cjkScripts

// A letter or digit of a script that separates its words with spaces.
private fun wordChar(char: Char) = char.isLetterOrDigit() && !cjk(char)

// Emphasis opens after a space, an opening bracket or quote, other punctuation or
// symbols beyond ASCII, or an emoji (two code units). Bold also opens inside
// unspaced CJK text; `x**2` stays literal.
// After other ASCII punctuation only a double run before a letter or digit opens
// (`**GET**/**POST**`), never after a closing bracket, so math, paths and regexes
// (`)*c`, `(a+b)**2`, `.*`, `/*`) stay literal.
private fun opens(before: Char, char: Char, size: Int, next: Char) =
    if (before.code < 0x80)
        before.isWhitespace() ||
            before in "([{\"'`*_~:;," ||
            (size > 1 && asciiPunctuation(before) && before !in ")]}" && next.isLetterOrDigit())
    else
        before.isWhitespace() ||
            Character.getType(before).toByte() in punctuationTypes ||
            before.isSurrogate() ||
            before == '\uFE0F' ||
            (char == '*' && cjk(before))

private fun asciiPunctuation(char: Char) =
    char.code in 0x21..0x2F ||
        char.code in 0x3A..0x40 ||
        char.code in 0x5B..0x60 ||
        char.code in 0x7B..0x7E

// The `[` of the first image whose alt text is still open, else -1.
private fun openImage(masked: String): Int {
    val open = mutableListOf<Int>()
    masked.forEachIndexed { at, char ->
        if (char == '[') open.add(at) else if (char == ']') open.removeLastOrNull()
    }
    return open.firstOrNull { masked.getOrNull(it - 1) == '!' } ?: -1
}

// The `[` of the link whose destination is still streaming, else the last one.
private fun lastBracket(masked: String): Int {
    val pending = masked.lastIndexOf("](")
    if (pending >= 0 && destinationOpen(masked.substring(pending + 2))) {
        var depth = 0
        for (at in pending - 1 downTo 0) {
            if (masked[at] == ']') depth++ else if (masked[at] == '[' && depth-- == 0) return at
        }
    }
    return masked.lastIndexOf('[')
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
