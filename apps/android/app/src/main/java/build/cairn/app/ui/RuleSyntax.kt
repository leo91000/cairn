package build.cairn.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation

private val keywords =
    setOf(
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "let",
        "new",
        "null",
        "of",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "yield",
    )

// A display-only lexer. Walk quoted text and comments once, even in unfinished drafts.
private fun quoteEnd(source: String, start: Int): Int {
    val quote = source[start]
    var i = start + 1
    while (i < source.length) {
        when (source[i++]) {
            quote -> break
            '\\' -> if (i < source.length) i++
            '\n',
            '\r' -> if (quote != '`') break
        }
    }
    return i
}

private fun Char.identifierPart() = isLetterOrDigit() || this == '_' || this == '$'

internal class RuleSyntax(
    private val keyword: SpanStyle,
    private val string: SpanStyle,
    private val number: SpanStyle,
    private val comment: SpanStyle,
    private val call: SpanStyle,
) : VisualTransformation {
    override fun filter(text: AnnotatedString) =
        TransformedText(highlight(text), OffsetMapping.Identity)

    fun highlight(text: AnnotatedString): AnnotatedString {
        // Match the web limit and bound Compose layout cost for dense generated arrays.
        if (text.length > 64_000) return text
        val source = text.text
        return buildAnnotatedString {
            append(text)
            var i = 0
            var spans = 0
            while (i < source.length) {
                val start = i
                val ch = source[i++]
                val style =
                    when {
                        ch == '/' && source.getOrNull(i) == '/' -> {
                            i =
                                source.indexOfAny(charArrayOf('\n', '\r'), i).takeIf { it >= 0 }
                                    ?: source.length
                            comment
                        }
                        ch == '/' && source.getOrNull(i) == '*' -> {
                            val end = source.indexOf("*/", i + 1)
                            i = if (end < 0) source.length else end + 2
                            comment
                        }
                        ch == '"' || ch == '\'' || ch == '`' -> {
                            i = quoteEnd(source, start)
                            string
                        }
                        ch.isDigit() -> {
                            while (
                                i < source.length &&
                                    (source[i].identifierPart() || source[i] == '.')
                            ) i++
                            number
                        }
                        ch.identifierPart() -> {
                            while (i < source.length && source[i].identifierPart()) i++
                            when {
                                source.substring(start, i) in keywords -> keyword
                                source.getOrNull(i) == '(' -> call
                                else -> continue
                            }
                        }
                        else -> continue
                    }
                if (++spans > 4096) return text
                addStyle(style, start, i)
            }
        }
    }
}

@Composable
internal fun rememberRuleSyntax(): RuleSyntax {
    val colors = MaterialTheme.colorScheme
    val accents = signal
    return remember(colors, accents) {
        RuleSyntax(
            keyword = SpanStyle(color = accents.answer),
            string = SpanStyle(color = accents.success),
            number = SpanStyle(color = accents.warning),
            comment = SpanStyle(color = colors.onSurfaceVariant),
            call = SpanStyle(color = colors.primary),
        )
    }
}
