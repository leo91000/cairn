@file:OptIn(ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.content.Context
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.data.*
import build.cairn.contracts.BeginMcpInput
import build.cairn.contracts.McpIdInput
import build.cairn.contracts.TestMcpAtRevisionInput
import build.cairn.contracts.beginMcpConnection
import build.cairn.contracts.cancelMcpConnection
import build.cairn.contracts.mcpConnectionStatus
import build.cairn.contracts.testMcpAtRevision
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.builtins.serializer

internal fun browse(context: Context, url: String) {
    val uri = url.toUri()
    require(uri.scheme in listOf("https", "http")) { "Lien non pris en charge." }
    CustomTabsIntent.Builder().build().launchUrl(context, uri)
}

@Composable
internal fun rememberExternalLinkOpener(): (String) -> Boolean {
    val context = LocalContext.current
    var failedUrl by remember { mutableStateOf<String?>(null) }
    failedUrl?.let { url ->
        AlertDialog(
            onDismissRequest = { failedUrl = null },
            title = { Text("Impossible d’ouvrir ce lien") },
            text = { Code(url) },
            dismissButton = { CopyButton("Copier le lien", url) },
            confirmButton = { TextButton(onClick = { failedUrl = null }) { Text("Fermer") } },
        )
    }

    return remember(context) {
        { url ->
            try {
                browse(context, url)
                true
            } catch (_: RuntimeException) {
                failedUrl = url
                false
            }
        }
    }
}

internal class McpBrowserTarget(val isCurrent: () -> Boolean, val context: suspend () -> Context?)

/**
 * Navigation invalidates pending browser launches. A recreated host can reattach the same entry.
 */
internal class McpBrowserHost {
    private data class Destination(val id: String, val token: Any, val context: Context?)

    private val active = MutableStateFlow<Destination?>(null)

    fun show(id: String, context: Context) {
        val previous = active.value
        active.value =
            if (previous?.id == id) previous.copy(context = context)
            else Destination(id, Any(), context)
    }

    fun detach(context: Context) {
        val previous = active.value
        if (previous?.context === context) active.value = previous.copy(context = null)
    }

    fun capture(id: String): McpBrowserTarget {
        val token = active.value?.takeIf { it.id == id }?.token
        return McpBrowserTarget(
            isCurrent = { token != null && active.value?.token === token },
            context = {
                if (token == null) null
                else
                    withTimeoutOrNull(5000) {
                        active
                            .first { it?.token !== token || it.context != null }
                            ?.takeIf { it.token === token }
                            ?.context
                    }
            },
        )
    }
}

internal val LocalMcpBrowserTarget =
    staticCompositionLocalOf<() -> McpBrowserTarget> {
        error("MCP browser destination is unavailable")
    }

@Composable
internal fun SecretField(
    label: String,
    value: String,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    change: (String) -> Unit,
) {
    OutlinedTextField(
        value,
        change,
        modifier.fillMaxWidth(),
        label = { Text(label) },
        enabled = enabled,
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = InputKeyboards.Password,
        singleLine = true,
    )
}

/**
 * The installation's OAuth callback, as providers must know it (`{beacon}/installations/{id}/mcps/
 * callback`); null outside an installation.
 */
internal fun mcpCallbackUrl(vm: CairnViewModel): String? = runCatching {
    vm.api.takeIf { it.installationId != null }?.let { webPage(it, "/mcps/callback") }
}
    .getOrNull()

/**
 * Values of the MCP screens kept in memory across configuration changes (rotation, theme…) but
 * never in saved instance state: typed secrets survive a recreated activity, not process death.
 */
class McpRetained : androidx.lifecycle.ViewModel() {
    internal val states = mutableMapOf<String, MutableState<Any?>>()

    fun forget(prefix: String) {
        states.keys.removeAll { it.startsWith(prefix) }
    }
}

@Composable
internal fun mcpRetained(): McpRetained = androidx.lifecycle.viewmodel.compose.viewModel()

/** A value kept in memory across configuration changes only: lost with the process. */
@Composable
internal fun <T> rememberInMemory(key: String, init: () -> T): MutableState<T> {
    val holder = mcpRetained()
    @Suppress("UNCHECKED_CAST")
    return remember(holder, key) {
        holder.states.getOrPut(key) { mutableStateOf<Any?>(init()) } as MutableState<T>
    }
}

/**
 * A value kept in memory across configuration changes, and copied to [saved] (a saveable state
 * whose saver decides what survives process death, e.g. without secrets).
 */
@Composable
internal fun <T> rememberInMemory(key: String, saved: MutableState<T>): MutableState<T> {
    val state = rememberInMemory(key) { saved.value }
    SideEffect { saved.value = state.value }
    return state
}

internal fun <T> jsonStateSaver(
    serializer: kotlinx.serialization.KSerializer<T>,
    fallback: (T) -> T? = { null },
) =
    androidx.compose.runtime.saveable.Saver<MutableState<T>, String>(
        save = { state ->
            boundedMcpSavedText(wireJson.encodeToString(serializer, state.value))
                ?: fallback(state.value)?.let {
                    boundedMcpSavedText(wireJson.encodeToString(serializer, it))
                }
        },
        restore = { mutableStateOf(wireJson.decodeFromString(serializer, it)) },
    )

/** The route of a connection page, opened on [section] or waiting for a browser sign-in. */
internal fun mcpRoute(id: String, section: McpSection? = null, signingIn: Boolean = false) =
    "mcps/${segment(id)}?section=${section?.name.orEmpty()}&oauth=${if (signingIn) "1" else ""}"

/** An MCP connection's identity: its initial on a stable colour, like agents and projects. */
@Composable
internal fun McpMark(name: String, identity: String, size: Dp = 36.dp, muted: Boolean = false) {
    Box(
        Modifier.clearAndSetSemantics {}
            .size(size)
            .alpha(if (muted) 0.55f else 1f)
            .clip(RoundedCornerShape(size * 0.28f))
            .background(
                if (muted) MaterialTheme.colorScheme.onSurfaceVariant
                else identityColor(identity.ifBlank { name })
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            initial(name),
            fontSize = (size.value * 0.42f).sp,
            fontWeight = FontWeight.ExtraBold,
            color = Color.White,
        )
    }
}

internal fun McpHealth.badge() =
    PluginBadge(
        label,
        when (this) {
            McpHealth.ERROR -> PluginTone.ATTENTION
            McpHealth.SIGN_IN,
            McpHealth.CREDENTIALS -> PluginTone.WARNING
            McpHealth.CONNECTED -> PluginTone.OK
            McpHealth.UNTESTED,
            McpHealth.OFF -> PluginTone.MUTED
        },
    )

@Composable
internal fun McpHealth.tone(): Color =
    when (this) {
        McpHealth.ERROR -> signal.attention
        McpHealth.SIGN_IN,
        McpHealth.CREDENTIALS -> signal.warning
        McpHealth.CONNECTED -> signal.success
        McpHealth.UNTESTED,
        McpHealth.OFF -> MaterialTheme.colorScheme.onSurfaceVariant
    }

internal fun Mcp.signInLabel() =
    if (transport == "stdio") "VM de l’agent" else MCP_AUTH_LABELS[auth] ?: auth

/** Tests a connection, refreshes the workspace and says what it found. */
internal suspend fun CairnViewModel.testConnection(id: String, revision: Long): Mcp {
    val target = api
    val result = target.testMcpAtRevision(TestMcpAtRevisionInput(id, revision))
    if (!isCurrentMcpTarget(target)) return result
    if (result.id == id) rememberMcpView(target, result)
    refreshAfterMcpWrite()
    if (!isCurrentMcpTarget(target) || state.value.mcps.none { it.id == id }) return result
    notify(
        if (result.state == "connected")
            "${plural(result.tools.size, "outil")} disponible${if (result.tools.size == 1) "" else "s"}"
        else result.error.ifBlank { "La connexion a échoué." }
    )
    return result
}

internal fun CairnViewModel.isCurrentMcpTarget(target: CairnApi): Boolean =
    runCatching { api === target }.getOrDefault(false) &&
        state.value.session.authenticated &&
        state.value.isOwner &&
        !state.value.signingOut

/** Opens the provider's sign-in page; the screen then watches for its completion. */
internal suspend fun CairnViewModel.beginSignIn(
    browser: McpBrowserTarget,
    id: String,
    revision: Long,
): Boolean = coroutineScope {
    if (!browser.isCurrent()) return@coroutineScope false
    check(mcpSignIn.value?.id == null) { "Terminez la connexion OAuth en cours." }
    val connection = api
    val original = state.value.mcps.find { it.id == id }
    var observed = original != null
    fun obsolete(item: Mcp?): Boolean {
        if (item == null) return observed
        observed = true
        return item.revision > revision
    }
    val invalidation =
        async(start = CoroutineStart.UNDISPATCHED) {
            state.first { workspace -> obsolete(workspace.mcps.find { it.id == id }) }
        }
    try {
        val result =
            try {
                connection.beginMcpConnection(
                    BeginMcpInput(id = id, native = true, revision = revision)
                )
            } catch (e: ApiException) {
                if (!browser.isCurrent()) return@coroutineScope false
                throw e
            }
        if (!isCurrentMcpTarget(connection)) return@coroutineScope false
        val context = browser.context() ?: return@coroutineScope false
        if (!browser.isCurrent() || !isCurrentMcpTarget(connection)) return@coroutineScope false
        val item = state.value.mcps.find { it.id == id }
        if (invalidation.isCompleted || obsolete(item)) return@coroutineScope false
        if (item != null && item.revision == revision) fenceMcpRefresh()
        browse(context, result.url)
        mcpSignIn.value = McpSignIn(id)
        true
    } finally {
        invalidation.cancel()
    }
}

@Composable
internal fun rememberMcpSignIn(vm: CairnViewModel, initial: String? = null): McpSignIn? {
    var saved by rememberSaveable { mutableStateOf(initial) }
    val current by vm.mcpSignIn.collectAsStateWithLifecycle()
    val restored = remember(saved) { saved?.let { McpSignIn(it) } }
    LaunchedEffect(current) {
        val attempt = current
        if (attempt == null) restored?.let { vm.mcpSignIn.compareAndSet(null, it) }
        else saved = attempt.id
    }
    return current ?: restored
}

internal fun CairnViewModel.clearMcpSignIn(id: String) {
    val attempt = mcpSignIn.value ?: return
    if (attempt.id == id || attempt.outcome?.connectionId == id)
        mcpSignIn.compareAndSet(attempt, McpSignIn(null))
}

internal suspend fun CairnViewModel.cancelMcpSignIn(id: String) {
    try {
        api.cancelMcpConnection(McpIdInput(id))
    } catch (e: ApiException) {
        if (e.status != 404) throw e
    }
    clearMcpSignIn(id)
    fenceMcpRefresh()
    refresh()
}

/** Checks a browser sign-in in progress. Both MCP destinations share its attempt and outcome. */
private suspend fun CairnViewModel.checkMcpSignIn(attempt: McpSignIn) {
    val id = attempt.id ?: return
    if (!mcpSignInLock.tryLock()) return
    try {
        if (mcpSignIn.value !== attempt) return
        val target = api
        val result =
            try {
                target.mcpConnectionStatus(McpIdInput(id))
            } catch (e: ApiException) {
                if (e.status != 404) throw e
                null
            }
        if (result?.pending == true || !isCurrentMcpTarget(target)) return

        val outcome =
            when {
                result == null -> McpSignIn.Result.MISSING
                result.result == "connected" -> McpSignIn.Result.CONNECTED
                result.result == "denied" -> McpSignIn.Result.DENIED
                else -> McpSignIn.Result.FAILED
            }
        val settled = McpSignIn(null, attempt.pollKey, McpSignIn.Outcome(id, outcome))
        if (mcpSignIn.compareAndSet(attempt, settled)) fenceMcpRefresh()
    } finally {
        mcpSignInLock.unlock()
    }
}

internal data class McpSignInNotice(
    val outcome: McpSignIn.Outcome,
    val message: String,
    val tone: NoticeTone,
)

private fun McpSignIn.Outcome.notice(): McpSignInNotice {
    val (message, tone) =
        when (result) {
            McpSignIn.Result.MISSING ->
                "Cette connexion n’est plus disponible." to NoticeTone.WARNING
            McpSignIn.Result.CONNECTED -> "MCP connecté." to NoticeTone.SUCCESS
            McpSignIn.Result.DENIED -> "Autorisation annulée." to NoticeTone.WARNING
            McpSignIn.Result.FAILED ->
                "Autorisation expirée ou échouée. Réessayez la connexion." to NoticeTone.ERROR
        }
    return McpSignInNotice(this, message, tone)
}

private fun CairnViewModel.takeMcpSignInOutcome(settled: McpSignIn?): McpSignIn.Outcome? {
    val outcome = settled?.outcome ?: return null
    val acknowledged = McpSignIn(null, settled.pollKey)
    return outcome.takeIf { mcpSignIn.compareAndSet(settled, acknowledged) }
}

@Composable
internal fun PollMcpConnections(
    vm: CairnViewModel,
    destination: String,
    attempt: McpSignIn?,
    onLoaded: () -> Unit,
    pageConnectionId: String? = null,
    onError: (Exception) -> Unit = vm::report,
    onSignInOutcome: (McpSignInNotice) -> Unit,
) {
    // Start promptly for a new attempt. Settlement keeps this poll alive for its list read.
    Poll(destination to attempt?.pollKey) {
        var settled: McpSignIn? = null
        try {
            attempt?.let { vm.checkMcpSignIn(it) }
            // Only acknowledge outcomes observed before this read, even if another poll settles
            // while it is in flight. Keeping the outcome in the ViewModel lets a resumed poll try.
            settled = vm.mcpSignIn.value?.takeIf { it.pollKey === attempt?.pollKey }
            val outcome = settled?.outcome
            if (
                outcome?.result == McpSignIn.Result.MISSING &&
                    pageConnectionId != null &&
                    outcome.connectionId != pageConnectionId
            ) {
                // This warning stays on the current page while the list may still be stale.
                if (vm.takeMcpSignInOutcome(settled) != null)
                    onSignInOutcome(
                        McpSignInNotice(
                            outcome,
                            "L’autorisation OAuth de l’autre MCP n’est plus disponible.",
                            NoticeTone.WARNING,
                        )
                    )
                settled = null
            }
            val applied = vm.refreshMcps()
            onLoaded()
            if (!applied) return@Poll
        } catch (error: Exception) {
            onError(error)
            val outcome = settled?.outcome ?: return@Poll
            if (
                outcome.result != McpSignIn.Result.MISSING ||
                    vm.state.value.mcps.any { it.id == outcome.connectionId }
            )
                return@Poll
        }

        val outcome = vm.takeMcpSignInOutcome(settled) ?: return@Poll
        if (outcome.result != McpSignIn.Result.MISSING) {
            val current = vm.state.value.mcps.find { it.id == outcome.connectionId } ?: return@Poll
            if (outcome.result == McpSignIn.Result.CONNECTED && !current.signedIn) return@Poll
        }

        val notice = outcome.notice()
        if (pageConnectionId == null || pageConnectionId == outcome.connectionId)
            onSignInOutcome(notice)
        else vm.notify(notice.message)
    }
}

/** A browser sign-in in progress, with the way to give it up. */
@Composable
internal fun SignInProgress(
    busy: Boolean,
    showClientIdHint: Boolean = false,
    cancel: () -> Unit,
) {
    AuthCard(padding = PaddingValues(16.dp)) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.5.dp)
            Column(Modifier.weight(1f)) {
                Explained(
                    "Autorisation OAuth en cours",
                    "Si le fournisseur bloque la connexion, revenez ici et saisissez l’identifiant client qu’il vous a fourni."
                        .takeIf { showClientIdHint },
                ) {
                    Text(
                        "Autorisation OAuth en cours",
                        Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.titleSmall,
                    )
                }
                Text(
                    "Terminez l’autorisation dans le navigateur, puis revenez dans Cairn.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        OutlinedButton(onClick = cancel, enabled = !busy, shape = RoundedCornerShape(10.dp)) {
            Text("Annuler cette connexion")
        }
    }
}

@Composable
internal fun DismissibleNotice(message: String, tone: NoticeTone, dismiss: () -> Unit) {
    Notice(message, tone = tone) {
        IconButton(onClick = dismiss) {
            Icon(
                CairnIcons.Close,
                "Fermer",
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** A small action of a list row or a banner. */
@Composable
internal fun McpAction(
    text: String,
    primary: Boolean,
    enabled: Boolean = true,
    icon: androidx.compose.ui.graphics.vector.ImageVector? = null,
    onClick: () -> Unit,
) =
    SignalButton(
        text,
        icon = icon,
        container = if (primary) signal.ink else MaterialTheme.colorScheme.surface,
        content = if (primary) signal.onInk else MaterialTheme.colorScheme.onSurface,
        border = !primary,
        enabled = enabled,
        height = 36.dp,
        onClick = onClick,
    )

/** Why a connection needs someone, as its row says it. */
internal fun attentionReason(item: Mcp): String =
    when (connectionHealth(item)) {
        McpHealth.SIGN_IN ->
            oauthSignInReason(
                item,
                "Connectez-vous à ${item.name} pour que les agents découvrent et appellent ses outils.",
            )
        McpHealth.UNTESTED -> "Testez la connexion pour découvrir ses outils."
        McpHealth.CREDENTIALS -> credentialsReason(item)
        else ->
            oauthSignInReason(item, "La connexion a échoué.") +
                (item.checkedAt?.let { " · ${relativeStamp(it)}" } ?: "")
    }

/**
 * The MCP part of Connexions: the list, a browser sign-in in progress, and the add sheet, whose
 * drafts survive the page.
 */
internal class McpList(
    private val vm: CairnViewModel,
    private val retained: McpRetained,
    private val navigate: (String) -> Unit,
    private val captureBrowser: () -> McpBrowserTarget,
    private val createCheck: MutableState<Boolean>,
    private val pendingCreates: MutableState<Map<String, PendingMcpCreate>>,
    private val adding: MutableState<Boolean>,
    private val notice: MutableState<McpSignInNotice?>,
    /** The connection whose sign-in goes on in the browser. */
    private val signingIn: String?,
    val loaded: Boolean,
    val failed: Boolean,
) {
    val sheetOpen
        get() = adding.value

    fun add() {
        vm.clearMessage()
        retained.forget(SHEET_STATE)
        adding.value = true
    }

    fun open(item: Mcp, section: McpSection? = null) =
        navigate(mcpRoute(item.id, section, signingIn = signingIn == item.id))

    private fun signIn(item: Mcp) {
        val browser = captureBrowser()
        vm.perform {
            if (beginSignIn(browser, item.id, item.revision)) notice.value = null
        }
    }

    @Composable
    fun SignInState(state: Workspace) {
        if (notice.value == null && signingIn == null) return
        Column(
            Modifier.padding(top = 8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            notice.value?.let {
                DismissibleNotice(it.message, it.tone) { notice.value = null }
            }
            if (signingIn != null)
                SignInProgress(
                    state.busy,
                    showClientIdHint =
                        state.mcps.any { it.id == signingIn && it.clientId.isBlank() },
                ) {
                    vm.perform { cancelMcpSignIn(signingIn) }
                }
        }
    }

    @Composable
    fun AttentionRow(item: Mcp, state: Workspace) =
        McpAttentionRow(
            item,
            busy = state.busy || signingIn != null,
            open = { open(item) },
            test = { vm.perform { testConnection(item.id, item.revision) } },
            signIn = { signIn(item) },
            settings = { open(item, it) },
        )

    @Composable
    fun Sheet(state: Workspace) {
        if (!adding.value) return
        fun close() {
            adding.value = false
            retained.forget(SHEET_STATE)
        }
        McpAddSheet(
            vm,
            state,
            state.mcps,
            createCheck,
            pendingCreates,
            close = ::close,
        ) { route ->
            close()
            navigate(route)
        }
    }
}

@Composable
internal fun rememberMcpList(
    vm: CairnViewModel,
    state: Workspace,
    /** The account and installation the kept values belong to. */
    scope: String,
    navigate: (String) -> Unit,
    report: (Exception) -> Unit,
): McpList {
    var loaded by remember { mutableStateOf(state.mcps.isNotEmpty()) }
    var failed by remember { mutableStateOf(false) }
    val adding = rememberSaveable { mutableStateOf(false) }
    // Keep only the need for a fresh read when a dismissed form may have written a connection.
    val savedCreateCheck = rememberSaveable(scope) { mutableStateOf(false) }
    val createCheck = rememberInMemory("mcp-create-check-$scope", savedCreateCheck)
    val pendingCreates =
        rememberInMemory("mcp-pending-creates-$scope") {
            emptyMap<String, PendingMcpCreate>()
        }
    val attempt = rememberMcpSignIn(vm)
    val notice = remember { mutableStateOf<McpSignInNotice?>(null) }
    // The rows count the agents that may use each server.
    LaunchedEffect(state.origin, state.installation?.id) {
        try {
            vm.refreshAgentList()
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            report(e)
        }
    }
    PollMcpConnections(
        vm,
        scope,
        attempt,
        onLoaded = {
            loaded = true
            failed = false
        },
        onError = {
            report(it)
            failed = true
        },
    ) {
        notice.value = it
    }
    return McpList(
        vm,
        mcpRetained(),
        navigate,
        LocalMcpBrowserTarget.current,
        createCheck,
        pendingCreates,
        adding,
        notice,
        attempt?.id,
        loaded,
        failed,
    )
}

/** A server agents can use, or one turned off: what it offers and to whom. */
@Composable
internal fun McpRow(item: Mcp, agents: List<Agent>, open: () -> Unit) {
    val access = agentsWithAccess(agents, item).size
    SignalRow(
        item.name,
        listOf(
                if (item.enabled) "${item.enabledToolCount()}/${item.tools.size} outils"
                else plural(item.tools.size, "outil"),
                when {
                    access > 0 -> plural(access, "agent")
                    item.enabled -> "Aucun agent"
                    else -> "Masqué aux agents"
                },
            )
            .joinToString(" · "),
        Modifier.testTag("mcp-${item.id}"),
        leading = { McpMark(item.name, item.id, 40.dp, muted = !item.enabled) },
        onClick = open,
    )
}

/** A server that needs someone: why, and the actions that fix it. */
@Composable
private fun McpAttentionRow(
    item: Mcp,
    busy: Boolean,
    open: () -> Unit,
    test: () -> Unit,
    signIn: () -> Unit,
    settings: (McpSection) -> Unit,
) {
    val health = connectionHealth(item)
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClickLabel = "Ouvrir ${item.name}", onClick = open)
            .testTag("mcp-${item.id}")
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.Top,
    ) {
        McpMark(item.name, item.id, 40.dp)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                item.name,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                "${endpointLabel(item)} · ${item.signInLabel()}",
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                attentionReason(item),
                style = MaterialTheme.typography.bodySmall,
                color = health.tone(),
            )
            val fix = connectionFix(item)
            val showManualClientHint =
                item.auth == "oauth" &&
                    item.clientId.isBlank() &&
                    item.state != "connected" &&
                    fix != McpFix.OAUTH_SETTINGS
            FlowRow(
                Modifier.padding(top = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // A rejected token or a new demand for credentials is fixed in the sign-in
                // section, never by an OAuth sign-in.
                when (fix) {
                    McpFix.SIGN_IN -> McpAction(fix.label, true, !busy, CairnIcons.Key, signIn)
                    null -> {}
                    else -> McpAction(fix.label, true, onClick = { settings(fix.section) })
                }
                McpAction(
                    if (health == McpHealth.UNTESTED) "Tester" else "Réessayer",
                    false,
                    !busy,
                    onClick = test,
                )
                if (showManualClientHint)
                    Explained(
                        "Réglages OAuth de ${item.name}",
                        "Si le fournisseur bloque la connexion, saisissez son identifiant client dans Réglages OAuth.",
                    ) {
                        McpAction(
                            "Réglages OAuth",
                            false,
                            onClick = { settings(McpSection.SignIn) },
                        )
                    }
            }
        }
        Icon(
            CairnIcons.Right,
            null,
            Modifier.padding(start = 8.dp, top = 8.dp).size(18.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
