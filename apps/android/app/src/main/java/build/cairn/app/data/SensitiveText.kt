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
internal fun protectedComment(value: String): String =
    sensitiveText.replace(value, "[secret retiré]")
