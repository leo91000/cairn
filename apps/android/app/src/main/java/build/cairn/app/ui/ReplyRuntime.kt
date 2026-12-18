package build.cairn.app.ui

import android.content.res.AssetManager
import build.cairn.app.diagnostics.PerfOperation
import build.cairn.app.diagnostics.Performance
import com.dokar.quickjs.binding.function
import com.dokar.quickjs.quickJs
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

/** Only the build's fixed evaluator is compiled. No reply text is ever a script or module. */
internal object ReplyRuntime {
    internal val failures = java.util.concurrent.atomic.AtomicLong()
    private val worker = Dispatchers.Default.limitedParallelism(1)
    private var compiled: ByteArray? = null

    /** Whole-message copy uses the authored projection, never the reader's local edits. */
    suspend fun snapshot(assets: AssetManager, text: String): String {
        if (text.length <= 500000) {
            val result = evaluate(assets, buildJsonObject { put("text", text) })
            result
                ?.string("snapshot")
                ?.takeIf { it.isNotBlank() }
                ?.let {
                    return it
                }
        }
        return withContext(worker) { fallbackSnapshot(text) }
    }

    // Mirror the column-zero opt-in in reply.js without parsing JSON or starting an engine.
    // Longer and tilde fences keep quoted examples literal. Never include a partial body.
    private val fence = Regex("""(?:^|(?<=\n)) {0,3}(`{3,}|~{3,})([^\n]*)""")

    internal fun fallbackSnapshot(text: String): String = buildString {
        var marker = ""
        var interactive = false
        var start = 0
        for (match in fence.findAll(text)) {
            val current = match.groupValues[1]
            if (marker.isEmpty()) {
                marker = current
                interactive = match.value.trimEnd(' ', '\t', '\r') == "```cairn-ui"
                if (interactive) {
                    append(text, start, match.range.first)
                    append("[Réponse interactive]")
                }
            } else if (
                current.first() == marker.first() &&
                    current.length >= marker.length &&
                    match.groupValues[2].isBlank()
            ) {
                marker = ""
                if (interactive) {
                    start = match.range.last + 1
                    if (text[start - 1] == '\r') start--
                    interactive = false
                }
            }
        }
        if (!interactive) append(text, start, text.length)
    }

    suspend fun evaluate(assets: AssetManager, input: JsonObject): JsonObject? =
        withContext(worker) {
            val result =
                try {
                    Performance.measure(PerfOperation.MARKDOWN) {
                        quickJs {
                            memoryLimit = 32L * 1024 * 1024
                            evaluationTimeoutMillis = 500
                            function("readInput") { input.toString() }
                            val program =
                                compiled
                                    ?: run {
                                        val source =
                                            assets.open("reply.js").bufferedReader().use {
                                                it.readText()
                                            }
                                        val expression =
                                            source
                                                .substringAfter("export default ")
                                                .trim()
                                                .removeSuffix(";")
                                        compile("($expression)(readInput())", "reply.js").also {
                                            compiled = it
                                        }
                                    }
                            Json.parseToJsonElement(evaluate<String>(program)).jsonObject
                        }
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    null
                } catch (_: LinkageError) {
                    null
                }
            if (result == null || "error" in result) failures.incrementAndGet()
            result
        }
}

internal fun JsonObject.string(key: String) = (get(key) as? JsonPrimitive)?.contentOrNull.orEmpty()

internal fun JsonObject.flag(key: String) = (get(key) as? JsonPrimitive)?.booleanOrNull == true

internal fun JsonObject.items(key: String) =
    (get(key) as? JsonArray).orEmpty().map { it.jsonObject }

internal fun JsonObject.number(key: String) = (get(key) as? JsonPrimitive)?.doubleOrNull

// Process-local aggregates. Only fixed labels can be recorded.
private val replyCounts =
    listOf(
            "repaired",
            "invalid",
            "unsupported",
            "stale",
            "pending",
            "cancelled",
            "accepted",
            "rejected",
            "drafted",
        )
        .associateWith { java.util.concurrent.atomic.AtomicLong() }

internal fun countReplyEvent(event: String) {
    replyCounts[event]?.incrementAndGet()
}

internal fun replyEventCounts() = replyCounts.mapValues { it.value.get() }
