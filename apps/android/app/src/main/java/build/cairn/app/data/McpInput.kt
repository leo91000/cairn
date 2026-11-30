package build.cairn.app.data

import java.net.URI
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

// What people paste to add an MCP: a server URL, a command line, or a client configuration
// (Claude, Cursor, VS Code…) listing several servers. The web parses the same way (mcp-input.ts).

@Serializable
data class McpVariable(
    val key: String,
    val value: String,
    /** The configuration held a placeholder or nothing: the person must fill it in. */
    val missing: Boolean,
    /** In the add sheet: the row comes from the pasted command line, not from a hand-added row. */
    val pasted: Boolean = false,
)

/**
 * The variables after the command line was pasted or edited again: its own variables, keeping
 * values already typed for the same names, and the rows added by hand whose names it does not set.
 * Variables of an earlier command line go away with it.
 */
fun mergeCommandVariables(
    current: List<McpVariable>,
    parsed: List<McpVariable>,
    previous: List<McpVariable> = emptyList(),
): List<McpVariable> {
    val typed = current.associateBy { it.key.trim() }
    val pastedValues = previous.associateBy { it.key }
    val keys = parsed.map { it.key }.toSet()
    return parsed.map { variable ->
        val previousValue = pastedValues[variable.key]
        val draft = typed[variable.key]
        val keep =
            (previousValue != null &&
                previousValue.value == variable.value &&
                previousValue.missing == variable.missing) ||
                (previousValue == null && variable.missing && draft?.pasted == false)
        val value = if (keep) draft?.value ?: variable.value else variable.value
        variable.copy(value = value, pasted = true)
    } + current.filter { !it.pasted && it.key.trim() !in keys }
}

@Serializable
data class McpDraft(
    /** The server's key in a pasted configuration; empty for a URL or a command. */
    val key: String = "",
    val name: String = "",
    val transport: String = "http",
    val url: String = "",
    val command: String = "",
    val args: List<String> = emptyList(),
    val env: List<McpVariable> = emptyList(),
    /** A bearer token read from an `Authorization` header. */
    val token: String = "",
    val tokenMissing: Boolean = false,
    /** Headers of a pasted configuration that Cairn cannot send (only `Authorization: Bearer`). */
    val unsupportedHeaders: List<String> = emptyList(),
    /** The configuration names the legacy HTTP+SSE transport, which Cairn does not speak. */
    val legacySse: Boolean = false,
)

sealed interface McpPaste {
    data object Empty : McpPaste

    data class Url(val draft: McpDraft) : McpPaste

    data class Command(val draft: McpDraft) : McpPaste

    data class Config(val drafts: List<McpDraft>, val skipped: List<String>) : McpPaste

    data class Invalid(val message: String) : McpPaste
}

private val RUNNERS =
    setOf(
        "npx",
        "pnpm",
        "pnpx",
        "dlx",
        "exec",
        "bunx",
        "bun",
        "uvx",
        "uv",
        "run",
        "tool",
        "pipx",
        "deno",
        "node",
        "python",
        "python3",
        "docker",
        "podman",
        "npm",
        "yarn",
        "x",
        "jsr",
    )
private val GENERIC_HOST_LABELS = setOf("mcp", "api", "www", "server", "servers", "gateway", "app")
private val SECOND_LEVEL = setOf("co", "com", "org", "net", "gov", "ac", "edu")

private val ANGLE_PLACEHOLDER = Regex("^<[^>]*>$")
private val TEMPLATE_PLACEHOLDER = Regex("\\$\\{[^}]*\\}")
private val YOUR_PLACEHOLDER = Regex("^your[-_ ]", RegexOption.IGNORE_CASE)
private val HERE_PLACEHOLDER = Regex("[-_ ]here$", RegexOption.IGNORE_CASE)
private val X_PLACEHOLDER = Regex("^x{4,}$", RegexOption.IGNORE_CASE)
private val ENV_ASSIGNMENT = Regex("^[A-Z_]\\w*=")
private val ENV_ASSIGNMENT_ANY_CASE = Regex("^[A-Z_]\\w*=", RegexOption.IGNORE_CASE)

/** Placeholders that documentation leaves for the reader to replace. */
fun isPlaceholder(value: String): Boolean {
    val text = value.trim()
    return text.isEmpty() ||
        ANGLE_PLACEHOLDER.containsMatchIn(text) ||
        TEMPLATE_PLACEHOLDER.containsMatchIn(text) ||
        YOUR_PLACEHOLDER.containsMatchIn(text) ||
        HERE_PLACEHOLDER.containsMatchIn(text) ||
        X_PLACEHOLDER.containsMatchIn(text)
}

private fun words(text: String): String =
    text
        .split(Regex("[-_.\\s]+"))
        .filter { it.isNotEmpty() }
        .joinToString(" ") { it.substring(0, 1).uppercase() + it.substring(1) }

/** The host of a URL as browsers name it, without IPv6 brackets; null when it cannot be read. */
private fun hostOf(url: String): String? =
    url.toHttpUrlOrNull()?.host
        ?: runCatching { URI(url).host?.removePrefix("[")?.removeSuffix("]")?.lowercase() }
            .getOrNull()

private fun hostName(url: String): String {
    val host = hostOf(url) ?: return ""

    if (host == "localhost" || Regex("^[\\d.]+$").matches(host) || host.contains(':'))
        return "MCP on $host"

    val labels = host.split('.').toMutableList()
    if (labels.size > 1) labels.removeAt(labels.lastIndex)
    if (labels.size > 1 && labels.last() in SECOND_LEVEL) labels.removeAt(labels.lastIndex)
    val meaningful = labels.filter { it !in GENERIC_HOST_LABELS }
    return words(meaningful.lastOrNull() ?: labels.lastOrNull() ?: host)
}

private fun packageName(command: String, args: List<String>): String {
    val tokens = (listOf(command) + args).filter { it.isNotEmpty() && !it.startsWith("-") }
    val candidate =
        tokens.find { it.lowercase() !in RUNNERS && !ENV_ASSIGNMENT.containsMatchIn(it) }
            ?: return words(command.split('/').last())

    val withoutVersion =
        candidate.replaceFirst(Regex("(?!^)@[^/@]*$"), "").replaceFirst(Regex(":[^/:]+$"), "")
    val segments = withoutVersion.removePrefix("@").split('/').filter { it.isNotEmpty() }
    for (segment in segments.asReversed()) {
        val stripped =
            segment
                .replaceFirst(Regex("\\.(m?js|ts|py)$"), "")
                .replaceFirst(Regex("^(mcp-server-|server-|mcp-)"), "")
                .replaceFirst(Regex("(-mcp-server|-mcp|-server)$"), "")
        if (stripped.isNotEmpty() && stripped != "mcp" && stripped != "server")
            return words(stripped)
    }

    return words(segments.firstOrNull() ?: candidate)
}

/** A name to start from: the configuration key, the package or the host. */
fun suggestedName(server: McpDraft): String {
    if (server.key.isNotEmpty()) return words(server.key)
    return if (server.transport == "http") hostName(server.url)
    else packageName(server.command, server.args)
}

/** Splits a command line like a POSIX shell: quotes group words, backslashes escape. */
fun splitCommand(line: String): List<String> {
    val parts = mutableListOf<String>()
    val current = StringBuilder()
    var started = false
    var quote: Char? = null
    var index = 0
    while (index < line.length) {
        val char = line[index]
        if (quote != null) {
            if (char == quote) quote = null
            else if (char == '\\' && quote == '"' && index + 1 < line.length) {
                when (line[index + 1]) {
                    '\n' -> index++
                    '"',
                    '\\',
                    '$',
                    '`' -> current.append(line[++index])
                    else -> current.append(char)
                }
            } else current.append(char)
        } else if (char == '"' || char == '\'') {
            quote = char
            started = true
        } else if (char == '\\' && index + 1 < line.length) {
            val next = line[++index]
            if (next != '\n') {
                current.append(next)
                started = true
            }
        } else if (char.isWhitespace()) {
            if (started) parts += current.toString()
            current.clear()
            started = false
        } else {
            current.append(char)
            started = true
        }
        index++
    }

    if (started) parts += current.toString()
    return parts
}

private val COMMAND_WORD = Regex("[A-Za-z0-9_./:@%+=,-]+")

/** A command that can be pasted back with the same argument boundaries. */
fun formatMcpCommand(command: String, args: List<String>): String =
    (listOf(command) + args).joinToString(" ") { argument ->
        if (COMMAND_WORD.matches(argument)) argument else "'${argument.replace("'", "'\\''")}'"
    }

private fun variable(key: String, text: String, missingFromConfig: Boolean = false): McpVariable {
    val missing = missingFromConfig || (text.isNotBlank() && isPlaceholder(text))
    return McpVariable(key, if (missing) "" else text, missing)
}

private fun commandDraft(line: String): McpDraft {
    val parts = splitCommand(line).toMutableList()
    val env = mutableMapOf<String, McpVariable>()
    while (parts.size > 1 && ENV_ASSIGNMENT_ANY_CASE.containsMatchIn(parts[0])) {
        val assignment = parts.removeAt(0)
        val key = assignment.substringBefore('=')
        env[key] = variable(key, assignment.substringAfter('='))
    }

    val server =
        McpDraft(
            transport = "stdio",
            command = parts.firstOrNull().orEmpty(),
            args = parts.drop(1),
            env = env.values.toList(),
        )
    return server.copy(name = suggestedName(server))
}

private val JsonElement?.string: String?
    get() = (this as? JsonPrimitive)?.takeIf { it.isString }?.content

private val BEARER = Regex("^bearer\\s+", RegexOption.IGNORE_CASE)

/** The bearer token of an `Authorization` header, and the headers Cairn cannot send. */
private fun headerCredentials(headers: JsonElement?): Pair<String?, List<String>> {
    val unsupported = mutableListOf<String>()
    var token: String? = null
    if (headers !is JsonObject) return token to unsupported
    for ((name, value) in headers) {
        val text = value.string?.trim().orEmpty()
        if (
            name.lowercase() == "authorization" &&
                (BEARER.containsMatchIn(text) || isPlaceholder(text))
        )
            token = text.replaceFirst(BEARER, "")
        else unsupported += name
    }

    return token to unsupported
}

private fun JsonObject.describesServer() =
    "command" in this || "url" in this || "serverUrl" in this || "httpUrl" in this

private fun serverMap(root: JsonObject): Map<String, JsonElement>? {
    for (key in listOf("mcpServers", "servers", "mcp_servers", "context_servers")) {
        val value = root[key]
        if (value is JsonObject) return value
    }

    val nested = root["mcp"]
    if (nested is JsonObject) return serverMap(nested)
    if (root.describesServer()) return mapOf("" to root)
    val values = root.values
    val servers = values.isNotEmpty() && values.all { it is JsonObject && it.describesServer() }
    return if (servers) root else null
}

/** How JavaScript's `String()` writes a configuration value that is not text. */
private fun text(value: JsonElement): String =
    when (value) {
        is JsonNull -> ""
        is JsonPrimitive -> value.contentOrNull.orEmpty()
        is JsonObject -> "[object Object]"
        is JsonArray -> value.joinToString(",") { text(it) }
    }

private fun configDraft(key: String, value: JsonElement): McpDraft? {
    if (value !is JsonObject) return null
    val url =
        listOf(value["url"], value["serverUrl"], value["httpUrl"]).firstNotNullOfOrNull {
            it.string?.trim()?.ifEmpty { null }
        }
    val command = value["command"].string
    val server =
        if (!url.isNullOrEmpty()) {
            val (token, unsupported) = headerCredentials(value["headers"])
            McpDraft(
                key = key,
                url = url.trim(),
                token = if (token != null && !isPlaceholder(token)) token else "",
                tokenMissing = token != null && isPlaceholder(token),
                unsupportedHeaders = unsupported,
                legacySse = value["type"].string == "sse" || value["transport"].string == "sse",
            )
        } else if (command != null && command.isNotBlank()) {
            val args = (value["args"] as? JsonArray)?.mapNotNull { it.string }.orEmpty()
            val environment = (value["env"] as? JsonObject)?.entries.orEmpty()
            McpDraft(
                key = key,
                transport = "stdio",
                command = command.trim(),
                args = args,
                env =
                    environment.map { (name, text) ->
                        variable(name, text(text), text is JsonNull)
                    },
            )
        } else {
            return null
        }

    return server.copy(name = suggestedName(server))
}

private val CONFIG_PLACEHOLDER = Regex("\\$\\{[^\\s{}]+\\}|<[A-Z][A-Z0-9_-]+>")

/** Values that must be replaced in the source configuration before importing it. */
fun McpDraft.hasConfigPlaceholders(): Boolean =
    (listOf(url, command) + args).any(CONFIG_PLACEHOLDER::containsMatchIn)

fun hasDuplicateEnvironment(variables: List<McpVariable>): Boolean {
    val keys = variables.map { it.key.trim() }.filter { it.isNotEmpty() }
    return keys.size != keys.toSet().size
}

fun parseMcpInput(text: String): McpPaste {
    val input = text.trim()
    if (input.isEmpty()) return McpPaste.Empty

    if (input.startsWith("{")) {
        val root =
            try {
                wireJson.parseToJsonElement(input).takeIf(::strictJson)
            } catch (_: Exception) {
                null
            }
                ?: return McpPaste.Invalid(
                    "Ce JSON est illisible. Vérifiez qu’il ne manque pas une virgule ou une accolade."
                )

        val servers =
            (root as? JsonObject)?.let(::serverMap)
                ?: return McpPaste.Invalid(
                    "Aucun serveur MCP trouvé. Collez un bloc mcpServers, une URL ou une commande."
                )
        val drafts = mutableListOf<McpDraft>()
        val skipped = mutableListOf<String>()
        for ((key, value) in servers) {
            val parsed = configDraft(key, value)
            if (parsed != null) drafts += parsed else skipped += key
        }

        if (drafts.isEmpty())
            return McpPaste.Invalid("Aucun de ces serveurs n’a d’URL ni de commande.")
        return McpPaste.Config(drafts, skipped)
    }

    if (Regex("^https?://", RegexOption.IGNORE_CASE).containsMatchIn(input)) {
        // Kept as typed: a bare origin and its `/` are different OAuth resources.
        if (input.toHttpUrlOrNull() == null) return McpPaste.Invalid("Cette URL n’est pas valide.")
        val server = McpDraft(url = input)
        return McpPaste.Url(server.copy(name = suggestedName(server)))
    }

    if (Regex("^[a-z][\\w+.-]*://", RegexOption.IGNORE_CASE).containsMatchIn(input))
        return McpPaste.Invalid("Utilisez une URL http:// ou https://.")

    return McpPaste.Command(commandDraft(input))
}

/**
 * Whether pasted text may hold a credential, so it must not be kept in saved instance state: an
 * `Authorization` token or another header value, an environment value or a leading `NAME=value`
 * that is not a placeholder, an argument following or attached to a credential-named flag or to
 * `--header`/`-H`, an argument holding `Authorization:` or starting with `Bearer `, an argument or
 * URL path segment shaped like a generated key, or a URL (pasted or as an argument) carrying a
 * query or user info. Text that cannot be read is treated as holding one. This is a heuristic: a
 * secret of another shape (a short positional argument, say) is not recognised.
 */
fun pasteHoldsSecret(text: String): Boolean {
    fun McpDraft.holdsSecret(): Boolean {
        return token.isNotEmpty() ||
            unsupportedHeaders.isNotEmpty() ||
            env.any { it.value.isNotEmpty() && !it.missing } ||
            endpointHoldsSecret(url, command, args)
    }
    return when (val parsed = parseMcpInput(text)) {
        McpPaste.Empty -> false
        is McpPaste.Invalid -> true
        is McpPaste.Url -> parsed.draft.holdsSecret()
        is McpPaste.Command -> parsed.draft.holdsSecret()
        is McpPaste.Config -> parsed.skipped.isNotEmpty() || parsed.drafts.any { it.holdsSecret() }
    }
}

private val SECRET_FLAG =
    Regex("token|key|secret|passw|auth|api|credential|bearer", RegexOption.IGNORE_CASE)
private val AUTHORIZATION = Regex("authorization:|^bearer\\s", RegexOption.IGNORE_CASE)
private val FLAG = Regex("^--?([A-Za-z0-9_.-]+)(?:=(.*))?$", RegexOption.DOT_MATCHES_ALL)

/**
 * A value shaped like a generated key: 20 or more letters, digits, `-` or `_`, mixing letters and
 * digits. Package names, image references and paths contain `/`, `.`, `@` or `:` and do not match;
 * a UUID does, which only means the paste is not kept.
 */
private fun looksLikeKey(value: String) =
    value.length >= 20 &&
        Regex("[A-Za-z0-9_-]+").matches(value) &&
        value.any { it.isDigit() } &&
        value.any { it.isLetter() }

private fun urlHoldsSecret(value: String): Boolean =
    value.toHttpUrlOrNull()?.let { url ->
        url.query != null ||
            url.username.isNotEmpty() ||
            url.password.isNotEmpty() ||
            url.pathSegments.any(::looksLikeKey)
    } == true

fun endpointHoldsSecret(url: String, command: String, args: List<String>): Boolean =
    urlHoldsSecret(url) || urlHoldsSecret(command) || argumentsHoldSecret(args)

/**
 * Whether command arguments may carry a credential: the value of a flag whose name mentions a
 * token, key, secret, password, auth, API or credential (`--api-key v` or `--api-key=v`), or any
 * argument shaped like a generated key. Placeholders do not count.
 */
private fun argumentsHoldSecret(args: List<String>): Boolean =
    args.withIndex().any { (index, argument) ->
        val flag = FLAG.matchEntire(argument)
        val name = flag?.groupValues?.get(1).orEmpty()
        val inline = flag?.groups?.get(2)?.value
        val next = args.getOrNull(index + 1)
        val header = name.equals("header", ignoreCase = true) || name == "H"
        when {
            looksLikeKey(argument) -> true
            // An `Authorization: Bearer …` header in any form.
            AUTHORIZATION.containsMatchIn(argument) -> true
            urlHoldsSecret(inline ?: argument) -> true
            header && inline != null -> !isPlaceholder(inline)
            header -> next != null && !isPlaceholder(next)
            flag == null || !SECRET_FLAG.containsMatchIn(name) -> false
            inline != null -> !isPlaceholder(inline)
            else -> next != null && !next.startsWith("-") && !isPlaceholder(next)
        }
    }

/** A JSON tree with only proper literals, as `JSON.parse` requires: no bare words. */
private fun strictJson(element: JsonElement): Boolean =
    when (element) {
        is JsonObject -> element.values.all(::strictJson)
        is JsonArray -> element.all(::strictJson)
        is JsonNull -> true
        is JsonPrimitive ->
            element.isString ||
                element.content == "true" ||
                element.content == "false" ||
                Regex("-?(0|[1-9]\\d*)(\\.\\d+)?([eE][+-]?\\d+)?").matches(element.content)
    }

/**
 * The address is a local or private network one, by name: the server confirms after resolving it.
 */
fun looksPrivate(url: String): Boolean {
    val parsed = url.toHttpUrlOrNull() ?: return false

    val host = parsed.host.removePrefix("[").removeSuffix("]")
    if (
        parsed.scheme == "http" ||
            host == "localhost" ||
            host.endsWith(".local") ||
            host.endsWith(".internal") ||
            host == "::1"
    )
        return true
    // Unique local (fc00::/7) and link-local (fe80::/10) only for IPv6 literals: `fd.io` is public.
    if (host.contains(':'))
        return Regex("^(f[cd]|fe[89ab])", RegexOption.IGNORE_CASE).containsMatchIn(host)
    val octets = host.split('.').map { it.toIntOrNull() }
    if (octets.size != 4 || octets.any { it == null }) return false
    val a = octets[0]!!
    val b = octets[1]!!
    return a == 10 ||
        a == 127 ||
        (a == 172 && b in 16..31) ||
        (a == 192 && b == 168) ||
        (a == 169 && b == 254) ||
        (a == 100 && b in 64..127)
}
