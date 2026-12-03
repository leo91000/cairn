@file:OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.McpEnvironment
import build.cairn.contracts.McpInput
import build.cairn.contracts.ProbeMcpInput
import build.cairn.contracts.ProbeMcpOutput
import build.cairn.contracts.TestMcpAtRevisionInput
import build.cairn.contracts.createMcp
import build.cairn.contracts.probeMcp
import build.cairn.contracts.testMcpAtRevision
import java.security.SecureRandom
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.SetSerializer
import kotlinx.serialization.builtins.serializer
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

/** Keys of the sheet's in-memory state, forgotten when it closes or opens again. */
internal const val SHEET_STATE = "mcp-add-sheet-"

/** Detection waits at most this long before the person may add with the sign-in they chose. */
internal const val SLOW_PROBE_MS = 8_000L

private const val EXAMPLE_URL = "https://mcp.linear.app/mcp"
private const val EXAMPLE_COMMAND = "npx -y @playwright/mcp@latest"

private fun resetPastedEnvironment(
    rows: List<McpVariable>,
    sourceRows: List<McpVariable>,
    keep: McpVariable? = null,
): List<McpVariable> {
    val raw = sourceRows.associateBy { it.key }
    return rows.map { row ->
        if (row === keep || !row.pasted) return@map row
        val source = raw[row.key.trim()]
        row.copy(
            value = source?.value.orEmpty(),
            missing = source?.missing ?: (row.missing || row.value.isNotEmpty()),
        )
    }
}

@Composable
private fun McpEnvironmentValueField(
    label: String,
    variable: McpVariable,
    required: Boolean,
    enabled: Boolean,
    edit: (String, Boolean) -> Unit,
) {
    var initialEntry by remember(variable.key) { mutableStateOf(false) }
    SecretField(
        label,
        variable.value,
        enabled = enabled,
        // Required values can be entered in either order, including incremental typing.
        modifier =
            Modifier.onFocusChanged {
                initialEntry = it.isFocused && required && variable.value.isEmpty()
            },
    ) { value ->
        edit(value, initialEntry)
    }
}

@Serializable private data class ImportAcknowledgment(val id: String, val endpoint: String)

internal data class PendingMcpCreate(
    val endpoint: String,
    val input: McpInput,
    val legacy: Boolean,
    val rejected: Boolean = false,
)

private data class CreatedMcp(
    val view: Mcp,
    val guardsRevision: Boolean,
    val wasRemoved: (String) -> Boolean,
)

@Serializable
private data class McpAddSubmission(
    val creationIds: Map<String, String> = emptyMap(),
    val plannedStanzas: Set<String> = emptySet(),
    val acknowledgedStanzas: Map<String, ImportAcknowledgment> = emptyMap(),
    val sentCreationIds: Set<String> = emptySet(),
    val unconfirmedCreations: Map<String, String> = emptyMap(),
    val legacyCreations: Set<String> = emptySet(),
    val submittedConfigProbes: Map<String, ProbeMcpOutput?> = emptyMap(),
    val inspectAfterRestore: Boolean = false,
    val interruptedSingles: Set<String> = emptySet(),
)

private sealed interface McpAddCompletion {
    data object Close : McpAddCompletion

    data class Open(val route: String) : McpAddCompletion
}

private fun McpDraft.input(
    creationId: String,
    auth: String = "none",
    allowPrivateNetwork: Boolean = false,
    token: String? = null,
    clientId: String = "",
    scopes: String = "",
    clientSecret: String? = null,
): McpInput {
    val variables = env.filter { it.key.isNotBlank() }
    return McpInput(
        creationId = creationId,
        name = limitMcpName(name.trim()),
        transport = transport,
        url = url,
        command = command,
        args = args,
        auth = auth,
        clientId = clientId,
        scopes = scopes,
        allowPrivateNetwork = allowPrivateNetwork,
        enabled = true,
        enabledTools = null,
        removeEnv = emptyList(),
        env =
            variables
                .takeIf { it.isNotEmpty() }
                ?.let { list -> McpEnvironment(list.associate { it.key.trim() to it.value }) },
        token = token,
        clientSecret = clientSecret,
    )
}

/** Servers that need changes in the pasted configuration before they can be added. */
private fun McpDraft.unsupported() =
    invalidArguments ||
        invalidEnvironment ||
        invalidHeaders ||
        invalidUrl ||
        unsupportedHeaders.isNotEmpty() ||
        legacySse ||
        hasEndpointPlaceholders() ||
        hasDuplicateEnvironment(env)

private fun McpDraft.endpoint() =
    if (transport == "http") url else (listOf(command) + args).joinToString(" ")

/** A token is needed: the configuration left a placeholder, or the server's probe asks for one. */
private fun ProbeMcpOutput.usable() = !skipped && reachable && error.isBlank()

private fun ProbeMcpOutput.detectedAuth() = auth.takeIf {
    !skipped && (auth != "none" || (reachable && error.isBlank()))
}

private fun ProbeMcpOutput?.needsPrivate(mayUseOAuth: Boolean): Boolean {
    if (this?.privateNetwork != true) return false
    return mayUseOAuth || (endpointPrivateNetwork ?: (toolCount == null))
}

private fun ProbeMcpOutput?.privateOAuthOnly() =
    this?.endpointPrivateNetwork == false &&
        error == "Private network access is disabled for this connection."

private fun McpDraft.needsToken(detection: ProbeMcpOutput?) =
    tokenMissing || detection?.detectedAuth() == "bearer"

private fun McpDraft.missing(detection: ProbeMcpOutput?) =
    env.count { it.missing && it.value.isEmpty() } +
        if (needsToken(detection) && token.isEmpty()) 1 else 0

private val privatePasteIdentityKey by lazy {
    SecretKeySpec(ByteArray(32).also(SecureRandom()::nextBytes), "HmacSHA256")
}

private fun pasteIdentity(value: String, confidential: Boolean = false): String {
    val bytes = value.toByteArray()
    val digest =
        if (confidential)
            Mac.getInstance("HmacSHA256").run {
                init(privatePasteIdentityKey)
                doFinal(bytes)
            }
        else java.security.MessageDigest.getInstance("SHA-256").digest(bytes)
    return digest.joinToString("") { "%02x".format(it) }
}

private fun McpDraft.endpointKey(): String {
    val parts =
        if (transport == "http") listOf(transport, url) else listOf(transport, command) + args
    return pasteIdentity(
        wireJson.encodeToString(ListSerializer(String.serializer()), parts),
        confidential = endpointHoldsSecret(url, command, args),
    )
}

private fun McpDraft.creationKey(): String =
    pasteIdentity(
        wireJson.encodeToString(ListSerializer(String.serializer()), listOf(key, endpointKey()))
    )

private val pasteSaver =
    Saver<MutableState<String>, String>(
        save = { savedMcpPaste(it.value) },
        restore = { mutableStateOf(it) },
    )

/**
 * Adding an MCP starts from one field that accepts a URL, a command line or an mcpServers
 * configuration. A URL is probed before saving: its name, its sign-in and whether it needs private
 * network access, which the sheet only asks for then. One button adds and signs in or tests.
 */
@Composable
internal fun McpAddSheet(
    vm: CairnViewModel,
    state: Workspace,
    /** The connections the MCP list shows: duplicates are checked against what the person sees. */
    connections: List<Mcp>,
    createCheck: MutableState<Boolean>,
    pendingCreates: MutableState<Map<String, PendingMcpCreate>>,
    close: () -> Unit,
    opened: (String) -> Unit,
) {
    val captureBrowser = LocalMcpBrowserTarget.current
    val sheetTarget = remember { vm.api }
    val editable = !state.busy
    var currentConnections by rememberInMemory("${SHEET_STATE}connections") { connections }
    SideEffect { currentConnections = connections }
    // Choices survive process death; typed secrets (and a paste holding one) only survive a
    // configuration change, in memory.
    val savedText = rememberSaveable(saver = pasteSaver) { mutableStateOf("") }
    var text by rememberInMemory("${SHEET_STATE}text", savedText)
    val parsed = remember(text) { parseMcpInput(text) }
    val confidentialPaste = remember(text) { savedMcpPaste(text) == null }
    val single = (parsed as? McpPaste.Url)?.draft ?: (parsed as? McpPaste.Command)?.draft
    val unresolvedSingle = single?.hasEndpointPlaceholders() == true
    val probed = single?.takeIf { it.transport == "http" && !unresolvedSingle }?.url
    val urlHash =
        remember(probed) {
            probed
                ?.let { pasteIdentity(it, confidential = endpointHoldsSecret(it, "", emptyList())) }
                .orEmpty()
        }

    var name by rememberSaveable { mutableStateOf("") }
    var nameEdited by rememberSaveable { mutableStateOf(false) }
    var auth by rememberSaveable { mutableStateOf("none") }
    var authChosen by rememberSaveable { mutableStateOf(false) }
    var token by rememberInMemory("${SHEET_STATE}token") { "" }
    val savedClientId =
        rememberSaveable(saver = jsonStateSaver(String.serializer())) {
            mutableStateOf("")
        }
    var clientId by rememberInMemory("${SHEET_STATE}client-id", savedClientId)
    var clientSecret by rememberInMemory("${SHEET_STATE}clientSecret") { "" }
    var clientSecretWasEntered by rememberSaveable { mutableStateOf(false) }
    val savedScopes =
        rememberSaveable(saver = jsonStateSaver(String.serializer())) {
            mutableStateOf("")
        }
    var scopes by rememberInMemory("${SHEET_STATE}scopes", savedScopes)
    var oauthDetails by rememberSaveable { mutableStateOf(false) }
    var privateUrlHash by rememberSaveable { mutableStateOf("") }
    val allowPrivate = urlHash.isNotEmpty() && privateUrlHash == urlHash
    var appliedSingle by rememberSaveable { mutableStateOf<String?>(null) }
    var previousSingleKey by rememberSaveable { mutableStateOf<String?>(null) }
    val savedEnv =
        rememberSaveable(
            saver =
                Saver<MutableState<List<McpVariable>>, String>(
                    save = { state ->
                        val rows =
                            state.value.map {
                                it.copy(value = "", missing = it.missing || it.value.isNotEmpty())
                            }
                        boundedMcpSavedText(
                            wireJson.encodeToString(ListSerializer(McpVariable.serializer()), rows)
                        )
                    },
                    restore = {
                        mutableStateOf(
                            wireJson.decodeFromString(ListSerializer(McpVariable.serializer()), it)
                        )
                    },
                )
        ) {
            mutableStateOf(emptyList<McpVariable>())
        }
    var env by rememberInMemory("${SHEET_STATE}env", savedEnv)
    var previousCommand by rememberInMemory<McpDraft?>("${SHEET_STATE}previousCommand") { null }
    var envInitialized by rememberInMemory("${SHEET_STATE}envInit") { false }

    var probe by remember { mutableStateOf<ProbeMcpOutput?>(null) }
    var probing by remember { mutableStateOf(false) }
    var singleProbeGeneration by remember { mutableIntStateOf(0) }
    // The last answer about private access, kept while a new probe runs so its switch stays.
    var lastNetworkProbe by remember { mutableStateOf<ProbeMcpOutput?>(null) }
    // The probe of the pasted URL, or those of a pasted configuration, took too long to wait for.
    var slowProbe by remember { mutableStateOf(false) }
    var slowConfig by remember { mutableStateOf(false) }
    // The address and private access the last finished probe was for.
    var settled by remember { mutableStateOf<Pair<String, Boolean>?>(null) }

    // A pasted configuration: each server keeps its own values and detected sign-in; a key mapped
    // to null is still being checked.
    var drafts by rememberInMemory("${SHEET_STATE}drafts") { emptyList<McpDraft>() }
    val savedChosen =
        rememberSaveable(saver = jsonStateSaver(SetSerializer(String.serializer()))) {
            mutableStateOf(emptySet())
        }
    var chosen by rememberInMemory("${SHEET_STATE}chosen", savedChosen)
    // A write may finish after rotation. Share its state with the recreated sheet.
    val savedSubmission =
        rememberSaveable(
            saver =
                jsonStateSaver(McpAddSubmission.serializer()) {
                    McpAddSubmission(inspectAfterRestore = it.unconfirmedCreations.isNotEmpty())
                }
        ) {
            val pending = pendingCreates.value
            mutableStateOf(
                McpAddSubmission(
                    sentCreationIds = pending.keys,
                    unconfirmedCreations = pending.mapValues { (_, entry) -> entry.endpoint },
                    legacyCreations = pending.filterValues { it.legacy }.keys,
                )
            )
        }
    var submission by rememberInMemory("${SHEET_STATE}submission", savedSubmission)
    var detected by remember { mutableStateOf(emptyMap<String, ProbeMcpOutput?>()) }
    // Private network access each pasted server was explicitly granted, by key: never implied.
    val savedPrivateAllowed =
        rememberSaveable(
            saver = jsonStateSaver(MapSerializer(String.serializer(), Boolean.serializer()))
        ) {
            mutableStateOf(emptyMap())
        }
    var privateAllowed by rememberInMemory("${SHEET_STATE}private-allowed", savedPrivateAllowed)
    // The names given to pasted servers, and which paste the choices belong to.
    val savedConfigNames =
        rememberSaveable(
            saver = jsonStateSaver(MapSerializer(String.serializer(), String.serializer()))
        ) {
            mutableStateOf(emptyMap())
        }
    var configNames by rememberInMemory("${SHEET_STATE}config-names", savedConfigNames)
    var configTokenKeys by
        rememberSaveable(saver = jsonStateSaver(SetSerializer(String.serializer()))) {
            mutableStateOf(emptySet())
        }
    val savedConfigClientIds =
        rememberSaveable(
            saver = jsonStateSaver(MapSerializer(String.serializer(), String.serializer()))
        ) {
            mutableStateOf(emptyMap())
        }
    var configClientIds by rememberInMemory("${SHEET_STATE}config-client-ids", savedConfigClientIds)
    val savedConfigAnonymous =
        rememberSaveable(saver = jsonStateSaver(SetSerializer(String.serializer()))) {
            mutableStateOf(emptySet())
        }
    var configAnonymous by rememberInMemory("${SHEET_STATE}config-anonymous", savedConfigAnonymous)
    var appliedConfig by rememberSaveable { mutableStateOf<String?>(null) }
    // Bumped whenever a pasted server's probe starts: the 8 s window counts from the latest.
    var configWindow by remember { mutableIntStateOf(0) }
    // The last answer about private access of each pasted server, kept while it is probed again.
    var configNetworkProbes by remember { mutableStateOf(emptyMap<String, ProbeMcpOutput>()) }
    val configProbeSlots = remember { Semaphore(4) }
    var unavailableConfigProbes by remember { mutableStateOf(emptySet<String>()) }
    var generation by remember { mutableIntStateOf(0) }
    // The latest probe of each pasted server: only it may set the server's detection.
    val probeSequences = remember { mutableMapOf<String, Int>() }
    val scope = rememberCoroutineScope()

    var progress by rememberInMemory("${SHEET_STATE}progress") { "" }
    var completion by rememberInMemory<McpAddCompletion?>("${SHEET_STATE}completion") { null }
    val recoveringCreation by rememberSaveable { mutableStateOf(createCheck.value) }
    val reopenedCreations = rememberSaveable { pendingCreates.value.keys.toList() }
    val recoverable =
        pendingCreates.value.values.filter {
            it.rejected || it.input.creationId in reopenedCreations
        }
    var needsListCheck by rememberSaveable { mutableStateOf(recoveringCreation) }
    var confirmAfterCheck by rememberSaveable {
        mutableStateOf(recoveringCreation && pendingCreates.value.isEmpty())
    }
    var checkingList by remember { mutableStateOf(false) }

    suspend fun checkMcpList() {
        if (!vm.isCurrentMcpTarget(sheetTarget)) return
        checkingList = true
        try {
            vm.refreshMcps()
            if (vm.isCurrentMcpTarget(sheetTarget)) needsListCheck = false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            vm.report(e)
        } finally {
            checkingList = false
        }
    }

    LaunchedEffect(Unit) {
        if (needsListCheck) checkMcpList()
    }

    LaunchedEffect(completion) {
        val completed = completion ?: return@LaunchedEffect
        completion = null
        when (completed) {
            McpAddCompletion.Close -> close()
            is McpAddCompletion.Open -> opened(completed.route)
        }
    }

    fun sameEndpoint(server: McpDraft, item: Mcp) =
        if (server.transport == "http") item.transport == "http" && item.url == server.url
        else item.transport == "stdio" && item.command == server.command && item.args == server.args

    fun existing(server: McpDraft): Mcp? = currentConnections.find { sameEndpoint(server, it) }

    fun hasUnconfirmedAlias(server: McpDraft): Boolean {
        val ownId = submission.creationIds[server.creationKey()]
        val endpoint = server.endpointKey()
        return submission.unconfirmedCreations.any { (id, pendingEndpoint) ->
            id != ownId && pendingEndpoint == endpoint
        }
    }

    fun alreadyAdded(server: McpDraft): Boolean {
        val key = server.creationKey()
        if (key in submission.acknowledgedStanzas) return true
        val creationId = submission.creationIds[key]
        if (creationId != null && creationId in submission.sentCreationIds) return false

        val acknowledged = submission.acknowledgedStanzas.values
        if (
            currentConnections.any { item ->
                sameEndpoint(server, item) && acknowledged.none { it.id == item.id }
            }
        )
            return true
        return key !in submission.plannedStanzas &&
            acknowledged.any { it.endpoint == server.endpointKey() }
    }

    fun canImport(server: McpDraft) =
        !alreadyAdded(server) && !hasUnconfirmedAlias(server) && !server.unsupported()

    fun creationId(server: McpDraft): String {
        val key = server.creationKey()
        return submission.creationIds[key]
            ?: java.util.UUID.randomUUID().toString().also {
                submission = submission.copy(creationIds = submission.creationIds + (key to it))
            }
    }

    fun resetSignIn() {
        auth = "none"
        authChosen = false
        token = ""
        clientId = ""
        clientSecret = ""
        clientSecretWasEntered = false
        scopes = ""
        oauthDetails = false
    }

    LaunchedEffect(parsed is McpPaste.Empty) {
        if (parsed !is McpPaste.Empty) return@LaunchedEffect
        name = ""
        nameEdited = false
        env = env.filter { !it.pasted }
    }

    val invalidPaste = parsed is McpPaste.Invalid
    LaunchedEffect(single, invalidPaste) {
        val server = single
        val key = server?.creationKey()
        val previous = previousSingleKey
        if (previous != null && previous != key) {
            val id = submission.creationIds[previous]
            if (id != null && id in submission.sentCreationIds)
                submission =
                    submission.copy(interruptedSingles = submission.interruptedSingles + previous)
        }
        previousSingleKey = key
        if (server == null) {
            resetSignIn()
            if (!invalidPaste) previousCommand = null
            appliedSingle = null
            privateUrlHash = ""
            lastNetworkProbe = null
            return@LaunchedEffect
        }
        val raw = wireJson.encodeToString(McpDraft.serializer(), server)
        // A process-local key also protects low-entropy credentials from guessing.
        val signature = pasteIdentity(raw, confidentialPaste)
        if (appliedSingle == signature) {
            // Same paste after rotation or process death: keep saved choices and in-memory edits,
            // only repopulating command variables if process death cleared memory.
            if (server.transport == "stdio" && !envInitialized) {
                if (env.isEmpty()) env = mergeCommandVariables(emptyList(), server.env)
                previousCommand = server
                envInitialized = true
            }
            return@LaunchedEffect
        }
        // Typed credentials belong to the exact URL, even when it is replaced in one paste.
        resetSignIn()
        appliedSingle = signature
        if (!nameEdited) name = limitMcpName(server.name)
        if (server.transport == "stdio") {
            // Keep typed replacements for the same program and keep hand-added rows.
            val lastValid = previousCommand
            val sameProgram =
                lastValid != null && commandProgram(lastValid) == commandProgram(server)
            val previous =
                if (sameProgram) {
                    lastValid.env.filter { row ->
                        lastValid.environmentPlaceholders[row.key] ==
                            server.environmentPlaceholders[row.key]
                    }
                } else emptyList()
            val merged = mergeCommandVariables(env, server.env, previous)
            // A later paste can restore a removed lookup row and change which program will run.
            env =
                if (
                    sameProgram && commandLookupEnvironment(env) != commandLookupEnvironment(merged)
                )
                    resetPastedEnvironment(merged, server.env)
                else merged
            previousCommand = server
            envInitialized = true
        } else {
            previousCommand = null
        }
        if (!allowPrivate) privateUrlHash = ""
        lastNetworkProbe = null
    }

    // Restarting cancels the pending probe: a URL edited or replaced by other text is not probed.
    LaunchedEffect(probed, allowPrivate, singleProbeGeneration) {
        probe = null
        probing = probed != null
        slowProbe = false
        if (probed == null) return@LaunchedEffect
        val slow = launch {
            delay(SLOW_PROBE_MS)
            slowProbe = true
        }
        try {
            delay(450)
            if (vm.isCurrentMcpTarget(sheetTarget)) {
                val result =
                    sheetTarget.probeMcp(
                        ProbeMcpInput(url = probed, allowPrivateNetwork = allowPrivate)
                    )
                // An uncertain create must be retried with the fields already submitted.
                val id = single?.creationKey()?.let(submission.creationIds::get)
                if (
                    vm.isCurrentMcpTarget(sheetTarget) &&
                        (id == null || id !in submission.unconfirmedCreations)
                ) {
                    probe = result
                    lastNetworkProbe = result
                    if (!authChosen) result.detectedAuth()?.let { auth = it }
                    if (result.name.isNotBlank() && !nameEdited) name = limitMcpName(result.name)
                }
            }
        } catch (e: Exception) {
            // Detection is a convenience: the person can still choose and save.
            if (e is CancellationException) throw e
        }
        slow.cancel()
        probing = false
        settled = probed to allowPrivate
    }

    /** Probes a pasted server, without private network access until the person grants it. */
    fun detectConfig(server: McpDraft, allowed: Boolean) {
        // Probes never send credentials: a server with a token is still checked for private
        // access. Already-added servers and servers Cairn cannot connect to are not probed.
        val key = server.creationKey()
        if (
            server.transport != "http" ||
                !canImport(server) ||
                key in submission.submittedConfigProbes
        )
            return
        val current = generation
        val sequence = (probeSequences[server.key] ?: 0) + 1
        probeSequences[server.key] = sequence
        fun latest() =
            current == generation &&
                probeSequences[server.key] == sequence &&
                key !in submission.submittedConfigProbes
        detected = detected + (server.key to null)
        unavailableConfigProbes = unavailableConfigProbes - server.key
        configWindow++
        scope.launch {
            // Leave API capacity available for saves and unrelated installation traffic.
            configProbeSlots.withPermit {
                if (!vm.isCurrentMcpTarget(sheetTarget) || !latest()) return@withPermit
                try {
                    val result =
                        sheetTarget.probeMcp(
                            ProbeMcpInput(url = server.url, allowPrivateNetwork = allowed)
                        )
                    if (vm.isCurrentMcpTarget(sheetTarget) && latest()) {
                        detected = detected + (server.key to result)
                        configNetworkProbes = configNetworkProbes + (server.key to result)
                    }
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (vm.isCurrentMcpTarget(sheetTarget) && latest()) {
                        detected = detected - server.key
                        unavailableConfigProbes = unavailableConfigProbes + server.key
                    }
                }
            }
        }
    }

    fun configProbeFor(server: McpDraft): ProbeMcpOutput? {
        val key = server.creationKey()
        return if (key in submission.submittedConfigProbes) submission.submittedConfigProbes[key]
        else detected[server.key]
    }

    fun configProbingFor(server: McpDraft) =
        server.creationKey() !in submission.submittedConfigProbes &&
            detected.containsKey(server.key) &&
            detected[server.key] == null

    fun configNetworkProbe(server: McpDraft): ProbeMcpOutput? =
        if (server.creationKey() in submission.submittedConfigProbes) configProbeFor(server)
        else configProbeFor(server) ?: configNetworkProbes[server.key]

    fun offersAnonymousImport(server: McpDraft): Boolean {
        val result = configNetworkProbe(server) ?: return false
        if (result.toolCount == null || server.token.isNotEmpty() || server.needsToken(result))
            return false

        val privateOAuth = result.privateNetwork && result.endpointPrivateNetwork == false
        return result.detectedAuth() == "oauth" ||
            privateOAuth ||
            result.registrationPrivateNetwork == true
    }

    fun usesAnonymousImport(server: McpDraft): Boolean =
        server.key in configAnonymous && offersAnonymousImport(server)

    fun needsPrivate(server: McpDraft): Boolean {
        val result = configNetworkProbe(server)
        val found = result?.detectedAuth()
        val mayUseOAuth =
            server.token.isEmpty() &&
                !server.tokenMissing &&
                found != "bearer" &&
                !usesAnonymousImport(server)
        return server.transport == "http" &&
            (looksPrivate(server.url) ||
                privateAllowed[server.key] == true ||
                // While a server is probed again, its last answer keeps the switch in place.
                result.needsPrivate(mayUseOAuth) ||
                (mayUseOAuth &&
                    result?.registrationPrivateNetwork == true &&
                    configClientIds[server.key].isNullOrBlank()))
    }

    fun requiresPrivateForImport(server: McpDraft): Boolean =
        needsPrivate(server) && privateAllowed[server.key] != true

    val configured = (parsed as? McpPaste.Config)?.drafts
    LaunchedEffect(configured, confidentialPaste) {
        val list = configured
        if (list == null) {
            generation++
            appliedConfig = null
            drafts = emptyList()
            detected = emptyMap()
            configNetworkProbes = emptyMap()
            unavailableConfigProbes = emptySet()
            chosen = emptySet()
            privateAllowed = emptyMap()
            configNames = emptyMap()
            configTokenKeys = emptySet()
            configClientIds = emptyMap()
            configAnonymous = emptySet()
            return@LaunchedEffect
        }
        generation++
        detected = emptyMap()
        configNetworkProbes = emptyMap()
        unavailableConfigProbes = emptySet()
        val signature =
            pasteIdentity(
                wireJson.encodeToString(ListSerializer(McpDraft.serializer()), list),
                confidentialPaste,
            )
        if (appliedConfig == signature) {
            // After process death, restore each row's choices and require typed tokens again.
            if (drafts.map { it.key } != list.map { it.key })
                drafts = list.map {
                    it.copy(
                        name = configNames[it.key] ?: it.name,
                        tokenMissing = it.tokenMissing || it.key in configTokenKeys,
                    )
                }
        } else {
            appliedConfig = signature
            drafts = list
            configNames = emptyMap()
            configTokenKeys = emptySet()
            configClientIds = emptyMap()
            configAnonymous = emptySet()
            chosen = list.filter(::canImport).map { it.key }.toSet()
            privateAllowed = emptyMap()
        }
        list.forEach { detectConfig(it, allowed = privateAllowed[it.key] == true) }
    }

    // Pending probes stop blocking 8 s after the latest one started; a late answer still updates
    // its row.
    LaunchedEffect(configWindow) {
        slowConfig = false
        if (configWindow == 0) return@LaunchedEffect
        delay(SLOW_PROBE_MS)
        slowConfig = true
    }

    val host =
        single
            ?.url
            ?.toHttpUrlOrNull()
            ?.let { url ->
                if (url.port == okhttp3.HttpUrl.defaultPort(url.scheme)) url.host
                else "${url.host}:${url.port}"
            }
            .orEmpty()
    val mayUseOAuth = !authChosen || auth == "oauth"
    val privateRegistration =
        auth == "oauth" &&
            clientId.isBlank() &&
            (probe ?: lastNetworkProbe)?.registrationPrivateNetwork == true
    val privateAddress =
        single?.transport == "http" &&
            (looksPrivate(single.url) ||
                allowPrivate ||
                privateRegistration ||
                (probe ?: lastNetworkProbe).needsPrivate(mayUseOAuth))
    val selected = drafts.filter { it.key in chosen && canImport(it) }
    fun pending(server: McpDraft) =
        submission.creationIds[server.creationKey()]?.let(pendingCreates.value::get)
    val pendingSingle = single?.let(::pending)

    val testsCommands = single?.transport == "stdio" || selected.any { it.transport == "stdio" }
    val duplicateSingle = hasDuplicateEnvironment(env)
    val requiredVariables = single?.environmentPlaceholders?.keys.orEmpty()
    val enteredVariables = env.filter { it.value.isNotEmpty() }.map { it.key.trim() }.toSet()
    val missingSingle =
        requiredVariables.count { it !in enteredVariables } +
            env.count {
                val key = it.key.trim()
                key.isNotEmpty() && it.missing && it.value.isEmpty() && key !in requiredVariables
            }
    val missingConfig = selected.sumOf { it.missing(configProbeFor(it)) }
    // The detected sign-in decides what is saved for each server: wait for it.
    val probingConfig = selected.any(::configProbingFor)
    val privateConfig = selected.count(::requiresPrivateForImport)
    val missingClientSecret = auth == "oauth" && clientSecretWasEntered && clientSecret.isEmpty()

    fun editCommandEnvironment(index: Int, replacement: McpVariable?, initial: Boolean = false) {
        val previous = env.getOrNull(index) ?: return
        val rows =
            env.toMutableList().apply {
                if (replacement == null) removeAt(index) else set(index, replacement)
            }
        val changed =
            replacement == null ||
                replacement.key.trim() != previous.key.trim() ||
                replacement.value != previous.value
        val lookup =
            commandLookupVariable(previous.key) || commandLookupVariable(replacement?.key.orEmpty())
        if (!changed || !lookup || initial) {
            env = rows
            return
        }
        env = resetPastedEnvironment(rows, single?.env.orEmpty(), replacement)
    }
    val lostCreationPayload =
        submission.inspectAfterRestore ||
            submission.unconfirmedCreations.keys.any { it !in pendingCreates.value }
    SideEffect {
        if (lostCreationPayload) createCheck.value = true
    }
    val checkPreviousCreation =
        needsListCheck ||
            confirmAfterCheck ||
            lostCreationPayload ||
            single?.let {
                it.creationKey() in submission.interruptedSingles || hasUnconfirmedAlias(it)
            } == true
    val blocked =
        checkPreviousCreation ||
            unresolvedSingle ||
            (pendingSingle == null &&
                when (parsed) {
                    is McpPaste.Config ->
                        selected.isEmpty() ||
                            missingConfig > 0 ||
                            privateConfig > 0 ||
                            (probingConfig && !slowConfig) ||
                            selected.any { it.name.isBlank() }
                    is McpPaste.Url ->
                        name.isBlank() ||
                            (auth == "bearer" && token.isEmpty()) ||
                            missingClientSecret ||
                            (privateAddress && !allowPrivate) ||
                            // The detected sign-in decides what is saved: wait for it, but not
                            // forever.
                            ((probing || settled != (parsed.draft.url to allowPrivate)) &&
                                !slowProbe)
                    is McpPaste.Command -> name.isBlank() || missingSingle > 0 || duplicateSingle
                    else -> true
                })
    val signsIn = parsed is McpPaste.Url && (pendingSingle?.input?.auth ?: auth) == "oauth"
    val otherSignInPending = rememberMcpSignIn(vm)?.id != null
    val submitLabel =
        when {
            parsed is McpPaste.Config ->
                if (selected.size > 1) "Ajouter ${selected.size} MCP" else "Ajouter le MCP"
            signsIn -> "Ajouter et se connecter"
            else -> "Ajouter et tester"
        }
    val hint =
        when {
            needsListCheck ->
                "Vérifiez la liste des MCP avant un nouvel ajout. La demande précédente a peut-être déjà été enregistrée."
            confirmAfterCheck ->
                "La demande précédente est peut-être toujours en cours. Consultez la liste des MCP avant de réessayer."
            checkPreviousCreation ->
                "Une demande précédente a peut-être déjà enregistré ce MCP. Fermez ce formulaire et vérifiez la liste."
            pendingSingle != null || selected.any { pending(it) != null } ->
                "La reprise utilise les réglages de la première demande. Modifiez la connexion après l’enregistrement."
            parsed is McpPaste.Config ->
                when {
                    selected.isEmpty() -> "Sélectionnez un serveur prêt à être importé."
                    missingConfig > 0 ->
                        "Renseignez ${plural(missingConfig, "valeur")} pour continuer."
                    privateConfig > 0 ->
                        "Autorisez le réseau privé pour les serveurs qui en ont besoin, ou retirez-les."
                    probingConfig && slowConfig ->
                        "Certains serveurs répondent lentement : ils sont ajoutés sans connexion détectée."
                    probingConfig -> "Vérification de la connexion de chaque serveur…"
                    else -> "Chaque serveur est testé juste après son ajout."
                }
            unresolvedSingle -> "Remplacez les paramètres d’exemple de l’adresse ou de la commande."
            signsIn && otherSignInPending -> "Terminez la connexion OAuth en cours."
            signsIn ->
                "${name.ifBlank { "Le fournisseur" }} s’ouvre pour approuver l’accès, puis vous revenez ici."
            parsed is McpPaste.Command && duplicateSingle ->
                "Utilisez un nom différent pour chaque variable d’environnement."
            parsed is McpPaste.Command -> ""
            single != null -> "Cairn teste la connexion juste après l’ajout."
            else ->
                "Les agents qui ont accès à tous les MCP peuvent utiliser les nouvelles connexions."
        }
    val callbackUrl =
        connections.firstNotNullOfOrNull { it.callbackUrl.ifBlank { null } } ?: mcpCallbackUrl(vm)

    fun clearUnconfirmed(id: String) {
        submission = submission.copy(unconfirmedCreations = submission.unconfirmedCreations - id)
        pendingCreates.value = pendingCreates.value - id
        if (pendingCreates.value.isEmpty()) createCheck.value = false
    }

    fun retireCreation(id: String) {
        clearUnconfirmed(id)
        val keys = submission.creationIds.filterValues { it == id }.keys
        submission =
            submission.copy(
                creationIds = submission.creationIds - keys,
                sentCreationIds = submission.sentCreationIds - id,
                legacyCreations = submission.legacyCreations - id,
                submittedConfigProbes = submission.submittedConfigProbes - keys,
                interruptedSingles = submission.interruptedSingles - keys,
            )
    }

    fun requireCreated(id: String, requestId: String, wasRemoved: (String) -> Boolean) {
        if (wasRemoved(id)) {
            retireCreation(requestId)
            error("Ce MCP a été supprimé après son ajout.")
        }
    }

    suspend fun CairnViewModel.createConnection(
        target: CairnApi,
        endpoint: String,
        input: McpInput,
        retryLegacy: Boolean = false,
    ): CreatedMcp {
        if (!isCurrentMcpTarget(target)) throw CancellationException("L’installation a changé.")
        val id = requireNotNull(input.creationId)
        val wasRemoved = captureMcpRemovals(target)
        val original = pendingCreates.value[id]?.input ?: input
        val uncertain =
            "La demande précédente a peut-être enregistré ce MCP. Vérifiez la liste avant de l’ajouter à nouveau."
        check(id !in submission.legacyCreations || retryLegacy) { uncertain }
        val first = retryLegacy || id !in submission.sentCreationIds
        submission =
            submission.copy(
                sentCreationIds = submission.sentCreationIds + id,
                unconfirmedCreations = submission.unconfirmedCreations + (id to endpoint),
            )
        createCheck.value = true
        if (id !in pendingCreates.value)
            pendingCreates.value =
                pendingCreates.value + (id to PendingMcpCreate(endpoint, input, legacy = false))
        fun resumeDetection() {
            if (!isCurrentMcpTarget(target)) return
            val key = submission.creationIds.entries.firstOrNull { it.value == id }?.key ?: return
            submission =
                submission.copy(submittedConfigProbes = submission.submittedConfigProbes - key)
            if (single?.creationKey() == key) singleProbeGeneration++
            drafts
                .find { it.transport == "http" && it.creationKey() == key }
                ?.let {
                    detectConfig(it, privateAllowed[it.key] == true)
                }
        }

        val result =
            try {
                target.createMcp(original) to true
            } catch (e: ApiException) {
                if (
                    e.status == 409 &&
                        e.message?.startsWith("This connection was already created and ") == true
                ) {
                    retireCreation(id)
                    if (isCurrentMcpTarget(target)) runCatching { refreshMcps() }
                    throw e
                }
                if (e.status != 400 || !e.explained) throw e
                if (e.message?.startsWith("unknown field `creationId`") != true) {
                    if (first) {
                        submission =
                            submission.copy(sentCreationIds = submission.sentCreationIds - id)
                        clearUnconfirmed(id)
                        resumeDetection()
                    } else {
                        pendingCreates.value =
                            pendingCreates.value +
                                (id to pendingCreates.value.getValue(id).copy(rejected = true))
                    }
                    throw e
                }
                submission = submission.copy(legacyCreations = submission.legacyCreations + id)
                pendingCreates.value =
                    pendingCreates.value +
                        (id to pendingCreates.value.getValue(id).copy(legacy = true))
                check(first) { uncertain }
                if (!isCurrentMcpTarget(target))
                    throw CancellationException("L’installation a changé.")
                try {
                    target.createMcp(original.copy(creationId = null)) to false
                } catch (legacyError: ApiException) {
                    // Decode and settings validation reject before writing the connection.
                    if (legacyError.status == 400 && legacyError.explained) {
                        submission =
                            submission.copy(
                                legacyCreations = submission.legacyCreations - id,
                                sentCreationIds = submission.sentCreationIds - id,
                            )
                        clearUnconfirmed(id)
                        resumeDetection()
                    }
                    throw legacyError
                }
            }
        val (created, guardsRevision) = result
        clearUnconfirmed(id)
        if (isCurrentMcpTarget(target)) {
            requireCreated(created.id, id, wasRemoved)
            rememberMcpView(target, created, allowInsert = true)
        }
        return CreatedMcp(created, guardsRevision, wasRemoved)
    }

    fun legacyEndpointListed(entry: PendingMcpCreate): Boolean = currentConnections.any { item ->
        val input = entry.input
        item.transport == input.transport &&
            if (item.transport == "http") item.url == input.url
            else item.command == input.command && item.args == input.args
    }

    fun retryPending(entry: PendingMcpCreate) {
        if (state.busy || needsListCheck || (entry.legacy && legacyEndpointListed(entry))) return
        val target = sheetTarget
        vm.clearMessage()
        vm.perform {
            if (!isCurrentMcpTarget(target)) return@perform
            progress = "Reprise de la demande…"
            try {
                if (entry.legacy) {
                    refreshMcps()
                    currentConnections = this.state.value.mcps
                    if (!isCurrentMcpTarget(target) || legacyEndpointListed(entry)) return@perform
                }
                val (created, _, wasRemoved) =
                    createConnection(target, entry.endpoint, entry.input, entry.legacy)
                if (!isCurrentMcpTarget(target)) return@perform
                try {
                    refreshMcps()
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                }
                if (!isCurrentMcpTarget(target)) return@perform
                requireCreated(created.id, requireNotNull(entry.input.creationId), wasRemoved)
                notify("Connexion enregistrée.")
                completion = McpAddCompletion.Open(mcpRoute(created.id))
            } finally {
                progress = ""
            }
        }
    }

    fun discardRejected(entry: PendingMcpCreate) {
        if (state.busy || !entry.rejected || !vm.isCurrentMcpTarget(sheetTarget)) return
        vm.clearMessage()
        vm.perform {
            if (!isCurrentMcpTarget(sheetTarget)) return@perform
            refreshMcps()
            if (isCurrentMcpTarget(sheetTarget)) {
                retireCreation(requireNotNull(entry.input.creationId))
            }
        }
    }

    suspend fun CairnViewModel.addSingle(target: CairnApi, browser: McpBrowserTarget) {
        // Only a command takes environment variables: a URL pasted after one never carries them.
        val server =
            single!!.copy(name = name, env = if (single.transport == "stdio") env else emptyList())
        val http = server.transport == "http"
        val id = creationId(server)
        progress = "Ajout…"
        val (created, guardsRevision, wasRemoved) =
            createConnection(
                target,
                server.endpointKey(),
                if (!http) server.input(id)
                else
                    server.input(
                        id,
                        auth = auth,
                        allowPrivateNetwork = allowPrivate,
                        token = token.takeIf { auth == "bearer" },
                        clientId = if (auth == "oauth") clientId.trim() else "",
                        scopes = if (auth == "oauth") scopeWords(scopes) else "",
                        clientSecret = clientSecret.takeIf { auth == "oauth" && it.isNotEmpty() },
                    ),
            )
        // The connection exists from here: never offer to create it again, even if refreshing
        // the list fails.
        if (!isCurrentMcpTarget(target)) return
        try {
            refresh()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
        }
        if (!isCurrentMcpTarget(target) || !browser.isCurrent()) return
        requireCreated(created.id, id, wasRemoved)
        if (created.replayedCreation == true) {
            notify("Connexion déjà enregistrée.")
            completion = McpAddCompletion.Open(mcpRoute(created.id))
            return
        }
        if (!guardsRevision) {
            notify(
                if (created.auth == "oauth")
                    "MCP enregistré. Connectez-vous depuis la page du serveur."
                else "MCP enregistré. Utilisez Tester pour vérifier sa connexion."
            )
            completion = McpAddCompletion.Open(mcpRoute(created.id))
            return
        }
        if (created.auth == "oauth") {
            progress = "Ouverture de la connexion…"
            val opened =
                try {
                    beginSignIn(browser, created.id, created.revision)
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (!isCurrentMcpTarget(target) || !browser.isCurrent()) return
                    requireCreated(created.id, id, wasRemoved)
                    // The connection exists: continue on its page rather than offering to create it
                    // again.
                    report(e)
                    completion = McpAddCompletion.Open(mcpRoute(created.id))
                    return
                }
            if (isCurrentMcpTarget(target) && browser.isCurrent()) {
                requireCreated(created.id, id, wasRemoved)
                completion = McpAddCompletion.Open(mcpRoute(created.id, signingIn = opened))
            }
            return
        }

        progress = "Test…"
        try {
            testConnection(created.id, created.revision)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (isCurrentMcpTarget(target)) report(e)
        }
        if (isCurrentMcpTarget(target) && browser.isCurrent()) {
            requireCreated(created.id, id, wasRemoved)
            completion = McpAddCompletion.Open(mcpRoute(created.id))
        }
    }

    suspend fun CairnViewModel.addConfig(target: CairnApi) {
        // Keep the selected rows, and snapshot each request only when it is sent.
        val requests = selected
        submission =
            submission.copy(
                plannedStanzas = submission.plannedStanzas + requests.map { it.creationKey() }
            )

        val added = mutableListOf<String>()
        var manualTest = false
        try {
            for (server in requests) {
                if (!isCurrentMcpTarget(target)) return
                if (!canImport(server)) continue
                val detection = configProbeFor(server)
                if (pending(server) == null) {
                    check(!requiresPrivateForImport(server)) {
                        "Autorisez le réseau privé pour ${server.name} avant son ajout."
                    }
                    check(server.missing(detection) == 0) {
                        "Renseignez les valeurs manquantes pour ${server.name} avant son ajout."
                    }
                }
                val kind =
                    when {
                        server.token.isNotEmpty() -> "bearer"
                        usesAnonymousImport(server) -> "none"
                        else -> detection?.detectedAuth() ?: "none"
                    }
                val payload =
                    server.input(
                        creationId(server),
                        auth = kind,
                        allowPrivateNetwork =
                            server.transport == "http" && privateAllowed[server.key] == true,
                        token = server.token.takeIf { kind == "bearer" },
                        clientId =
                            if (kind == "oauth") configClientIds[server.key].orEmpty().trim()
                            else "",
                    )
                if (server.transport == "http") {
                    // Saved state only keeps the decisions used by the submitted form.
                    val submitted =
                        detection?.copy(
                            name = "",
                            error =
                                if (detection.error.isBlank()) "" else "Vérification indisponible.",
                        )
                    submission =
                        submission.copy(
                            submittedConfigProbes =
                                submission.submittedConfigProbes +
                                    (server.creationKey() to submitted)
                        )
                }
                progress = "Ajout de ${payload.name}…"
                val (created, guardsRevision) =
                    createConnection(target, server.endpointKey(), payload)
                if (!isCurrentMcpTarget(target)) return
                if (created.replayedCreation != true) added += created.id
                submission =
                    submission.copy(
                        acknowledgedStanzas =
                            submission.acknowledgedStanzas +
                                (server.creationKey() to
                                    ImportAcknowledgment(created.id, server.endpointKey()))
                    )
                // A retry after a failure must not create this server again.
                chosen = chosen - server.key
                if (!guardsRevision && created.auth != "oauth") {
                    manualTest = true
                } else if (created.replayedCreation != true && created.auth != "oauth") {
                    progress = "Test de ${payload.name}…"
                    try {
                        val tested =
                            target.testMcpAtRevision(
                                TestMcpAtRevisionInput(created.id, created.revision)
                            )
                        if (isCurrentMcpTarget(target) && tested.id == created.id)
                            rememberMcpView(target, tested)
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        if (e.isMissingMcpRevisionTest()) manualTest = true
                    }
                }
            }
        } finally {
            if (isCurrentMcpTarget(target))
                withContext(NonCancellable) {
                    if (isCurrentMcpTarget(target)) runCatching { refresh() }
                }
        }

        if (!isCurrentMcpTarget(target)) return
        val summary =
            if (added.isEmpty()) "Les connexions sélectionnées étaient déjà enregistrées."
            else plural(added.size, "MCP ajouté", "MCP ajoutés")
        notify(
            if (manualTest) "$summary. Utilisez Tester pour vérifier leur connexion." else summary
        )
        completion = McpAddCompletion.Close
    }

    fun submit() {
        if (blocked || state.busy || (signsIn && otherSignInPending)) return
        val target = sheetTarget
        val browser = captureBrowser()
        vm.clearMessage()
        vm.perform {
            if (!isCurrentMcpTarget(target)) return@perform
            try {
                if (parsed is McpPaste.Config) addConfig(target) else addSingle(target, browser)
            } finally {
                progress = ""
            }
        }
    }

    ModalBottomSheet(
        onDismissRequest = { if (!state.busy) close() },
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.background,
    ) {
        Column(Modifier.fillMaxWidth().testTag("mcp-add-sheet")) {
            Column(
                Modifier.weight(1f, fill = false)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp)
                    .padding(bottom = 12.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Text("Ajouter un MCP", style = MaterialTheme.typography.titleLarge)
                state.error?.let { InlineError(it) }
                for (entry in recoverable) {
                    SignalCard(Modifier.fillMaxWidth()) {
                        Text("${entry.input.name} · Réponse de création perdue")
                        if (entry.rejected) {
                            Note(
                                "Le gestionnaire a refusé les réglages précédents. Vérifiez la liste des MCP avant de les corriger."
                            )
                            Button(onClick = { discardRejected(entry) }, enabled = editable) {
                                Text("Vérifier la liste et abandonner la demande")
                            }
                        } else if (entry.legacy && !needsListCheck && legacyEndpointListed(entry)) {
                            Note("La liste des MCP contient déjà une connexion à cette adresse.")
                            Button(
                                onClick = {
                                    retireCreation(requireNotNull(entry.input.creationId))
                                },
                                enabled = editable,
                            ) {
                                Text("Ignorer cette reprise")
                            }
                        } else {
                            Note(
                                if (entry.legacy)
                                    "Consultez la liste des MCP avant de réessayer. La première demande peut encore aboutir et un nouvel essai peut créer une deuxième connexion."
                                else
                                    "Reprenez la demande avec les réglages d’origine pour retrouver la connexion sans créer de doublon."
                            )
                            Button(
                                onClick = { retryPending(entry) },
                                enabled = editable && !needsListCheck,
                            ) {
                                Text(
                                    if (entry.legacy) "Réessayer après vérification de la liste"
                                    else "Réessayer la demande"
                                )
                            }
                        }
                    }
                }
                OutlinedTextField(
                    text,
                    { text = it },
                    Modifier.fillMaxWidth().testTag("mcp-paste"),
                    enabled = editable,
                    label = { Text("URL, commande ou configuration JSON") },
                    placeholder = { Text("https://mcp.example.com/mcp") },
                    textStyle = TextStyle(fontFamily = FontFamily.Monospace),
                    keyboardOptions = InputKeyboards.Literal,
                    minLines = 1,
                    maxLines = 10,
                )
                when (parsed) {
                    McpPaste.Empty -> PasteHints { text = it }
                    is McpPaste.Invalid ->
                        Text(
                            parsed.message,
                            style = MaterialTheme.typography.bodySmall,
                            color = signal.warning,
                        )
                    is McpPaste.Config ->
                        Detection(
                            "Configuration client",
                            buildString {
                                append(
                                    plural(parsed.drafts.size, "serveur trouvé", "serveurs trouvés")
                                )
                                if (parsed.skipped.isNotEmpty())
                                    append(", ${parsed.skipped.size} sans URL ni commande")
                            },
                            MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    else -> {
                        val result = probe
                        when {
                            single?.transport == "stdio" ->
                                Detection(
                                    "Commande",
                                    "s’exécute dans la VM de l’agent",
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            probing ->
                                Detection(
                                    "Serveur distant",
                                    if (slowProbe)
                                        "$host répond lentement · vous pouvez l’ajouter avec la connexion choisie"
                                    else "vérification de $host…",
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                    checking = true,
                                )
                            result == null ->
                                Detection(
                                    "Serveur distant",
                                    host,
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            result.skipped ->
                                Detection(
                                    "Serveur distant",
                                    "Test après l’ajout",
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            !mayUseOAuth && result.privateOAuthOnly() ->
                                Detection(
                                    "Serveur distant",
                                    "La connexion OAuth nécessite l’accès au réseau privé",
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            // An error is said even when the server answered.
                            !result.reachable || result.error.isNotBlank() ->
                                Detection(
                                    "Serveur distant",
                                    result.error.ifBlank { "$host n’a pas répondu" },
                                    signal.warning,
                                )
                            else -> {
                                val asks =
                                    when (result.auth) {
                                        "oauth" -> "demande une connexion OAuth"
                                        "bearer" -> "demande un jeton"
                                        else -> "sans connexion"
                                    }
                                val tools =
                                    result.toolCount?.let { " · ${plural(it, "outil")}" }.orEmpty()
                                Detection(
                                    "Serveur distant",
                                    "$host a répondu · $asks$tools",
                                    signal.success,
                                )
                            }
                        }
                    }
                }

                if (single != null) {
                    existing(single)
                        ?.takeUnless {
                            !recoveringCreation && single.creationKey() in submission.creationIds
                        }
                        ?.let { same ->
                            val detail =
                                if (recoveringCreation)
                                    "Vérifiez cette entrée avant un nouvel ajout."
                                else "L’ajouter crée une deuxième connexion."
                            Text(
                                "${same.name} utilise déjà cette ${if (single.transport == "http") "URL" else "commande"}. $detail",
                                Modifier.fillMaxWidth()
                                    .clip(RoundedCornerShape(14.dp))
                                    .background(signal.warningSoft)
                                    .padding(horizontal = 14.dp, vertical = 10.dp),
                                style = MaterialTheme.typography.bodySmall,
                                color = signal.warning,
                            )
                        }
                    if (privateAddress)
                        Column(
                            Modifier.fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .background(signal.warningSoft)
                                .padding(horizontal = 14.dp, vertical = 10.dp)
                        ) {
                            Text(
                                if (privateRegistration)
                                    "L’enregistrement automatique OAuth nécessite l’accès au réseau privé. Autorisez l’accès si vous faites confiance au fournisseur, ou saisissez un identifiant client déjà enregistré dans les réglages OAuth."
                                else
                                    "Le serveur ou son fournisseur OAuth utilise une adresse privée ou HTTP. Autorisez l’accès si vous faites confiance à ce serveur.",
                                style = MaterialTheme.typography.bodySmall,
                                color = signal.warning,
                            )
                            SwitchRow(
                                "Autoriser le réseau privé",
                                "",
                                allowPrivate,
                                enabled = editable,
                            ) { allowed ->
                                privateUrlHash = if (allowed) urlHash else ""
                            }
                        }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        McpMark(name.ifBlank { "?" }, name, 28.dp)
                        Spacer(Modifier.width(10.dp))
                        OutlinedTextField(
                            name,
                            {
                                name = limitMcpName(it)
                                nameEdited = true
                            },
                            Modifier.weight(1f),
                            enabled = editable,
                            label = { Text("Nom") },
                            supportingText =
                                if (probe?.name?.isNotBlank() == true && !nameEdited) {
                                    { Text("Fourni par le serveur · vous pouvez le renommer") }
                                } else null,
                            singleLine = true,
                            keyboardOptions = InputKeyboards.Sentences,
                        )
                    }
                    if (single.transport == "http") {
                        Text(
                            "Comment Cairn se connecte",
                            style = MaterialTheme.typography.labelLarge,
                        )
                        Column(
                            Modifier.semantics { contentDescription = "Comment Cairn se connecte" }
                        ) {
                            listOf(
                                    Triple(
                                        "oauth",
                                        "OAuth",
                                        "Approuvez l’accès sur ${name.ifBlank { "le fournisseur" }}. Les jetons se renouvellent seuls.",
                                    ),
                                    Triple(
                                        "bearer",
                                        "Jeton d’API",
                                        "Collez un jeton fourni par le serveur.",
                                    ),
                                    Triple(
                                        "none",
                                        "Aucune",
                                        "Serveurs publics ou du réseau privé.",
                                    ),
                                )
                                .forEach { (value, title, detail) ->
                                    AuthChoice(
                                        title,
                                        detail,
                                        auth == value,
                                        detected = probe?.detectedAuth() == value,
                                        enabled = editable,
                                    ) {
                                        auth = value
                                        authChosen = true
                                    }
                                }
                        }
                        if (auth == "bearer")
                            SecretField("Jeton d’API", token, enabled = editable) { token = it }
                        if (auth == "oauth") {
                            val slackEndpoint = isSlackMcpEndpoint(single.url)
                            val scopesHint =
                                if (slackEndpoint) "identifiant et scopes Slack requis"
                                else "automatiques si pris en charge"
                            TextButton(onClick = { oauthDetails = !oauthDetails }) {
                                Text(
                                    "Client OAuth et scopes · $scopesHint ${if (oauthDetails) "▴" else "▾"}"
                                )
                            }
                            if (oauthDetails) {
                                Field(
                                    if (slackEndpoint) "Identifiant du client Slack (requis)"
                                    else "Identifiant du client (facultatif)",
                                    clientId,
                                    { clientId = it },
                                    enabled = editable,
                                    keyboardOptions = InputKeyboards.Literal,
                                )
                                Text(
                                    if (slackEndpoint)
                                        "Utilisez une app Slack qui autorise le MCP et PKCE."
                                    else
                                        "Si le fournisseur refuse le client automatique, saisissez l’identifiant qu’il vous a fourni.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                SecretField(
                                    if (missingClientSecret) "Secret du client à ressaisir"
                                    else "Secret du client (facultatif)",
                                    clientSecret,
                                    enabled = editable,
                                ) {
                                    clientSecret = it
                                    clientSecretWasEntered = it.isNotEmpty()
                                }
                                if (missingClientSecret)
                                    TextButton(
                                        enabled = editable,
                                        onClick = { clientSecretWasEntered = false },
                                    ) {
                                        Text("Continuer sans secret")
                                    }
                                Field(
                                    "Scopes approuvés, séparés par des espaces",
                                    scopes,
                                    { scopes = it },
                                    enabled = editable,
                                    keyboardOptions = InputKeyboards.Literal,
                                )
                                callbackUrl?.let {
                                    Text(
                                        "Adresse de retour",
                                        style = MaterialTheme.typography.labelLarge,
                                    )
                                    Code(it)
                                    CopyButton("Copier l’adresse de retour", it)
                                }
                            }
                        }
                    } else {
                        Text(
                            "Variables d’environnement",
                            style = MaterialTheme.typography.labelLarge,
                        )
                        if (requiredVariables.isNotEmpty())
                            Note("Modifiez la commande collée pour retirer une variable requise.")
                        env.forEachIndexed { index, row ->
                            val key = row.key.trim()
                            val required =
                                key in requiredVariables &&
                                    env.indexOfFirst { it.key.trim() == key } == index
                            Field(
                                "Nom de la variable ${index + 1}",
                                row.key,
                                { value -> editCommandEnvironment(index, row.copy(key = value)) },
                                enabled = editable && !required,
                                keyboardOptions = InputKeyboards.Literal,
                            )
                            McpEnvironmentValueField(
                                if (row.missing || required)
                                    "Valeur de ${row.key.ifBlank { "la variable" }} · stockée chiffrée"
                                else "Valeur de ${row.key.ifBlank { "la variable" }}",
                                row,
                                required = row.missing || required,
                                enabled = editable,
                            ) { value, initial ->
                                editCommandEnvironment(index, row.copy(value = value), initial)
                            }
                            TextButton(
                                enabled = editable && !required,
                                onClick = { editCommandEnvironment(index, null) },
                            ) {
                                Text("Retirer ${row.key.ifBlank { "la variable ${index + 1}" }}")
                            }
                        }
                        OutlinedButton(
                            onClick = { env = env + McpVariable("", "", false) },
                            enabled = editable && env.size < 100,
                        ) {
                            Text("Ajouter une variable")
                        }
                    }
                } else if (parsed is McpPaste.Config) {
                    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp)) {
                        drafts.forEachIndexed { index, server ->
                            if (index > 0)
                                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                            ImportRow(
                                server,
                                enabled = editable,
                                unavailable =
                                    when {
                                        alreadyAdded(server) -> "Déjà ajouté"
                                        hasUnconfirmedAlias(server) -> "Vérifiez la liste des MCP"
                                        server.legacySse -> "SSE non pris en charge"
                                        server.hasEndpointPlaceholders() -> "Valeurs à remplacer"
                                        hasDuplicateEnvironment(server.env) -> "Variables en double"
                                        server.invalidArguments ->
                                            "Les arguments doivent être un tableau de chaînes"
                                        server.invalidUrl ->
                                            "Saisissez une URL HTTP(S) sans identifiants intégrés ni fragment"
                                        server.invalidEnvironment ->
                                            "L’environnement doit être un objet nom-valeur"
                                        server.invalidHeaders ->
                                            "Les en-têtes doivent être un objet nom-valeur"
                                        server.unsupportedHeaders.isNotEmpty() ->
                                            "En-têtes non pris en charge"
                                        else -> null
                                    },
                                needsPrivate = needsPrivate(server),
                                privateRequired = requiresPrivateForImport(server),
                                privateAllowed = privateAllowed[server.key] == true,
                                allowPrivate = { allowed ->
                                    privateAllowed = privateAllowed + (server.key to allowed)
                                    detectConfig(server, allowed)
                                },
                                checked = server.key in chosen && canImport(server),
                                detection = configProbeFor(server),
                                registrationClientId = configClientIds[server.key].orEmpty(),
                                setRegistrationClientId = { id ->
                                    configClientIds = configClientIds + (server.key to id)
                                },
                                anonymous =
                                    usesAnonymousImport(server).takeIf {
                                        offersAnonymousImport(server)
                                    },
                                setAnonymous = { use ->
                                    configAnonymous =
                                        if (use) configAnonymous + server.key
                                        else configAnonymous - server.key
                                },
                                checking = configProbingFor(server),
                                checkUnavailable = server.key in unavailableConfigProbes,
                                toggle = { on ->
                                    chosen = if (on) chosen + server.key else chosen - server.key
                                },
                            ) { change ->
                                val next = change(server)
                                val enteredToken =
                                    next.token != server.token && next.token.isNotEmpty()
                                if (enteredToken) configTokenKeys = configTokenKeys + server.key
                                drafts =
                                    drafts.toMutableList().also {
                                        it[index] =
                                            if (enteredToken) next.copy(tokenMissing = true)
                                            else next
                                    }
                                configNames = configNames + (server.key to next.name)
                            }
                        }
                    }
                    Text(
                        "Cairn chiffre les valeurs d’environnement et les jetons Bearer sur cette installation. Renseignez les valeurs d’exemple comme <YOUR_TOKEN> avant l’ajout.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Column(
                Modifier.fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(horizontal = 20.dp, vertical = 10.dp)
            ) {
                if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                Column(Modifier.padding(vertical = 6.dp)) {
                    val detail =
                        if (checkingList) "Vérification de la liste des MCP…"
                        else progress.ifBlank { hint }
                    if (detail.isNotEmpty()) Note(detail)
                    if (testsCommands)
                        Note(
                            "Les tests de commande s’exécutent dans le dossier personnel du gestionnaire d’installation."
                        )
                }
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TextButton(onClick = close, enabled = !state.busy) { Text("Annuler") }
                    if (needsListCheck && !checkingList)
                        Button(onClick = { scope.launch { checkMcpList() } }) {
                            Text("Vérifier la liste des MCP")
                        }
                    else if (confirmAfterCheck && !checkingList)
                        Button(
                            onClick = {
                                confirmAfterCheck = false
                                createCheck.value = false
                            }
                        ) {
                            Text("J’ai vérifié la liste des MCP")
                        }
                    else
                        Button(
                            onClick = ::submit,
                            enabled = !blocked && !state.busy && !(signsIn && otherSignInPending),
                        ) {
                            Text(submitLabel)
                        }
                }
            }
        }
    }
}

@Composable
private fun PasteHints(use: (String) -> Unit) {
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Text("Essayez", style = MaterialTheme.typography.bodySmall)
        listOf(EXAMPLE_URL, EXAMPLE_COMMAND).forEach { example ->
            SuggestionChip(
                onClick = { use(example) },
                label = {
                    Text(
                        example,
                        fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.labelSmall,
                    )
                },
            )
        }
        Text(
            "ou collez un bloc mcpServers de Claude, Cursor ou VS Code.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun Detection(
    title: String,
    detail: String,
    tone: androidx.compose.ui.graphics.Color,
    checking: Boolean = false,
) {
    Row(
        Modifier.fillMaxWidth().testTag("mcp-detection").semantics(mergeDescendants = true) {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(30.dp)
                .clip(RoundedCornerShape(8.dp))
                .background(MaterialTheme.colorScheme.secondaryContainer),
            contentAlignment = Alignment.Center,
        ) {
            if (checking) CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
            else
                Icon(
                    if (title == "Commande") CairnIcons.Terminal else CairnIcons.Plug,
                    null,
                    Modifier.size(15.dp),
                    tint = MaterialTheme.colorScheme.onSecondaryContainer,
                )
        }
        Spacer(Modifier.width(10.dp))
        Text(
            "$title · $detail",
            style = MaterialTheme.typography.bodySmall,
            color = tone,
        )
    }
}

@Composable
internal fun AuthChoice(
    title: String,
    detail: String,
    selected: Boolean,
    detected: Boolean = false,
    enabled: Boolean = true,
    select: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 56.dp)
            .selectable(selected, enabled = enabled, role = Role.RadioButton, onClick = select)
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RadioButton(selected, null, enabled = enabled)
        Column(Modifier.weight(1f).padding(start = 8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, style = MaterialTheme.typography.bodyLarge)
                if (detected) {
                    Spacer(Modifier.width(8.dp))
                    Pill("Détecté", signal.success.copy(alpha = 0.14f), signal.success)
                }
            }
            Note(detail)
        }
    }
}

@Composable
private fun ImportRow(
    server: McpDraft,
    enabled: Boolean,
    /** Why the server cannot be added: already there, or headers Cairn cannot send. */
    unavailable: String?,
    needsPrivate: Boolean,
    privateRequired: Boolean,
    privateAllowed: Boolean,
    allowPrivate: (Boolean) -> Unit,
    checked: Boolean,
    detection: ProbeMcpOutput?,
    registrationClientId: String,
    setRegistrationClientId: (String) -> Unit,
    anonymous: Boolean?,
    setAnonymous: (Boolean) -> Unit,
    checking: Boolean,
    checkUnavailable: Boolean,
    toggle: (Boolean) -> Unit,
    edit: ((McpDraft) -> McpDraft) -> Unit,
) {
    val already = unavailable != null
    Column(
        Modifier.fillMaxWidth()
            .testTag("mcp-import-${server.key}")
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            Modifier.fillMaxWidth()
                .alpha(if (already) 0.55f else 1f)
                .toggleable(
                    checked,
                    enabled = enabled && !already,
                    role = Role.Checkbox,
                    onValueChange = toggle,
                )
                .semantics { contentDescription = "Ajouter ${server.name}" },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Checkbox(checked, null, enabled = enabled && !already)
            McpMark(server.name.ifBlank { "?" }, server.name, 30.dp)
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    server.name.ifBlank { server.key },
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    server.endpoint(),
                    style = MaterialTheme.typography.labelSmall,
                    fontFamily = FontFamily.Monospace,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.width(8.dp))
            val missing = server.missing(detection)
            val usesBearer = server.token.isNotEmpty() || server.tokenMissing
            val probeFailed =
                detection != null &&
                    !detection.skipped &&
                    !detection.usable() &&
                    !((usesBearer || anonymous == true) && detection.privateOAuthOnly())
            when {
                unavailable != null ->
                    Pill(
                        unavailable,
                        MaterialTheme.colorScheme.surfaceVariant,
                        MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                privateRequired -> Pill("Réseau privé", signal.warningSoft, signal.warning)
                missing > 0 -> Pill("$missing à remplir", signal.warningSoft, signal.warning)
                checking ->
                    Text(
                        "Vérification…",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                checkUnavailable ->
                    Pill("Vérification indisponible", signal.warningSoft, signal.warning)
                detection?.skipped == true -> Text("Test après l’ajout")
                anonymous != true &&
                    server.token.isEmpty() &&
                    detection?.detectedAuth() == "oauth" ->
                    Pill(
                        "Connexion après",
                        MaterialTheme.colorScheme.secondaryContainer,
                        MaterialTheme.colorScheme.onSecondaryContainer,
                    )
                probeFailed -> Pill("Injoignable", signal.warningSoft, signal.warning)
                else -> Pill("Prêt", signal.success.copy(alpha = 0.14f), signal.success)
            }
        }
        if (server.hasEndpointPlaceholders())
            Note("Remplacez les valeurs d’exemple de l’URL ou de la commande dans le JSON collé.")
        else if (hasDuplicateEnvironment(server.env))
            Note(
                "Utilisez un nom différent pour chaque variable d’environnement dans le JSON collé."
            )
        if (
            !already &&
                !privateRequired &&
                detection != null &&
                !detection.skipped &&
                !detection.usable() &&
                !((server.token.isNotEmpty() || server.tokenMissing || anonymous == true) &&
                    detection.privateOAuthOnly())
        )
            Text(
                detection.error.ifBlank { "Le serveur n’a pas répondu." },
                style = MaterialTheme.typography.bodySmall,
                color = signal.warning,
            )
        if (!already && anonymous != null)
            SwitchRow(
                "Utiliser sans se connecter",
                "Le serveur a répondu sans connexion OAuth.",
                anonymous,
                enabled = enabled,
                description = "Utiliser ${server.name} sans se connecter",
                change = setAnonymous,
            )
        if (
            !already &&
                anonymous != true &&
                detection?.registrationPrivateNetwork == true &&
                server.token.isEmpty() &&
                !server.needsToken(detection)
        )
            Field(
                "Identifiant client pour ${server.name}",
                registrationClientId,
                setRegistrationClientId,
                enabled = enabled,
                keyboardOptions = InputKeyboards.Literal,
            )
        if (!already && needsPrivate)
            Column(
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(signal.warningSoft)
                    .padding(horizontal = 12.dp)
            ) {
                SwitchRow(
                    "Autoriser le réseau privé",
                    "Adresse privée ou HTTP.",
                    privateAllowed,
                    enabled = enabled,
                    description = "Autoriser le réseau privé pour ${server.name}",
                    change = allowPrivate,
                )
            }
        if (!already && checked) {
            Field(
                "Nom de ${server.key.ifBlank { "ce serveur" }}",
                server.name,
                { value -> edit { it.copy(name = limitMcpName(value)) } },
                enabled = enabled,
            )
            server.env.forEachIndexed { index, variable ->
                if (variable.missing)
                    McpEnvironmentValueField(
                        "${variable.key} pour ${server.name}",
                        variable,
                        required = true,
                        enabled = enabled,
                    ) { value, initial ->
                        edit { draft ->
                            val current =
                                draft.env.getOrNull(index)?.takeIf { it.key == variable.key }
                                    ?: return@edit draft
                            val changed =
                                draft.transport == "stdio" &&
                                    !initial &&
                                    value != current.value &&
                                    commandLookupVariable(variable.key)
                            draft.copy(
                                env =
                                    draft.env.mapIndexed { position, row ->
                                        when {
                                            position == index -> row.copy(value = value)
                                            changed && row.missing -> row.copy(value = "")
                                            else -> row
                                        }
                                    }
                            )
                        }
                    }
            }
            if (server.needsToken(detection))
                SecretField("Jeton pour ${server.name}", server.token, enabled = enabled) { value ->
                    edit { it.copy(token = value) }
                }
        }
    }
}
