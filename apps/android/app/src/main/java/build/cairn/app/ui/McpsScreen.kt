@file:OptIn(ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.content.Context
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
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
import build.cairn.contracts.testMcp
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

internal fun Throwable.isMissingMcpRevisionTest() =
    this is ApiException && status == 404 && message == "Not found"

/** Previous managers omit signedIn and use the original direct action routes. */
internal fun Mcp.actionRevision() = revision.takeIf { signedIn != null }

/** Tests a connection, refreshes the workspace and says what it found. */
internal suspend fun CairnViewModel.testConnection(id: String, revision: Long? = null): Mcp {
    val target = api
    val result =
        try {
            if (revision == null) target.testMcp(McpIdInput(id))
            else target.testMcpAtRevision(TestMcpAtRevisionInput(id, revision))
        } catch (e: ApiException) {
            if (isCurrentMcpTarget(target) && revision != null && e.isMissingMcpRevisionTest())
                notify("MCP enregistré. Utilisez Tester pour vérifier sa connexion.")
            throw e
        }
    if (!isCurrentMcpTarget(target)) return result
    if (result.id == id) rememberMcpView(target, result)
    try {
        refresh()
    } catch (e: Exception) {
        if (revision == null || e is kotlinx.coroutines.CancellationException) throw e
    }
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
    revision: Long? = null,
): Boolean = coroutineScope {
    if (!browser.isCurrent()) return@coroutineScope false
    check(mcpSignIn.value?.id == null) { "Terminez la connexion OAuth en cours." }
    val connection = api
    val original = state.value.mcps.find { it.id == id }
    val expectedRevision = revision ?: original?.revision
    var observed = original != null
    fun obsolete(item: Mcp?): Boolean {
        if (item == null) return observed
        observed = true
        return expectedRevision != null && item.revision > expectedRevision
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
                if (
                    revision != null &&
                        e.status == 400 &&
                        e.message?.startsWith("unknown field `revision`") == true
                )
                    error("MCP enregistré. Connectez-vous depuis la page du serveur.")
                throw e
            }
        if (!isCurrentMcpTarget(connection)) return@coroutineScope false
        val context = browser.context() ?: return@coroutineScope false
        if (!browser.isCurrent() || !isCurrentMcpTarget(connection)) return@coroutineScope false
        val item = state.value.mcps.find { it.id == id }
        if (invalidation.isCompleted || obsolete(item)) return@coroutineScope false
        if (item != null && item.revision == expectedRevision) fenceMcpRefresh()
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
            vm.report(error)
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
            val signedIn = current.signedIn ?: (current.state == "connected")
            if (outcome.result == McpSignIn.Result.CONNECTED && !signedIn) return@Poll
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
                Text("Autorisation OAuth en cours", style = MaterialTheme.typography.titleSmall)
                Text(
                    "Terminez l’autorisation dans le navigateur, puis revenez dans Cairn.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        if (showClientIdHint) {
            Text(
                "Si le fournisseur bloque la connexion, revenez ici et saisissez l’identifiant client qu’il vous a fourni.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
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

private enum class McpFilter(val label: String) {
    All("Tous"),
    Attention("À traiter"),
    Connected("Connectés"),
    Off("Désactivés"),
}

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
 * MCP connections: those that need someone first, with the action that fixes them, then the ready
 * ones and those turned off. Each opens on its own page. Owner only.
 */
@Composable
fun McpsScreen(vm: CairnViewModel, state: Workspace, open: (String) -> Unit) {
    val items = state.mcps
    var loaded by remember { mutableStateOf(state.mcps.isNotEmpty()) }
    val scope = "${state.origin}|${state.installation?.id}|${state.session.account?.id}"
    var query by rememberInMemory("mcp-list-query-$scope") { "" }
    var filter by rememberSaveable { mutableStateOf(McpFilter.All) }
    var adding by rememberSaveable { mutableStateOf(false) }
    val retained = mcpRetained()
    // Keep only the need for a fresh read when a dismissed form may have written a connection.
    val savedCreateCheck = rememberSaveable(scope) { mutableStateOf(false) }
    val createCheck = rememberInMemory("mcp-create-check-$scope", savedCreateCheck)
    val pendingCreates =
        rememberInMemory("mcp-pending-creates-$scope") {
            emptyMap<String, PendingMcpCreate>()
        }
    val attempt = rememberMcpSignIn(vm)
    val oauth = attempt?.id
    var oauthNotice by remember { mutableStateOf<McpSignInNotice?>(null) }
    val captureBrowser = LocalMcpBrowserTarget.current
    LaunchedEffect(state.origin, state.installation?.id) {
        try {
            vm.refreshAgentList()
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            vm.report(e)
        }
    }
    PollMcpConnections(vm, scope, attempt, onLoaded = { loaded = true }) { outcome ->
        oauthNotice = outcome
    }

    fun test(item: Mcp) = vm.perform { testConnection(item.id, item.actionRevision()) }

    fun signIn(item: Mcp) {
        val browser = captureBrowser()
        vm.perform {
            if (beginSignIn(browser, item.id, item.actionRevision())) oauthNotice = null
        }
    }

    fun openItem(item: Mcp, section: McpSection? = null) {
        val signingIn = oauth == item.id
        open(mcpRoute(item.id, section, signingIn = signingIn))
    }

    val text = query.trim().lowercase()
    val visible = items.filter { item ->
        text.isEmpty() ||
            (listOf(item.name, item.url, item.command) + item.args + item.tools.map { it.name })
                .any { it.lowercase().contains(text) }
    }
    val counts =
        mapOf(
            McpFilter.All to items.size,
            McpFilter.Attention to items.count(::needsAttention),
            McpFilter.Connected to items.count { connectionHealth(it) == McpHealth.CONNECTED },
            McpFilter.Off to items.count { !it.enabled },
        )
    val sections =
        listOf(
                Triple(McpFilter.Attention, "À traiter", visible.filter(::needsAttention)),
                Triple(
                    McpFilter.Connected,
                    "Prêts",
                    visible.filter { connectionHealth(it) == McpHealth.CONNECTED },
                ),
                Triple(McpFilter.Off, "Désactivés", visible.filter { !it.enabled }),
            )
            .filter { (key, _, rows) ->
                rows.isNotEmpty() && (filter == McpFilter.All || filter == key)
            }

    Column(
        Modifier.fillMaxSize()
            .verticalScroll(rememberScrollState())
            .testTag("mcps")
            .padding(horizontal = 16.dp)
            .padding(top = 4.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        ScreenTitle(
            "MCP",
            "Les serveurs d’outils que vos agents peuvent appeler. Chaque agent ne voit que les serveurs et outils que vous lui accordez.",
            Modifier.padding(start = 4.dp, bottom = 6.dp),
        ) {
            SignalButton("Ajouter", icon = CairnIcons.Plus, height = 40.dp) {
                vm.clearMessage()
                retained.forget(SHEET_STATE)
                adding = true
            }
        }
        oauthNotice?.let { notice ->
            DismissibleNotice(notice.message, notice.tone) { oauthNotice = null }
        }
        if (oauth != null)
            SignInProgress(
                state.busy,
                showClientIdHint = items.any { it.id == oauth && it.clientId.isBlank() },
            ) {
                vm.perform { cancelMcpSignIn(oauth) }
            }
        if (items.isEmpty()) {
            if (!loaded) LinearProgressIndicator(Modifier.fillMaxWidth())
            else
                SignalCard(Modifier.fillMaxWidth()) {
                    Text("Connectez vos outils", style = MaterialTheme.typography.titleMedium)
                    Text(
                        "Collez l’URL d’un serveur, une commande ou une configuration mcpServers. Choisissez ensuite les agents qui peuvent l’utiliser.",
                        Modifier.padding(top = 4.dp, bottom = 12.dp),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    SignalButton(
                        "Ajouter votre premier MCP",
                        icon = CairnIcons.Plus,
                        height = 40.dp,
                    ) {
                        retained.forget(SHEET_STATE)
                        adding = true
                    }
                }
        } else {
            SearchField("Rechercher un nom, une URL ou un outil", query) { query = it }
            Row(
                Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                McpFilter.entries.forEach { entry ->
                    SignalChip(entry.label, filter == entry, counts[entry]) { filter = entry }
                }
            }
            if (sections.isEmpty())
                Empty("Aucune connexion ne correspond", "Modifiez la recherche.")
            sections.forEach { (key, title, rows) ->
                Eyebrow(title, Modifier.padding(start = 4.dp, top = 6.dp))
                SignalCard(
                    Modifier.fillMaxWidth().testTag("mcps-${key.name}"),
                    padding = PaddingValues(0.dp),
                ) {
                    rows.forEachIndexed { index, item ->
                        if (index > 0)
                            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        McpRow(
                            item,
                            state.agents,
                            attention = key == McpFilter.Attention,
                            busy = state.busy || oauth != null,
                            open = { openItem(item) },
                            test = { test(item) },
                            signIn = { signIn(item) },
                            settings = { openItem(item, it) },
                        )
                    }
                }
            }
        }
    }
    if (adding)
        McpAddSheet(
            vm,
            state,
            items,
            createCheck,
            pendingCreates,
            close = {
                adding = false
                retained.forget(SHEET_STATE)
            },
        ) { route ->
            adding = false
            retained.forget(SHEET_STATE)
            open(route)
        }
}

@Composable
private fun McpRow(
    item: Mcp,
    agents: List<Agent>,
    attention: Boolean,
    busy: Boolean,
    open: () -> Unit,
    test: () -> Unit,
    signIn: () -> Unit,
    settings: (McpSection) -> Unit,
) {
    val health = connectionHealth(item)
    val access = agentsWithAccess(agents, item)
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClickLabel = "Ouvrir ${item.name}", onClick = open)
            .testTag("mcp-${item.id}")
            .padding(horizontal = 16.dp, vertical = 14.dp),
        verticalAlignment = Alignment.Top,
    ) {
        McpMark(item.name, item.id, 38.dp, muted = !item.enabled)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                item.name,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
                color =
                    if (item.enabled) MaterialTheme.colorScheme.onSurface
                    else MaterialTheme.colorScheme.onSurfaceVariant,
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
            if (attention) {
                Text(
                    attentionReason(item),
                    style = MaterialTheme.typography.bodySmall,
                    color = health.tone(),
                )
                val showManualClientHint =
                    item.auth == "oauth" &&
                        item.clientId.isBlank() &&
                        item.state != "connected" &&
                        !oauthSettingsRequired(item)
                if (showManualClientHint) {
                    Text(
                        "Si le fournisseur bloque la connexion, saisissez son identifiant client dans Réglages OAuth.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                FlowRow(
                    Modifier.padding(top = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    // A rejected token or a new demand for credentials is fixed in the sign-in
                    // section, never by an OAuth sign-in.
                    when (val fix = connectionFix(item)) {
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
                        McpAction(
                            "Réglages OAuth",
                            false,
                            onClick = { settings(McpSection.SignIn) },
                        )
                }
            } else {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                    itemVerticalAlignment = Alignment.CenterVertically,
                ) {
                    ToneChip(health.badge())
                    Text(
                        if (item.enabled) "${item.enabledToolCount()}/${item.tools.size} outils"
                        else plural(item.tools.size, "outil"),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (access.isNotEmpty())
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            access.take(3).forEach { entry ->
                                Box(Modifier.padding(end = 2.dp)) {
                                    AgentAvatar(entry.agent.name, entry.agent.id, 20.dp)
                                }
                            }
                            Spacer(Modifier.width(4.dp))
                            Text(
                                plural(access.size, "agent"),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    else
                        Text(
                            if (item.enabled) "Aucun agent" else "Masqué aux agents",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                }
                item.checkedAt?.let {
                    Text(
                        checkedLabel(it),
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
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
