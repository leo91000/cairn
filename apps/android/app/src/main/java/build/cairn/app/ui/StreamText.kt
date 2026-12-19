package build.cairn.app.ui

import android.text.SpannableString
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.AnnotatedString

private val containerPrefix = Regex("""^\s*(?:(?:>|[-*+]|\d+[.)])\s*)+""")

// Keep the original reply for copying, history, and the final Markdown parse.
internal fun streamingText(source: String): String {
    val end = source.lastIndexOf('\n') + 1
    val line = source.substring(end)
    if (line.length > 4096 || line.none { it in "`*[|~" }) return source

    var fence = ""
    for (part in source.substring(0, end).lineSequence()) {
        val body = part.replaceFirst(containerPrefix, "").trimStart()
        val ch = body.firstOrNull() ?: continue
        if (ch != '`' && ch != '~') continue
        val marker = body.takeWhile { it == ch }
        if (marker.length < 3) continue
        if (fence.isEmpty()) fence = marker
        else if (marker.startsWith(fence) && body.trimEnd() == marker) fence = ""
    }
    if (
        fence.isNotEmpty() ||
            line.trimStart().startsWith("```") ||
            line.trimStart().startsWith("~~~")
    )
        return source

    if (line.startsWith("    ") || line.startsWith("\t") || '\\' in line) return source
    if ("``" in line) return source
    if (line.count { it == '`' } % 2 == 1)
        return if (line.endsWith('`')) source.dropLast(1) else "$source`"
    val codeEnd = line.lastIndexOf('`') + 1
    var visible = line
    val bracket = line.lastIndexOf('[')
    if (
        bracket >= codeEnd &&
            (bracket == 0 || line[bracket - 1].isWhitespace() || line[bracket - 1] == '!') &&
            ')' !in line.substring(bracket) &&
            line.getOrNull(bracket - 1) != '\\'
    ) {
        val tail = line.substring(bracket + 1)
        if (']' !in tail || tail.endsWith("]") || "](" in tail)
            visible =
                line.take(if (line.getOrNull(bracket - 1) == '!') bracket - 1 else bracket) +
                    tail.substringBefore(']')
    }
    for (marker in listOf("**", "~~", "*")) {
        val start = visible.lastIndexOf(marker)
        if (start < codeEnd || visible.substring(codeEnd).split(marker).size % 2 != 0) continue
        if (start > 0 && !visible[start - 1].isWhitespace()) continue
        val body = visible.substring(start + marker.length)
        if (body.isEmpty()) visible = visible.take(start)
        else if (!body.first().isWhitespace()) {
            val value = if (marker.length == 2) visible.removeSuffix(marker.take(1)) else visible
            visible = value.trimEnd() + marker
        }
        break
    }
    return source.take(end) + visible
}

internal fun highlightSnippet(block: MarkdownBlock, syntax: RuleSyntax): MarkdownBlock {
    val language = block.codeLanguage?.lowercase() ?: return block
    if (language in listOf("text", "plaintext", "code")) return block
    val styled = syntax.highlight(AnnotatedString(block.text.toString()))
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
