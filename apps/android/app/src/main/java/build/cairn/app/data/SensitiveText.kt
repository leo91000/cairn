package build.cairn.app.data

import build.cairn.app.BuildConfig
import kotlinx.serialization.json.Json

private val formats by lazy {
    Json.decodeFromString<Map<String, String>>(BuildConfig.SENSITIVE_PATTERNS)
}
private val privateKeyFooter =
    Regex("-----END (?:[A-Z0-9]+ ){0,3}PRIVATE KEY-----$", RegexOption.IGNORE_CASE)
private val token by lazy { Regex(formats.getValue("token"), RegexOption.IGNORE_CASE) }

/** Use the same ordered formats for composing locally and for the server's final check. */
internal val sensitiveText by lazy {
    // The quoted assignment's alternatives never consume an unescaped closing quote.
    // Possessive repetition preserves its matches and avoids a JVM stack frame per character.
    val pattern = formats.values.joinToString("|").replace("){5,}", "){5,}+")
    Regex(pattern, RegexOption.IGNORE_CASE)
}

internal val hiddenMarker = Regex("⟦masqué [0-9]+⟧")

/**
 * Scan pasted fragments and the complete edit before replacing either. Adjacent words can hide a
 * token boundary. Conversely a surrounding assignment or Bearer can cover more than the pasted
 * token. These overlapping ranges are a single detection.
 */
internal fun sensitiveRanges(
    text: String,
    insertions: List<IntRange>,
    manual: Boolean = false,
): List<IntRange> {
    val starts = mutableSetOf<Int>()
    val pasted = mutableListOf<IntRange>()
    for (insertion in insertions) {
        if (insertion.isEmpty()) continue
        if (manual) pasted += insertion
        if (insertion.first == 0 && insertion.last == text.lastIndex) continue
        for (match in sensitiveText.findAll(text.substring(insertion))) {
            val start = insertion.first + match.range.first
            starts += start
            if (!manual) pasted += start..(insertion.first + match.range.last)
        }
    }

    val contextual =
        sensitiveText
            .findAll(text)
            // Complete clipboard matches keep their own end. A surrounding assignment or
            // Bearer starts earlier, so its overlap still extends the redaction.
            .filterNot { match ->
                val start = match.range.first
                val completePrivateKey =
                    match.value.startsWith("-----BEGIN ", ignoreCase = true) &&
                        privateKeyFooter.containsMatchIn(match.value)
                (start in starts && !completePrivateKey) ||
                    (manual &&
                        insertions.any { start in it && match.range.last > it.last } &&
                        token.matches(match.value))
            }
            .map { it.range }
    val combined = mutableListOf<IntRange>()
    for (range in (pasted + contextual).sortedBy { it.first }) {
        val last = combined.lastOrNull()
        if (last == null || last.last < range.first) combined += range
        else combined[combined.lastIndex] = last.first..maxOf(last.last, range.last)
    }
    return combined
}

/** Importing, saving and forwarding drafts never transfers the transient review values. */
internal fun safeDraftText(text: String): String = sensitiveText.replace(text, "⟦masqué 0⟧")

/** These fields have no false positive override. Report edits in order from right to left. */
internal fun protectedComment(
    value: String,
    insertion: IntRange? = null,
    replaced: (IntRange, Int) -> Unit = { _, _ -> },
): String {
    val replacement = "[secret retiré]"
    val ranges = sensitiveRanges(value, listOfNotNull(insertion))
    if (ranges.isEmpty()) return value
    val sanitized = StringBuilder(value)
    ranges.asReversed().forEach {
        sanitized.replace(it.first, it.last + 1, replacement)
        replaced(it, replacement.length)
    }
    return sanitized.toString()
}
