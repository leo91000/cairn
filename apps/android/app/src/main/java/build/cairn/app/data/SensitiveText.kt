package build.cairn.app.data

import build.cairn.app.BuildConfig
import kotlinx.serialization.json.Json

/** Use the same ordered formats for composing locally and for the server's final check. */
internal val sensitiveText by lazy {
    val formats = Json.decodeFromString<Map<String, String>>(BuildConfig.SENSITIVE_PATTERNS)
    // The quoted assignment's alternatives never consume an unescaped closing quote.
    // Possessive repetition preserves its matches and avoids a JVM stack frame per character.
    val pattern = formats.values.joinToString("|").replace("){5,}", "){5,}+")
    Regex(pattern, RegexOption.IGNORE_CASE)
}

internal val hiddenMarker = Regex("⟦masqué [0-9]+⟧")

/** Importing, saving and forwarding drafts never transfers the transient review values. */
internal fun safeDraftText(text: String): String = sensitiveText.replace(text, "⟦masqué 0⟧")

/** These fields have no false positive override. */
internal fun protectedComment(value: String, previous: String = ""): String {
    val replacement = "[secret retiré]"
    if (previous.isEmpty()) return sensitiveText.replace(value, replacement)

    // Value-based secondary editors expose the new string, not an IME ChangeList.
    val start = value.commonPrefixWith(previous).length
    val suffix = value.drop(start).commonSuffixWith(previous.drop(start)).length
    val end = value.length - suffix
    val insertion = sensitiveText.replace(value.substring(start, end), replacement)
    return sensitiveText.replace(value.replaceRange(start, end, insertion), replacement)
}
