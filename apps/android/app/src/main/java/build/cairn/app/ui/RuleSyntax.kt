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

private val scriptKeywords =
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

private val pythonKeywords =
    setOf(
        "and",
        "as",
        "assert",
        "async",
        "await",
        "break",
        "class",
        "continue",
        "def",
        "del",
        "elif",
        "else",
        "except",
        "False",
        "finally",
        "for",
        "from",
        "global",
        "if",
        "import",
        "in",
        "is",
        "lambda",
        "None",
        "nonlocal",
        "not",
        "or",
        "pass",
        "raise",
        "return",
        "True",
        "try",
        "while",
        "with",
        "yield",
    )

private val rustKeywords =
    setOf(
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "dyn",
        "else",
        "enum",
        "false",
        "fn",
        "for",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "self",
        "Self",
        "static",
        "struct",
        "super",
        "trait",
        "true",
        "type",
        "unsafe",
        "use",
        "where",
        "while",
    )

private val jvmKeywords =
    scriptKeywords +
        setOf(
            "abstract",
            "data",
            "enum",
            "fun",
            "interface",
            "internal",
            "is",
            "object",
            "override",
            "package",
            "private",
            "protected",
            "public",
            "sealed",
            "val",
            "when",
            "func",
            "go",
            "defer",
            "chan",
            "map",
            "range",
            "struct",
            "type",
            "nil",
        )

private val shellKeywords =
    setOf(
        "case",
        "do",
        "done",
        "elif",
        "else",
        "esac",
        "export",
        "fi",
        "for",
        "function",
        "if",
        "in",
        "local",
        "return",
        "then",
        "until",
        "while",
    )

private val sqlKeywords =
    setOf(
        "add",
        "alter",
        "and",
        "as",
        "asc",
        "begin",
        "by",
        "case",
        "commit",
        "create",
        "delete",
        "desc",
        "distinct",
        "drop",
        "else",
        "end",
        "exists",
        "false",
        "from",
        "group",
        "having",
        "in",
        "index",
        "inner",
        "insert",
        "into",
        "is",
        "join",
        "left",
        "like",
        "limit",
        "not",
        "null",
        "on",
        "or",
        "order",
        "outer",
        "primary",
        "references",
        "returning",
        "right",
        "select",
        "set",
        "table",
        "then",
        "true",
        "union",
        "update",
        "values",
        "when",
        "where",
        "with",
    )

// Comment and quote rules for the language named by a fence; unknown names use C-like rules.
internal class Dialect(
    val keywords: Set<String>,
    val lineComment: String = "//",
    val blockComments: Boolean = true,
    val quotes: String = "\"'`",
    val ignoreCase: Boolean = false,
)

private val script = Dialect(scriptKeywords)

internal fun dialect(language: String?): Dialect =
    when (language?.lowercase()) {
        "python",
        "py" -> Dialect(pythonKeywords, "#", false, "\"'")
        "sh",
        "bash",
        "shell",
        "zsh",
        "console",
        "dockerfile",
        "makefile",
        "yaml",
        "yml",
        "toml",
        "ini",
        "ruby",
        "rb",
        "r",
        "perl",
        "powershell",
        "ps1" -> Dialect(shellKeywords, "#", false, "\"'")
        "sql",
        "psql",
        "postgresql",
        "mysql",
        "sqlite",
        "lua",
        "haskell",
        "hs" -> Dialect(sqlKeywords, "--", true, "\"'", ignoreCase = true)
        "rust",
        "rs" -> Dialect(rustKeywords, quotes = "\"")
        "kotlin",
        "kt",
        "kts",
        "java",
        "go",
        "golang",
        "swift",
        "scala",
        "c",
        "cpp",
        "c++",
        "cs",
        "csharp" -> Dialect(jvmKeywords)
        else -> script
    }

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

    fun highlight(text: AnnotatedString, language: String? = null): AnnotatedString {
        // Match the web limit and bound Compose layout cost for dense generated arrays.
        if (text.length > 64_000) return text
        val source = text.text
        val rules = dialect(language)
        val lineComment = rules.lineComment
        return buildAnnotatedString {
            append(text)
            var i = 0
            var spans = 0
            while (i < source.length) {
                val start = i
                val ch = source[i++]
                val style =
                    when {
                        source.startsWith(lineComment, start) -> {
                            i =
                                source.indexOfAny(charArrayOf('\n', '\r'), i).takeIf { it >= 0 }
                                    ?: source.length
                            comment
                        }
                        rules.blockComments && ch == '/' && source.getOrNull(i) == '*' -> {
                            val end = source.indexOf("*/", i + 1)
                            i = if (end < 0) source.length else end + 2
                            comment
                        }
                        ch in rules.quotes -> {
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
                            val word = source.substring(start, i)
                            when {
                                (if (rules.ignoreCase) word.lowercase() else word) in
                                    rules.keywords -> keyword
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
