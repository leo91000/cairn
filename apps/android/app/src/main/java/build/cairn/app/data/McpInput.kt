package build.cairn.app.data

import java.net.URI
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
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
    val typed = current.filter { it.pasted }.associateBy { it.key.trim() }
    val manual = current.withIndex().filter { !it.value.pasted }
    val manualByKey = manual.associateBy { it.value.key.trim() }
    val pastedValues = previous.associateBy { it.key }
    val borrowed = mutableSetOf<Int>()
    return parsed.map { variable ->
        val previousValue = pastedValues[variable.key]
        val manualValue = manualByKey[variable.key]
        if (variable.missing && manualValue != null) {
            borrowed += manualValue.index
            return@map manualValue.value.copy(key = variable.key)
        }
        val draft = typed[variable.key]
        val keep =
            previousValue != null &&
                previousValue.value == variable.value &&
                previousValue.missing == variable.missing
        val value = if (keep) draft?.value ?: variable.value else variable.value
        variable.copy(
            value = value,
            missing = variable.missing || (keep && draft?.missing == true),
            pasted = true,
        )
    } + manual.filter { it.index !in borrowed }.map { it.value }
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
    /** Source text of required command placeholders, used only while editing a paste. */
    val environmentPlaceholders: Map<String, String> = emptyMap(),
    /** A bearer token read from an `Authorization` header. */
    val token: String = "",
    val tokenMissing: Boolean = false,
    /** Headers of a pasted configuration that Cairn cannot send (only `Authorization: Bearer`). */
    val unsupportedHeaders: List<String> = emptyList(),
    val invalidArguments: Boolean = false,
    val invalidEnvironment: Boolean = false,
    val invalidHeaders: Boolean = false,
    val invalidUrl: Boolean = false,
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
private val ENV_ASSIGNMENT_ANY_CASE = Regex("^[A-Z_]\\w*=", RegexOption.IGNORE_CASE)
private val URL_WITH_AUTHORITY = Regex("^[a-z][\\w+.-]*://", RegexOption.IGNORE_CASE)
private val JDBC_URL = Regex("^jdbc:[\\w+.-]+:", RegexOption.IGNORE_CASE)
private val OPTIONS_WITHOUT_VALUES =
    setOf(
        "--",
        "-y",
        "--yes",
        "-i",
        "-t",
        "-it",
        "-ti",
        "--interactive",
        "--tty",
        "--rm",
        "-q",
        "--quiet",
        "--stdio",
    )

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

private val SAVED_PLACEHOLDER =
    Regex(
        """(?:<[A-Za-z_][\w-]*>|\$\{[A-Za-z_][\w-]*\}|your[-_ ][\w-]+|[\w-]+[-_ ]here|x{4,})""",
        RegexOption.IGNORE_CASE,
    )

/** Raw saved state may contain a complete placeholder, with no surrounding credential text. */
private fun isSavedPlaceholder(value: String): Boolean =
    value.isBlank() || SAVED_PLACEHOLDER.matches(value.trim())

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

private fun confidentialNamePart(value: String) =
    URL_WITH_AUTHORITY.containsMatchIn(value) ||
        JDBC_URL.containsMatchIn(value) ||
        AUTHORIZATION.containsMatchIn(value) ||
        ENV_ASSIGNMENT_ANY_CASE.containsMatchIn(value) ||
        looksLikeKey(value)

private fun packageArgumentIndex(tokens: List<String>): Int =
    tokens.indices.firstOrNull { index ->
        val token = tokens[index]
        val preceding = tokens.getOrNull(index - 1)
        val optionValue =
            preceding?.startsWith("-") == true &&
                '=' !in preceding &&
                preceding !in OPTIONS_WITHOUT_VALUES
        token.isNotEmpty() &&
            !token.startsWith("-") &&
            !optionValue &&
            token.lowercase() !in RUNNERS &&
            !ENV_ASSIGNMENT_ANY_CASE.containsMatchIn(token) &&
            !isPlaceholder(token) &&
            !confidentialNamePart(token)
    } ?: -1

private val PROGRAM_LAUNCHERS =
    setOf(
        "npx",
        "pnpx",
        "bunx",
        "uvx",
        "ruby",
        "perl",
        "php",
        "lua",
        "tsx",
        "ts-node",
    )
private val PROGRAM_SUBCOMMANDS =
    mapOf(
        "pnpm" to setOf("dlx", "exec"),
        "yarn" to setOf("dlx", "exec"),
        "bun" to setOf("x"),
        "uv" to setOf("run"),
        "pipx" to setOf("run"),
        "deno" to setOf("run"),
    )
private val OPAQUE_LAUNCHERS =
    setOf(
        "bash",
        "busybox",
        "cmd",
        "command",
        "corepack",
        "csh",
        "dash",
        "doas",
        "dotnet",
        "env",
        "fish",
        "go",
        "java",
        "ksh",
        "mise",
        "pwsh",
        "sh",
        "ssh",
        "stdbuf",
        "sudo",
        "time",
        "timeout",
        "xargs",
        "zsh",
    )
private val PYTHON_EXECUTABLE = Regex("python(?:\\d+(?:\\.\\d+)*)?")
private val PYTHON_MODULE_LAUNCHERS =
    setOf(
        "runpy",
        "pdb",
        "trace",
        "profile",
        "cprofile",
        "timeit",
        "unittest",
        "pip",
        "pipx",
        "poetry",
        "uv",
        "debugpy",
        "pytest",
        "uvicorn",
        "gunicorn",
        "coverage",
    )
private val TRAILING_SWITCH = Regex("--[a-z][a-z0-9-]*", RegexOption.IGNORE_CASE)
private val PYTHON_SWITCHES = Regex("-[bBdEiIOPqRsSuvx]+")
private val PYTHON_DIAGNOSTICS = Regex("-[quv]+")
private val PYTHON_ARGUMENT_OPTION =
    Regex("-([bBdEiIOPqRsSuvx]*)([cmWX])(.*)", RegexOption.DOT_MATCHES_ALL)

private enum class InterpreterOption {
    Program,
    NextProgram,
    Value,
    Switch,
    Diagnostic,
    Separator,
}

private fun programArgumentIndex(
    args: List<String>,
    option: (String) -> InterpreterOption?,
    onOption: ((String, Int, InterpreterOption) -> Unit)? = null,
): Int {
    var index = 0
    while (index < args.size) {
        val arg = args[index]
        if (arg == "-" || !arg.startsWith('-')) return index
        val kind = if (arg == "--") InterpreterOption.Separator else option(arg) ?: return -1
        onOption?.invoke(arg, index, kind)
        when (kind) {
            InterpreterOption.Separator -> return index + 1
            InterpreterOption.Program -> return index
            InterpreterOption.NextProgram -> return if (index + 1 < args.size) index + 1 else -1
            InterpreterOption.Value -> {
                if (index + 1 >= args.size) return -1
                index++
            }
            InterpreterOption.Switch,
            InterpreterOption.Diagnostic -> Unit
        }
        index++
    }
    return args.size
}

private fun pythonOption(arg: String): InterpreterOption? {
    // https://docs.python.org/3/using/cmdline.html
    if (PYTHON_DIAGNOSTICS.matches(arg)) return InterpreterOption.Diagnostic
    if (arg == "--check-hash-based-pycs") return InterpreterOption.Value
    if (arg.startsWith("--check-hash-based-pycs=") || PYTHON_SWITCHES.matches(arg))
        return InterpreterOption.Switch
    val (_, option, value) = PYTHON_ARGUMENT_OPTION.matchEntire(arg)?.destructured ?: return null
    if (option == "c") return null
    if (option == "m")
        return if (value.isEmpty()) InterpreterOption.NextProgram else InterpreterOption.Program
    return if (value.isEmpty()) InterpreterOption.Value else InterpreterOption.Switch
}

private fun pythonLookupOption(
    arg: String,
    index: Int,
    args: List<String>,
    rewrites: MutableMap<Int, List<String>>,
) {
    fun switches(letters: String) = letters.filterNot { it in "quv" }.map { "-$it" }
    if (PYTHON_SWITCHES.matches(arg)) {
        rewrites[index] = switches(arg.drop(1))
        return
    }

    val (flags, operation, attached) =
        PYTHON_ARGUMENT_OPTION.matchEntire(arg)?.destructured ?: return
    val value = attached.ifEmpty { args.getOrNull(index + 1) } ?: return
    rewrites[index] = switches(flags) + listOf("-$operation", value)
    if (attached.isEmpty()) rewrites[index + 1] = emptyList()
}

private fun pythonModuleDelegates(args: List<String>, target: Int): Boolean {
    val attached = PYTHON_ARGUMENT_OPTION.matchEntire(args[target])?.groupValues
    val preceding =
        args.getOrNull(target - 1)?.let { PYTHON_ARGUMENT_OPTION.matchEntire(it)?.groupValues }
    val module =
        when {
            attached?.get(2) == "m" && attached[3].isNotEmpty() -> attached[3]
            preceding?.get(2) == "m" && preceding[3].isEmpty() -> args[target]
            else -> return false
        }
    return module.substringBefore('.').lowercase() in PYTHON_MODULE_LAUNCHERS
}

private val NODE_VALUE_OPTIONS =
    setOf(
        "-r",
        "--require",
        "--import",
        "--loader",
        "--experimental-loader",
        "--conditions",
        "--input-type",
        "--env-file",
        "--env-file-if-exists",
    )
private val NODE_SWITCHES =
    setOf(
        "--enable-source-maps",
        "--watch",
        "--experimental-strip-types",
        "--no-strip-types",
    )
private val NODE_DIAGNOSTICS =
    setOf(
        "--no-warnings",
        "--no-deprecation",
        "--trace-warnings",
        "--trace-deprecation",
        "--watch-preserve-output",
    )

private fun nodeOption(arg: String): InterpreterOption? {
    // https://nodejs.org/api/cli.html
    val name = arg.substringBefore('=')
    if (name in NODE_VALUE_OPTIONS) {
        if ('=' !in arg) return InterpreterOption.Value
        return if (name.startsWith("--")) InterpreterOption.Switch else null
    }
    if (arg in NODE_DIAGNOSTICS) return InterpreterOption.Diagnostic
    return if (arg in NODE_SWITCHES) InterpreterOption.Switch else null
}

private fun rewriteValueOption(
    arg: String,
    index: Int,
    args: List<String>,
    name: String,
    rewrites: MutableMap<Int, List<String>>,
) {
    val equal = arg.indexOf('=')
    val value = if (equal < 0) args.getOrNull(index + 1) ?: return else arg.substring(equal + 1)

    rewrites[index] = listOf(name, value)
    if (equal < 0) rewrites[index + 1] = emptyList()
}

private val PACKAGE_VALUE_OPTIONS =
    setOf(
        "-p",
        "--package",
        "--from",
        "--with",
        "--with-editable",
        "--with-requirements",
        "--python",
        "--project",
        "--config",
        "--registry",
        "--cwd",
        "--dir",
        "-C",
        "--filter",
        "--prefix",
        "-w",
        "--workspace",
        "--cache",
        "--userconfig",
        "--globalconfig",
        "--allow-build",
    )
private val PACKAGE_SWITCHES =
    setOf(
        "-y",
        "--yes",
        "--silent",
        "--ignore-scripts",
        "--offline",
        "--prefer-offline",
        "--no-install",
        "--no",
        "--quiet",
    )
private val OPAQUE_PACKAGE_OPTIONS =
    setOf(
        "-c",
        "--call",
        "--shell-mode",
        "--script-shell",
        "--shell",
        "--use-node-version",
        "--node-options",
    )

private fun packageOption(arg: String): InterpreterOption? {
    if (arg.substringBefore('=') in PACKAGE_VALUE_OPTIONS)
        return if ('=' in arg) InterpreterOption.Switch else InterpreterOption.Value
    return if (arg in PACKAGE_SWITCHES) InterpreterOption.Switch else null
}

private fun pnpmOption(arg: String): InterpreterOption? {
    if (arg == "-r" || arg == "--recursive") return InterpreterOption.Switch
    return packageOption(arg)
}

private fun tsxOption(arg: String): InterpreterOption? {
    if (arg == "--tsconfig") return InterpreterOption.Value
    if (arg == "--no-cache" || arg.startsWith("--tsconfig=")) return InterpreterOption.Switch
    return nodeOption(arg)
}

private val TSX_WATCH_VALUE_OPTIONS = setOf("--include", "--exclude", "--ignore")

private fun tsxWatchOption(arg: String): InterpreterOption? {
    // https://tsx.hirok.io/watch-mode
    if (arg.substringBefore('=') in TSX_WATCH_VALUE_OPTIONS)
        return if ('=' in arg) InterpreterOption.Switch else InterpreterOption.Value
    if (arg == "--clear-screen" || arg.startsWith("--clear-screen="))
        return InterpreterOption.Diagnostic
    return tsxOption(arg) ?: packageOption(arg)
}

private val LAUNCHER_VERSION = Regex("@[^@]+$")

private fun delegatesProgram(specifier: String): Boolean {
    val executable = specifier.substringAfterLast('/').lowercase().replace(LAUNCHER_VERSION, "")
    return executable in RUNNERS ||
        executable in OPAQUE_LAUNCHERS ||
        executable in PROGRAM_LAUNCHERS ||
        executable == "nodejs" ||
        executable.startsWith("ts-node-") ||
        PYTHON_EXECUTABLE.matches(executable)
}

private fun npmExecSettings(args: List<String>): Pair<List<String>, String?>? {
    val options = mutableListOf<String>()
    var firstOperand: String? = null
    var index = 0
    while (index < args.size) {
        val arg = args[index++]
        if (arg == "-" || !arg.startsWith('-')) {
            if (firstOperand == null) firstOperand = arg
            continue
        }

        val kind = packageOption(arg) ?: return null
        options.add(arg)
        if (kind == InterpreterOption.Value) {
            if (index >= args.size) return null
            options.add(args[index++])
        }
    }
    return options to firstOperand
}

private fun npmExecArguments(args: List<String>): List<String>? {
    // npm exec parses package and workspace options until `--`, even after a command name.
    // https://docs.npmjs.com/cli/v11/commands/npm-exec/#npx-vs-npm-exec
    val subcommand = programArgumentIndex(args, ::packageOption)
    if (args.getOrNull(subcommand) != "exec") return null
    val separator = (subcommand + 1..args.lastIndex).firstOrNull { args[it] == "--" }
    val before = args.subList(subcommand + 1, separator ?: args.size)
    val index = programArgumentIndex(before, ::packageOption)
    if (index < 0) return null
    val after = if (separator == null) emptyList() else args.drop(separator + 1)
    if (index == before.size) {
        if (separator == null) return null
        val program = after.firstOrNull() ?: return null
        if (
            program.isEmpty() ||
                program.startsWith('-') ||
                delegatesProgram(program) ||
                delegatesProgram(after.getOrNull(1).orEmpty())
        )
            return null
        if (NAMED_NPM_PACKAGE.matches(program)) return args.take(separator) + program
        return args.take(separator + 2)
    }

    val program = before[index]
    if (delegatesProgram(program)) return null
    if (!NAMED_NPM_PACKAGE.matches(program))
        return if (separator == null) null else args.take(separator + 1)

    val (options, firstOperand) = npmExecSettings(before.drop(index + 1)) ?: return null
    if (delegatesProgram(firstOperand ?: after.firstOrNull().orEmpty())) return null

    return args.take(subcommand + 1) + before.take(index) + options + program
}

private val NAMED_NPM_PACKAGE =
    Regex("""(?:@[A-Za-z\d][\w.-]*/[A-Za-z\d][\w.-]*(?:@[^@\s]+)?|[A-Za-z\d][\w.-]*@[^@\s]+)""")

private fun commandArguments(server: McpDraft): List<String> {
    val tokens = listOf(server.command) + server.args
    val launcher = server.command.substringAfterLast('/').lowercase()
    if (launcher == "npm") {
        val launch = npmExecArguments(server.args)
        return if (launch == null) tokens else listOf(server.command) + launch
    }
    val python = PYTHON_EXECUTABLE.matches(launcher)
    val tsxWatch = launcher == "tsx" && server.args.firstOrNull() == "watch"
    val interpreter =
        when {
            python -> ::pythonOption
            launcher == "tsx" -> if (tsxWatch) ::tsxWatchOption else ::tsxOption
            launcher == "node" || launcher == "nodejs" -> ::nodeOption
            else -> null
        }
    if (interpreter != null) {
        val leading = if (tsxWatch) server.args.take(1) else emptyList()
        val remaining = server.args.drop(leading.size)
        val rewrites = mutableMapOf<Int, List<String>>()
        var separatedTarget = false
        val target =
            programArgumentIndex(remaining, interpreter) { arg, index, kind ->
                when {
                    kind == InterpreterOption.Separator -> {
                        separatedTarget = true
                        val script = remaining.getOrNull(index + 1)
                        val subcommand =
                            !python &&
                                (script == "inspect" || (launcher == "tsx" && script == "watch"))
                        if (!script.isNullOrEmpty() && !script.startsWith('-') && !subcommand)
                            rewrites[index] = emptyList()
                    }
                    kind == InterpreterOption.Diagnostic -> rewrites[index] = emptyList()
                    python -> pythonLookupOption(arg, index, remaining, rewrites)
                    else -> {
                        val name = arg.substringBefore('=')
                        if (name in NODE_VALUE_OPTIONS)
                            rewriteValueOption(
                                arg,
                                index,
                                remaining,
                                if (name == "-r") "--require" else name,
                                rewrites,
                            )
                    }
                }
            }
        val script = remaining.getOrNull(target)
        if (
            script.isNullOrEmpty() ||
                script == "-" ||
                (!python && script == "inspect" && !separatedTarget) ||
                (python && pythonModuleDelegates(remaining, target))
        )
            return tokens
        val optionsAndTarget =
            remaining.take(target + 1).flatMapIndexed { index, arg ->
                rewrites[index] ?: listOf(arg)
            }
        return listOf(server.command) + leading + optionsAndTarget
    }
    val subcommandIndex =
        if (launcher == "pnpm") programArgumentIndex(server.args, ::pnpmOption) else 0
    val subcommand = server.args.getOrNull(subcommandIndex).orEmpty()
    val hasSubcommand = PROGRAM_SUBCOMMANDS[launcher]?.contains(subcommand) == true
    if (hasSubcommand || launcher in PROGRAM_LAUNCHERS) {
        val start = if (hasSubcommand) subcommandIndex + 1 else 0
        val option = if (launcher == "pnpm") ::pnpmOption else ::packageOption
        val remaining = server.args.drop(start)
        val rewrites = mutableMapOf<Int, List<String>>()
        val offset =
            programArgumentIndex(remaining, option) { arg, index, kind ->
                if (launcher == "npx") {
                    if (kind == InterpreterOption.Switch && arg == "-y")
                        rewrites[index] = listOf("--yes")
                    else if (arg == "-p" || arg == "--package" || arg.startsWith("--package="))
                        rewriteValueOption(arg, index, remaining, "--package", rewrites)
                }
            }
        val target = start + offset
        if (offset >= 0 && target < server.args.size && !delegatesProgram(server.args[target])) {
            val tail = server.args.drop(target + 1)
            if (tail.firstOrNull()?.let(::delegatesProgram) == true) return tokens
            val optionsAndTarget =
                remaining.take(offset + 1).flatMapIndexed { index, arg ->
                    rewrites[index] ?: listOf(arg)
                }
            val prefix = listOf(server.command) + server.args.take(start) + optionsAndTarget
            val pnpmExec = launcher == "pnpm" && subcommand == "exec"
            val namedNpxPackage =
                launcher == "npx" && NAMED_NPM_PACKAGE.matches(server.args[target])
            if (pnpmExec || namedNpxPackage) return prefix

            // npx passes later flags to the program. Other package runners may still use them.
            val lateOptions = if (launcher == "npx") emptyList() else tail.takeWhile { it != "--" }
            if (
                lateOptions.none { arg ->
                    val name = arg.substringBefore('=')
                    name in PACKAGE_VALUE_OPTIONS || name in OPAQUE_PACKAGE_OPTIONS
                }
            ) {
                val operands = tail.takeWhile { !it.startsWith('-') }
                return prefix + operands
            }
        }
        return tokens
    }

    if (launcher in RUNNERS || launcher in OPAQUE_LAUNCHERS) return tokens

    // Keep operands and valued options in the identity of an unknown command.
    val lastOperand = server.args.indexOfLast { !TRAILING_SWITCH.matches(it) }
    return tokens.take(lastOperand + 2)
}

private val PROGRAM_ENVIRONMENT =
    setOf(
        "BASH_ENV",
        "ENV",
        "SHELL",
        "COMSPEC",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
        "CLASSPATH",
        "TSX_TSCONFIG_PATH",
        "JAVA_TOOL_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "XDG_CONFIG_HOME",
        "XDG_CONFIG_DIRS",
        "XDG_DATA_HOME",
        "XDG_DATA_DIRS",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    )
private val PROGRAM_ENVIRONMENT_PREFIXES =
    listOf(
        "PYTHON",
        "RUBY",
        "PERL",
        "NODE_",
        "LD_",
        "LUA_",
        "DENO_",
        "BUN_",
        "NPM_CONFIG_",
        "PNPM_",
        "YARN_",
        "COREPACK_",
        "PIP_",
        "PIPX_",
        "UV_",
        "MISE_",
        "TS_NODE_",
        "GEM_",
        "BUNDLE_",
        "DOCKER_",
        "PODMAN_",
        "CONTAINER_",
        "CONTAINERS_",
    )
private val OUTPUT_ENVIRONMENT =
    setOf(
        "PYTHONUNBUFFERED",
        "NODE_DEBUG",
        "NODE_DEBUG_NATIVE",
        "NODE_DISABLE_COLORS",
        "NODE_NO_WARNINGS",
        "NPM_CONFIG_LOGLEVEL",
        "DOCKER_CLI_HINTS",
    )

internal fun commandLookupVariable(key: String): Boolean {
    val name = key.trim().uppercase()
    return name !in OUTPUT_ENVIRONMENT &&
        !name.startsWith("RUBY_GC_") &&
        (name in PROGRAM_ENVIRONMENT || PROGRAM_ENVIRONMENT_PREFIXES.any { name.startsWith(it) })
}

/** Preserve pasted replacements when the program and its lookup environment are unchanged. */
internal fun commandProgram(server: McpDraft) =
    commandArguments(server) to commandLookupEnvironment(server.env, server.environmentPlaceholders)

internal fun commandLookupEnvironment(
    rows: List<McpVariable>,
    placeholders: Map<String, String> = emptyMap(),
) =
    rows
        .filter { commandLookupVariable(it.key) }
        .associate { it.key.trim() to (it.value to placeholders[it.key]) }

private fun packageName(command: String, args: List<String>): String {
    val tokens = listOf(command) + args
    val candidate =
        tokens.getOrNull(packageArgumentIndex(tokens))
            ?: run {
                val executable = command.split('/').last()
                return if (confidentialNamePart(command) || confidentialNamePart(executable)) "MCP"
                else words(executable)
            }

    val withoutVersion =
        candidate.replaceFirst(Regex("(?!^)@[^/@]*$"), "").replaceFirst(Regex(":[^/:]+$"), "")
    val segments = withoutVersion.removePrefix("@").split('/').filter { it.isNotEmpty() }
    for (segment in segments.asReversed()) {
        val stripped =
            segment
                .replaceFirst(Regex("\\.(m?js|ts|py)$"), "")
                .replaceFirst(Regex("^(mcp-server-|server-|mcp-)"), "")
                .replaceFirst(Regex("(-mcp-server|-mcp|-server)$"), "")
        if (confidentialNamePart(segment) || confidentialNamePart(stripped)) return "MCP"
        if (stripped.isNotEmpty() && stripped != "mcp" && stripped != "server")
            return words(stripped)
    }

    val fallback = segments.firstOrNull() ?: candidate
    return if (confidentialNamePart(fallback)) "MCP" else words(fallback)
}

/** A name to start from: the configuration key, the package or the host. */
fun suggestedName(server: McpDraft): String {
    if (server.key.isNotEmpty()) return words(server.key)
    return if (server.transport == "http") hostName(server.url)
    else packageName(server.command, server.args)
}

internal fun limitMcpName(value: String): String =
    if (value.codePointCount(0, value.length) <= 100) value
    else value.substring(0, value.offsetByCodePoints(0, 100))

/** Splits a command line like a POSIX shell: quotes group words, backslashes escape. */
fun splitCommand(line: String): List<String>? {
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
        } else if (char == '\\') {
            if (index + 1 == line.length) return null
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

    if (quote != null) return null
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

private fun commandDraft(arguments: List<String>): McpDraft {
    val parts = arguments.toMutableList()
    val env = mutableMapOf<String, McpVariable>()
    val environmentPlaceholders = mutableMapOf<String, String>()
    while (parts.isNotEmpty() && ENV_ASSIGNMENT_ANY_CASE.containsMatchIn(parts[0])) {
        val assignment = parts.removeAt(0)
        val key = assignment.substringBefore('=')
        val text = assignment.substringAfter('=')
        val parsed = variable(key, text)
        env[key] = parsed
        if (parsed.missing) environmentPlaceholders[key] = text
        else environmentPlaceholders.remove(key)
    }

    val server =
        McpDraft(
            transport = "stdio",
            command = parts.firstOrNull().orEmpty(),
            args = parts.drop(1),
            env = env.values.toList(),
            environmentPlaceholders = environmentPlaceholders,
        )
    return server.copy(name = suggestedName(server))
}

private val JsonElement?.string: String?
    get() = (this as? JsonPrimitive)?.takeIf { it.isString }?.content

private val BEARER = Regex("^bearer(?:\\s+|$)", RegexOption.IGNORE_CASE)
private val HEADER_PLACEHOLDER = Regex("""<[^<>]*>|\$\{[^}]*\}""")
private val HEADER_TOKEN = Regex("[a-z0-9_-]+", RegexOption.IGNORE_CASE)

private fun bareHeaderPlaceholder(text: String): Boolean =
    text.isEmpty() ||
        HEADER_PLACEHOLDER.matches(text) ||
        (HEADER_TOKEN.matches(text) && isPlaceholder(text))

/** The bearer token of an `Authorization` header, and the headers Cairn cannot send. */
private fun headerCredentials(headers: JsonElement?): Pair<String?, List<String>> {
    val unsupported = mutableListOf<String>()
    var token: String? = null
    if (headers !is JsonObject) return token to unsupported
    for ((name, value) in headers) {
        val text = value.string?.trim()
        if (
            name.lowercase() == "authorization" &&
                text != null &&
                (BEARER.containsMatchIn(text) || bareHeaderPlaceholder(text))
        )
            token = text.replaceFirst(BEARER, "")
        else unsupported += name
    }

    return token to unsupported
}

private fun JsonObject.describesServer() =
    "command" in this || "url" in this || "serverUrl" in this || "httpUrl" in this

private val SERVER_MAP_KEYS = listOf("mcpServers", "servers", "mcp_servers", "context_servers")
private val REMOTE_URL_KEYS = listOf("url", "serverUrl", "httpUrl")

private fun serverMap(root: JsonObject): Map<String, JsonElement>? {
    for (key in SERVER_MAP_KEYS) {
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
private fun text(value: JsonPrimitive): String =
    when (value) {
        is JsonNull -> ""
        else ->
            if (value.isString) value.content
            else value.content.toDoubleOrNull()?.let(::jsNumberString) ?: value.content
    }

private fun configDraft(key: String, value: JsonElement): McpDraft? {
    if (value !is JsonObject) return null
    val url = REMOTE_URL_KEYS.firstNotNullOfOrNull {
        value[it].string?.trim()?.ifEmpty { null }
    }
    val command = value["command"].string
    val server =
        if (!url.isNullOrEmpty()) {
            val headers = value["headers"]
            val invalidHeaders = headers != null && headers != JsonNull && headers !is JsonObject
            val (token, unsupported) = headerCredentials(headers)
            McpDraft(
                key = key,
                url = url.trim(),
                invalidUrl = !validHttpEndpoint(url.trim()),
                token = if (token != null && !isPlaceholder(token)) token else "",
                tokenMissing = token != null && isPlaceholder(token),
                unsupportedHeaders = unsupported,
                invalidHeaders = invalidHeaders,
                legacySse = value["type"].string == "sse" || value["transport"].string == "sse",
            )
        } else if (command != null && command.isNotBlank()) {
            val rawArgs = value["args"]
            val args =
                when (rawArgs) {
                    null -> emptyList()
                    is JsonArray ->
                        rawArgs.mapNotNull { it.string }.takeIf { it.size == rawArgs.size }
                    else -> null
                }
            val rawEnvironment = value["env"]
            val environment = rawEnvironment as? JsonObject
            val invalidEnvironment =
                rawEnvironment != null &&
                    rawEnvironment != JsonNull &&
                    (environment == null || environment.values.any { it !is JsonPrimitive })
            McpDraft(
                key = key,
                transport = "stdio",
                command = command.trim(),
                args = args.orEmpty(),
                invalidArguments = args == null,
                invalidEnvironment = invalidEnvironment,
                env =
                    environment
                        .takeUnless { invalidEnvironment }
                        .orEmpty()
                        .map { (name, atom) ->
                            variable(name, text(atom as JsonPrimitive), atom is JsonNull)
                        },
            )
        } else {
            return null
        }

    return server.copy(name = suggestedName(server))
}

private fun validHttpEndpoint(value: String): Boolean {
    if (
        !Regex("^https?://", RegexOption.IGNORE_CASE).containsMatchIn(value) ||
            value.codePointCount(0, value.length) > 2000
    )
        return false
    val url = value.toHttpUrlOrNull() ?: return false
    return url.username.isEmpty() && url.password.isEmpty() && url.fragment == null
}

private val CONFIG_PLACEHOLDER = Regex("\\$\\{[^\\s{}]+\\}|<[A-Za-z][A-Za-z0-9_-]*>")

/** Values that must be replaced in a pasted endpoint or command before adding it. */
fun McpDraft.hasEndpointPlaceholders(): Boolean =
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
                input.takeIf(::strictJsonTokens)?.let(wireJson::parseToJsonElement)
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
        if (!validHttpEndpoint(input))
            return McpPaste.Invalid(
                "Saisissez une URL HTTP(S) sans identifiants intégrés ni fragment."
            )
        val server = McpDraft(url = input)
        return McpPaste.Url(server.copy(name = suggestedName(server)))
    }

    if (URL_WITH_AUTHORITY.containsMatchIn(input))
        return McpPaste.Invalid("Utilisez une URL http:// ou https://.")

    val parts =
        splitCommand(text)
            ?: return McpPaste.Invalid(
                "Complétez le texte entre guillemets ou échappé dans la commande."
            )
    val server = commandDraft(parts)
    return if (server.command.isEmpty())
        McpPaste.Invalid("Saisissez la commande qui lance le serveur.")
    else McpPaste.Command(server)
}

/**
 * The copy that may survive process death. Keep pastes with recognized credentials in memory,
 * including an `Authorization` token or another header value, an environment value or a leading
 * `NAME=value` that is not a placeholder, an argument following or attached to a credential-named
 * flag or to `--header`/`-H`, an argument holding `Authorization:` or starting with `Bearer `, an
 * argument or URL path segment shaped like a generated key, or a URL (pasted or as an argument)
 * carrying a query or user info. Text that cannot be read is treated as holding one. This is a
 * heuristic: a secret of another shape (a short positional argument, say) is not recognised.
 */
fun savedMcpPaste(text: String): String? {
    if (boundedMcpSavedText(text) == null) return null
    fun McpDraft.holdsSecret(): Boolean {
        return token.isNotEmpty() ||
            invalidArguments ||
            invalidEnvironment ||
            invalidHeaders ||
            invalidUrl ||
            unsupportedHeaders.isNotEmpty() ||
            env.any { it.value.isNotEmpty() && !it.missing } ||
            endpointHoldsSecret(url, command, args)
    }
    return when (val parsed = parseMcpInput(text)) {
        McpPaste.Empty -> text
        is McpPaste.Invalid -> null
        is McpPaste.Url -> text.takeUnless { parsed.draft.holdsSecret() }
        is McpPaste.Command -> {
            val parts = splitCommand(text)
            text.takeUnless {
                parts == null || parsed.draft.holdsSecret() || argumentsHoldSecret(parts)
            }
        }
        is McpPaste.Config -> {
            val source = wireJson.parseToJsonElement(text.trim()) as JsonObject
            if (
                !verifiableConfigShape(source) ||
                    parsed.skipped.isNotEmpty() ||
                    parsed.drafts.any { it.holdsSecret() }
            )
                null
            // Store the checked JSON tree. The original text may contain duplicate keys
            // whose discarded values were never part of the parsed definition.
            else boundedMcpSavedText(source.toString())
        }
    }
}

// A bundle can hold several MCP fields alongside the rest of the activity state.
internal fun boundedMcpSavedText(value: String): String? = value.takeIf { it.length <= 24 * 1024 }

/** Keep only JSON configurations whose structure the draft's secret check can verify. */
private fun verifiableConfigShape(root: JsonObject): Boolean {
    val wrapper = (SERVER_MAP_KEYS + "mcp").firstOrNull { root[it] is JsonObject }
    if (wrapper != null && root.size != 1) return false
    if (wrapper == "mcp") return verifiableConfigShape(root.getValue(wrapper) as JsonObject)
    val definitions = serverMap(root) ?: return false
    return definitions.values.all { raw ->
        val server = raw as? JsonObject ?: return@all false
        val urlKeys = REMOTE_URL_KEYS.filter(server::containsKey)
        val common = setOf("type", "transport")
        val transportNames = setOf("http", "stdio", "sse", "streamable-http", "streamableHttp")
        if (common.any { key -> key in server && server[key].string !in transportNames })
            return@all false
        if (urlKeys.isEmpty()) {
            val args = server["args"]
            val env = server["env"]
            (server.keys - common - setOf("command", "args", "env")).isEmpty() &&
                (args == null || (args is JsonArray && args.all { it.string != null })) &&
                (env == null ||
                    (env is JsonObject &&
                        env.values.all {
                            it is JsonNull || it.string?.let(::isSavedPlaceholder) == true
                        }))
        } else {
            val headers = server["headers"]
            urlKeys.size == 1 &&
                (server.keys - common - urlKeys.toSet() - "headers").isEmpty() &&
                (headers == null ||
                    (headers is JsonObject &&
                        headers.size <= 1 &&
                        headers.all { (key, value) ->
                            key.equals("Authorization", ignoreCase = true) &&
                                value.string
                                    ?.trim()
                                    ?.replaceFirst(BEARER, "")
                                    ?.let(::isSavedPlaceholder) == true
                        }))
        }
    }
}

private val SECRET_FLAG =
    Regex("token|key|secret|passw|auth|api|credential|bearer", RegexOption.IGNORE_CASE)
private val AUTHORIZATION = Regex("authorization:|^bearer\\s", RegexOption.IGNORE_CASE)
private val FLAG = Regex("^--?([A-Za-z0-9_.-]+)(?:=(.*))?$", RegexOption.DOT_MATCHES_ALL)
private val ATTACHED_ENVIRONMENT =
    Regex("""^-[diPqt]*e=?([A-Za-z_]\w*=.*)$""", RegexOption.DOT_MATCHES_ALL)
private val GROUPED_HEADER = Regex("""^-[46fgGIikLNnOqsSv]+H=?(.*)$""", RegexOption.DOT_MATCHES_ALL)
private val KEY_CHARACTERS = Regex("[A-Za-z0-9_.~+%=-]+")
private val BASE64_KEY_CHARACTERS = Regex("[A-Za-z0-9+/]+={0,2}")

/**
 * A value shaped like a generated key, including JWT and Base64 characters. The manager's anonymous
 * probe uses the same conservative check for URL paths.
 */
private fun looksLikeKey(value: String): Boolean {
    val remainder = value.length % 4
    val base64Length = remainder == 0 || (!value.endsWith('=') && remainder != 1)
    return value.length >= 20 &&
        (KEY_CHARACTERS.matches(value) || (base64Length && BASE64_KEY_CHARACTERS.matches(value))) &&
        value.any { it.isDigit() } &&
        value.any { it.isLetter() }
}

private fun urlHoldsSecret(value: String): Boolean {
    value.toHttpUrlOrNull()?.let { url ->
        return url.query != null ||
            url.fragment != null ||
            url.username.isNotEmpty() ||
            url.password.isNotEmpty() ||
            url.encodedPathSegments.any(::looksLikeKey) ||
            url.pathSegments.any(::looksLikeKey)
    }

    // Command arguments can carry connection strings outside HTTP, including multi-host DSNs.
    val argument = value.trim()
    val jdbc = JDBC_URL.containsMatchIn(argument)
    if (jdbc && argument.any { it in "?#;@" }) return true

    val endpoint = if (jdbc) argument.substringAfter(':') else argument
    val prefix = URL_WITH_AUTHORITY.find(endpoint) ?: return false
    val address = endpoint.drop(prefix.value.length)
    if ('?' in address || '#' in address || '@' in address.substringBefore('/')) return true

    return address.substringAfter('/', "").split('/').any(::looksLikeKey)
}

fun endpointHoldsSecret(url: String, command: String, args: List<String>): Boolean =
    urlHoldsSecret(url) ||
        urlHoldsSecret(command) ||
        AUTHORIZATION.containsMatchIn(command) ||
        ENV_ASSIGNMENT_ANY_CASE.containsMatchIn(command) ||
        looksLikeKey(command) ||
        looksLikeKey(command.substringAfterLast('/')) ||
        argumentsHoldSecret(args)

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
        val groupedHeader = GROUPED_HEADER.matchEntire(argument)
        val headerValue =
            when {
                name.equals("header", ignoreCase = true) || name == "H" -> inline ?: next
                argument.startsWith("-H") -> argument.drop(2)
                groupedHeader != null -> groupedHeader.groupValues[1].ifEmpty { next }
                else -> null
            }
        val environment = name == "e" || name.equals("env", ignoreCase = true)
        val assignment =
            if (environment) inline ?: next
            else ATTACHED_ENVIRONMENT.matchEntire(argument)?.groupValues?.get(1) ?: argument
        when {
            looksLikeKey(argument) -> true
            // An `Authorization: Bearer …` header in any form.
            AUTHORIZATION.containsMatchIn(argument) -> true
            urlHoldsSecret(inline ?: argument) -> true
            assignment != null &&
                ENV_ASSIGNMENT_ANY_CASE.containsMatchIn(assignment) &&
                !isSavedPlaceholder(assignment.substringAfter('=')) -> true
            headerValue != null -> !isSavedPlaceholder(headerValue)
            flag == null || !SECRET_FLAG.containsMatchIn(name) -> false
            inline != null -> !isSavedPlaceholder(inline)
            else -> next != null && !isSavedPlaceholder(next)
        }
    }

private val JSON_NUMBER = Regex("-?(0|[1-9]\\d*)(\\.\\d+)?([eE][+-]?\\d+)?")
private const val JSON_VALUE_END = " \t\r\n,]}"

/** Validate original tokens before Kotlin JSON parsing can replace duplicate keys. */
private fun strictJsonTokens(text: String): Boolean {
    var cursor = 0
    while (cursor < text.length) {
        when (text[cursor]) {
            in " \t\r\n{}[],:" -> cursor++
            '"' -> cursor = jsonStringEnd(text, cursor + 1) ?: return false
            else -> {
                val end =
                    when (text[cursor]) {
                        't' -> if (text.startsWith("true", cursor)) cursor + 4 else return false
                        'f' -> if (text.startsWith("false", cursor)) cursor + 5 else return false
                        'n' -> if (text.startsWith("null", cursor)) cursor + 4 else return false
                        '-',
                        in '0'..'9' ->
                            JSON_NUMBER.matchAt(text, cursor)?.range?.last?.plus(1) ?: return false
                        else -> return false
                    }
                if (end < text.length && text[end] !in JSON_VALUE_END) return false
                cursor = end
            }
        }
    }
    return true
}

private fun jsonStringEnd(text: String, start: Int): Int? {
    var cursor = start
    while (cursor < text.length) {
        when (text[cursor++]) {
            '"' -> return cursor
            in '\u0000'..'\u001f' -> return null
            '\\' -> {
                when (text.getOrNull(cursor++)) {
                    '"',
                    '\\',
                    '/',
                    'b',
                    'f',
                    'n',
                    'r',
                    't' -> Unit
                    'u' ->
                        repeat(4) {
                            val digit = text.getOrNull(cursor++) ?: return null
                            if (digit !in '0'..'9' && digit.lowercaseChar() !in 'a'..'f')
                                return null
                        }
                    else -> return null
                }
            }
        }
    }
    return null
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
