package build.cairn.app.data

import build.cairn.app.BuildConfig
import kotlinx.serialization.json.Json

private val formats by lazy {
    Json.decodeFromString<Map<String, String>>(BuildConfig.SENSITIVE_PATTERNS)
}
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
    val boundaries = mutableMapOf<Int, Int>()
    val pasted =
        insertions
            .filterNot { it.isEmpty() }
            .flatMap { insertion ->
                if (manual) listOf(insertion)
                else if (insertion.first == 0 && insertion.last == text.lastIndex) emptyList()
                else
                    sensitiveText
                        .findAll(text.substring(insertion))
                        .map {
                            val start = insertion.first + it.range.first
                            boundaries[start] = insertion.last
                            start..(insertion.first + it.range.last)
                        }
                        .toList()
            }
    val contextual =
        sensitiveText
            .findAll(text)
            // Do not absorb a word already in the draft immediately after a token.
            .filterNot {
                val start = it.range.first
                val boundary =
                    if (manual) insertions.firstOrNull { range -> start in range }?.last
                    else boundaries[start]
                boundary != null && it.range.last > boundary && token.matches(it.value)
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

/** These fields have no false positive override. */
internal fun protectedComment(value: String, insertion: IntRange? = null): String {
    val replacement = "[secret retiré]"
    if (insertion == null) return sensitiveText.replace(value, replacement)
    val ranges = sensitiveRanges(value, listOf(insertion))
    if (ranges.isEmpty()) return value
    val sanitized = StringBuilder(value)
    ranges.asReversed().forEach { sanitized.replace(it.first, it.last + 1, replacement) }
    return sanitized.toString()
}
