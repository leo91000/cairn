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

internal fun String.replyPrefix(limit: Int): String =
    take(limit).let { if (it.lastOrNull()?.isHighSurrogate() == true) it.dropLast(1) else it }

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
    private val fence = Regex(""" {0,3}(`{3,}|~{3,})([^\n]*)""")

    private val listFence =
        Regex("""( {0,3}(?:[-+*]|[0-9]{1,9}[.)])[ \t]{1,4})(`{3,}|~{3,})([^\n]*)""")
    private val literalTag =
        Regex("""^ {0,3}<(pre|code|script|style|textarea)(?=[\s>]|$)""", RegexOption.IGNORE_CASE)

    private fun literalEnd(line: String): String? {
        val start = line.trimStart(' ')
        if (line.length - start.length > 3) return null
        return when {
            start.startsWith("<!--") -> "-->"
            start.startsWith("<![CDATA[") -> "]]>"
            start.startsWith("<?") -> "?>"
            else -> literalTag.find(line)?.let { "</${it.groupValues[1]}>" }
        }
    }

    internal fun fallbackSnapshot(text: String): String = buildString {
        var marker = ""
        var interactive = false
        var start = 0
        var literal: String? = null
        var listIndent = 0
        var offset = 0
        for (line in text.splitToSequence('\n')) {
            val position = offset
            offset += line.length + 1
            if (listIndent > 0) {
                if (line.isBlank()) continue
                if (line.takeWhile { it == ' ' || it == '\t' }.length < listIndent) {
                    marker = ""
                    listIndent = 0
                }
            }
            if (marker.isEmpty()) {
                val end = literal ?: literalEnd(line)
                if (end != null) {
                    literal = end.takeUnless { line.contains(it, ignoreCase = true) }
                    continue
                }
                val item = listFence.matchEntire(line)
                if (item != null) {
                    val (_, indent, delimiter, info) = item.groupValues
                    if (!delimiter.startsWith('`') || '`' !in info) {
                        marker = delimiter
                        listIndent = indent.length
                    }
                    continue
                }
            }
            val match = fence.matchEntire(line.drop(listIndent)) ?: continue
            val current = match.groupValues[1]
            if (marker.isEmpty()) {
                if (current.startsWith('`') && '`' in match.groupValues[2]) continue
                marker = current
                interactive = match.value.trimEnd(' ', '\t', '\r') == "```cairn-ui"
                if (interactive) {
                    append(text, start, position)
                    append("[Réponse interactive]")
                }
            } else if (
                current.first() == marker.first() &&
                    current.length >= marker.length &&
                    match.groupValues[2].isBlank()
            ) {
                marker = ""
                listIndent = 0
                if (interactive) {
                    start = position + line.length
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
                                        compile(
                                                "(${moduleExpression(source)})(readInput())",
                                                "reply.js",
                                            )
                                            .also { compiled = it }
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

    private var workspaceCompiled: ByteArray? = null

    /**
     * Runs the fixed block workspace program in the same engine and context as the evaluator, which
     * it receives as its `interactive` callback. Inputs and outputs are JSON values only.
     */
    suspend fun workspace(assets: AssetManager, input: JsonObject): JsonObject? =
        withContext(worker) {
            try {
                quickJs {
                    memoryLimit = 32L * 1024 * 1024
                    // A render may evaluate a saved and the current document several times.
                    evaluationTimeoutMillis = 2000
                    function("readInput") { input.toString() }
                    val program =
                        workspaceCompiled
                            ?: run {
                                fun read(name: String) =
                                    assets.open(name).bufferedReader().use { it.readText() }
                                compile(
                                        workspaceProgram(read("workspace.js"), read("reply.js")),
                                        "workspace.js",
                                    )
                                    .also { workspaceCompiled = it }
                            }
                    Json.parseToJsonElement(evaluate<String>(program)).jsonObject
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                null
            } catch (_: LinkageError) {
                null
            }
        }
}

/** The packaged programs are ES modules whose default export is one function expression. */
internal fun moduleExpression(source: String) =
    source.substringAfter("export default ").trim().removeSuffix(";")

/** `workspace(input, interactive)` with the evaluator bound once as `interactive`. */
internal fun workspaceProgram(workspace: String, reply: String) =
    "((interactive) => (${moduleExpression(workspace)})(readInput(), interactive))" +
        "(${moduleExpression(reply)})"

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
