@file:OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.McpIdInput
import build.cairn.contracts.UpdateMcpInput
import build.cairn.contracts.deleteMcp
import build.cairn.contracts.disconnectMcp
import build.cairn.contracts.updateMcp
import kotlinx.serialization.builtins.serializer

/** A refresh failure does not invalidate a confirmed write. */
internal suspend fun CairnViewModel.refreshAfterMcpWrite() {
    try {
        refresh()
    } catch (e: Exception) {
        if (e is kotlinx.coroutines.CancellationException) throw e
    }
}

private fun McpSection.availableFor(http: Boolean) =
    http || (this != McpSection.SignIn && this != McpSection.Network)

private val editSaver =
    Saver<MutableState<McpPageEdit>, String>(
        save = { savedMcpPageEdit(it.value) },
        restore = { mutableStateOf(restoredMcpPageEdit(it)) },
    )

/**
 * One MCP connection, like an agent: an overview, then its server, sign-in, tools, agents and
 * network. Edits stay in one draft saved from the bottom bar with the connection's revision.
 */
@Composable
fun McpScreen(
    vm: CairnViewModel,
    state: Workspace,
    id: String,
    initialSection: String = "",
    signingIn: Boolean = false,
    back: () -> Unit,
    navigate: (String) -> Unit,
) {
    val items = state.mcps
    var loaded by remember { mutableStateOf(state.mcps.any { it.id == id }) }
    val resourceKey = "${state.origin}${state.installation?.id.orEmpty()}/$id"
    var deletionCompleted by rememberInMemory("mcp-page-deleted-$resourceKey") { false }
    LaunchedEffect(deletionCompleted) {
        if (deletionCompleted) {
            deletionCompleted = false
            back()
        }
    }
    val attempt = rememberMcpSignIn(vm, if (signingIn) id else null)
    val pending = attempt?.id
    val oauth = pending?.takeIf { it == id }
    var oauthNotice by remember { mutableStateOf<McpSignInNotice?>(null) }
    PollMcpConnections(
        vm,
        resourceKey,
        attempt,
        onLoaded = { loaded = true },
        pageConnectionId = id,
    ) {
        oauthNotice = it
    }

    val connection = items.find { it.id == id }
    if (connection == null) {
        val missingNotice = oauthNotice?.takeIf {
            it.outcome.connectionId == id && it.outcome.result == McpSignIn.Result.MISSING
        }
        Column(Modifier.fillMaxSize()) {
            SignalPageHeader("MCP", back = back)
            if (!loaded) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (loaded || missingNotice != null) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    missingNotice?.let { notice ->
                        DismissibleNotice(notice.message, notice.tone) { oauthNotice = null }
                    }
                    if (loaded) Empty("Ce MCP n’existe plus", "Revenez à la liste des MCP.")
                }
            }
        }
        return
    }
    McpPage(
        vm,
        state,
        connection,
        initialSection,
        oauth,
        pending != null,
        oauthNotice,
        dismissNotice = { oauthNotice = null },
        deleted = { deletionCompleted = true },
        back = back,
        navigate = navigate,
    )
}

@Composable
private fun McpPage(
    vm: CairnViewModel,
    state: Workspace,
    incoming: Mcp,
    initialSection: String,
    oauth: String?,
    signInPending: Boolean,
    oauthNotice: McpSignInNotice?,
    dismissNotice: () -> Unit,
    deleted: () -> Unit,
    back: () -> Unit,
    navigate: (String) -> Unit,
) {
    val captureBrowser = LocalMcpBrowserTarget.current
    val resourceKey = "${state.origin}${state.installation?.id.orEmpty()}/${incoming.id}"
    val savedEdit =
        rememberSaveable(saver = editSaver) {
            mutableStateOf(McpPageEdit(incoming, McpPageDraft.of(incoming)))
        }
    // Keep the baseline and draft together across rotation and process death.
    var editing by rememberInMemory("mcp-page-draft-$resourceKey", savedEdit)
    val (baseline, draft) = editing
    var latestSaved by rememberInMemory("mcp-page-latest-$resourceKey") { baseline }
    val connection = if (incoming.revision >= latestSaved.revision) incoming else latestSaved
    val missing = draft.missingValues()
    var section by rememberSaveable {
        mutableStateOf(McpSection.entries.find { it.name == initialSection }?.name)
    }
    LaunchedEffect(resourceKey, section == McpSection.Agents.name) {
        try {
            vm.refreshAgentList()
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            vm.report(e)
        }
    }
    var removing by remember { mutableStateOf<String?>(null) }
    var discarding by remember { mutableStateOf(false) }
    // Where to go once unsaved edits are discarded; back when null.
    var leavingTo by remember { mutableStateOf<String?>(null) }

    // [baseline] is the saved version the draft started from: edits compare with it and save
    // against its revision, so a change made elsewhere meanwhile is a conflict, not a silent
    // overwrite. A refresh adopts the new version unless the person is editing.
    fun reset(to: Mcp) {
        val latest = if (to.revision >= latestSaved.revision) to else latestSaved
        latestSaved = latest
        editing = McpPageEdit(latest, McpPageDraft.of(latest))
    }
    val changes = draft.changes(baseline)
    val dirty = changes.isNotEmpty()
    // A late list refresh never takes the page back to an older revision than it already has.
    LaunchedEffect(connection, dirty) {
        if (connection.revision < latestSaved.revision) return@LaunchedEffect
        latestSaved = connection
        if (
            connection != baseline &&
                (connection.id != baseline.id || draft.changes(baseline).isEmpty())
        )
            reset(connection)
    }

    val endpointChanged = draft.endpointChanged(baseline)
    val endpointNotice = draft.endpointNotice(baseline)
    val focusMode = LocalFocusMode.current
    DisposableEffect(dirty) {
        focusMode(dirty)
        onDispose { if (dirty) focusMode(false) }
    }
    val http = draft.transport == "http"
    val current = McpSection.entries.find { it.name == section && it.availableFor(http) }
    val health = connectionHealth(connection)
    val withDraft = connection.copy(enabled = draft.enabled, enabledTools = draft.enabledTools)
    val enabledCount = withDraft.enabledToolCount()
    val access = agentsWithAccess(state.agents, withDraft)
    val busy = state.busy || oauth != null
    val canTest = !busy && !dirty
    val canSignIn = !busy && !dirty && !signInPending && !oauthSettingsRequired(connection)

    fun open(target: McpSection?) {
        section = target?.name
    }

    fun leave() {
        when {
            current != null -> section = null
            dirty -> {
                leavingTo = null
                discarding = true
            }
            else -> back()
        }
    }

    // Leaving for another page asks first, like going back, while edits are unsaved.
    fun go(route: String) {
        if (dirty) {
            leavingTo = route
            discarding = true
        } else navigate(route)
    }
    BackHandler { leave() }

    fun test() {
        if (canTest) vm.perform { testConnection(connection.id, connection.revision) }
    }

    fun signIn() {
        val browser = captureBrowser()
        vm.perform {
            if (beginSignIn(browser, connection.id, connection.revision)) dismissNotice()
        }
    }

    fun edit(next: McpPageDraft) {
        if (vm.state.value.busy || oauth != null) return
        editing = editing.copy(draft = next.clearCredentialsForChangedEndpoint(editing.draft))
    }

    fun save() {
        val target = vm.api
        vm.perform {
            if (!isCurrentMcpTarget(target)) return@perform
            val base = baseline
            val payload = draft.payload(base)
            // Saving resets the state to « Non testé »: check again a connection that worked.
            // A new token may fix a rejected one: test it too. Only a remote connection: a command
            // is
            // never run implicitly, its test stays an explicit choice.
            val retest =
                draft.enabled &&
                    draft.transport == "http" &&
                    (base.state == "connected" ||
                        (draft.auth == "bearer" && draft.token.isNotEmpty()))
            val saved =
                target.updateMcp(
                    UpdateMcpInput(id = base.id, revision = base.revision, connection = payload)
                )
            Analytics.track("mcp_server_updated")
            if (!isCurrentMcpTarget(target)) return@perform
            if (this.state.value.mcps.none { it.id == saved.id }) return@perform
            rememberMcpView(target, saved)
            reset(saved)
            notify("MCP enregistré")
            refreshAfterMcpWrite()
            if (
                isCurrentMcpTarget(target) &&
                    retest &&
                    !(saved.auth == "oauth" && saved.signedIn == false)
            )
                try {
                    testConnection(saved.id, saved.revision)
                } catch (e: Exception) {
                    if (e is kotlinx.coroutines.CancellationException) throw e
                    if (isCurrentMcpTarget(target)) report(e)
                }
        }
    }

    val summaries =
        mapOf(
            McpSection.Server to if (http) "Distant" else "VM de l’agent",
            McpSection.SignIn to (MCP_AUTH_LABELS[draft.auth] ?: draft.auth),
            McpSection.Tools to "$enabledCount / ${connection.tools.size}",
            McpSection.Agents to access.size.toString(),
            McpSection.Network to if (draft.allowPrivateNetwork) "Privé autorisé" else "Public",
        )
    val accountState = accountState(connection)

    Column(Modifier.fillMaxSize().testTag("mcp-page")) {
        if (current == null)
            McpHeader(
                connection,
                draft,
                health,
                busy,
                canSignIn,
                canTest,
                back = ::leave,
                test = ::test,
                available = { edit(draft.copy(enabled = it)) },
                signIn = ::signIn,
                remove = {
                    vm.clearMessage()
                    removing = it
                },
            )
        else
            SignalPageHeader(
                current.title,
                draft.name.ifBlank { connection.name },
                back = ::leave,
            )
        Column(
            Modifier.weight(1f)
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            oauthNotice?.let { notice ->
                DismissibleNotice(notice.message, notice.tone, dismissNotice)
            }
            if (oauth != null)
                SignInProgress(state.busy, showClientIdHint = connection.clientId.isBlank()) {
                    vm.perform { cancelMcpSignIn(connection.id) }
                }
            when (current) {
                null ->
                    Overview(
                        connection,
                        health,
                        enabledCount,
                        access,
                        accountState,
                        busy,
                        canSignIn,
                        changes,
                        summaries,
                        http,
                        signIn = ::signIn,
                        cancelSignIn = {
                            vm.perform {
                                cancelMcpSignIn(connection.id)
                                notify("Connexion annulée")
                            }
                        },
                        open = ::open,
                    )
                McpSection.Server -> {
                    ServerSection(
                        draft,
                        endpointNotice.takeIf { endpointChanged },
                        !busy,
                        change = ::edit,
                    )
                    if (
                        http &&
                            baseline.allowPrivateNetwork &&
                            draft.url.trim() != baseline.url.trim() &&
                            !draft.allowPrivateNetwork
                    ) {
                        Note("Si la nouvelle adresse est privée, autorisez-la dans Réseau.")
                        TextButton(onClick = { open(McpSection.Network) }) { Text("Réseau") }
                    }
                }
                McpSection.SignIn ->
                    SignInSection(
                        connection,
                        draft,
                        accountState,
                        busy,
                        dirty,
                        canSignIn,
                        endpointNotice.takeIf { endpointChanged },
                        callbackUrl =
                            connection.callbackUrl.ifBlank { mcpCallbackUrl(vm).orEmpty() },
                        change = ::edit,
                        signIn = ::signIn,
                        removeCredentials = {
                            vm.clearMessage()
                            removing = "credentials"
                        },
                    )
                McpSection.Tools ->
                    ToolsSection(
                        connection,
                        draft,
                        enabledCount,
                        busy,
                        canTest,
                        test = ::test,
                        change = ::edit,
                    )
                McpSection.Agents -> AgentsSection(connection, draft, access, enabledCount, ::go)
                McpSection.Network ->
                    SwitchRow(
                        "Autoriser le réseau privé",
                        "Serveurs de confiance seulement",
                        draft.allowPrivateNetwork,
                        enabled = !busy,
                        help =
                            "Permet à ce serveur et à son fournisseur OAuth d’utiliser HTTP ou des adresses internes. À réserver aux services auto-hébergés de confiance.",
                    ) {
                        edit(draft.copy(allowPrivateNetwork = it))
                    }
            }
        }
        if (dirty)
            Surface(
                color = MaterialTheme.colorScheme.surface,
                shadowElevation = 8.dp,
                modifier = Modifier.fillMaxWidth().testTag("mcp-save-bar"),
            ) {
                Row(
                    Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            "● ${changesLabel(changes.size)}",
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = FontWeight.SemiBold,
                        )
                        if (missing.isNotEmpty())
                            Text(
                                "À renseigner : ${missing.joinToString(", ")}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                            )
                    }
                    TextButton(
                        onClick = { reset(connection) },
                        enabled = !state.busy,
                    ) {
                        Text("Annuler")
                    }
                    Button(
                        onClick = ::save,
                        enabled = !state.busy && draft.name.isNotBlank() && missing.isEmpty(),
                    ) {
                        Text("Enregistrer")
                    }
                }
            }
    }

    removing?.let { kind ->
        val deleting = kind == "delete"
        Confirm(
            if (deleting) "Supprimer ${connection.name} ?" else "Retirer les identifiants ?",
            (if (deleting) "Les agents perdent l’accès à ce MCP et leurs sélections sont retirées. "
            else
                "Les jetons et secrets d’environnement enregistrés sont supprimés. Les réglages de la connexion sont conservés. ") +
                if (connection.transport == "http")
                    "Les exécutions actives perdent immédiatement l’accès à ce serveur distant."
                else
                    "Les commandes déjà lancées gardent leur environnement jusqu’à la fin de l’exécution.",
            state.busy,
            state.error,
            { removing = null },
        ) {
            val target = vm.api
            vm.perform {
                if (!isCurrentMcpTarget(target)) return@perform
                if (deleting) {
                    target.deleteMcp(McpIdInput(connection.id))
                    Analytics.track("mcp_server_deleted")
                    if (!isCurrentMcpTarget(target)) return@perform
                    forgetDeletedMcp(target, connection.id)
                    clearMcpSignIn(connection.id)
                    removing = null
                    notify("MCP supprimé")
                    deleted()
                    refreshAfterMcpWrite()
                } else {
                    val removed = target.disconnectMcp(McpIdInput(connection.id))
                    if (!isCurrentMcpTarget(target)) return@perform
                    clearMcpSignIn(connection.id)
                    removing = null
                    if (this.state.value.mcps.none { it.id == connection.id }) return@perform
                    fenceMcpRefresh()
                    // Only advance the draft past our own removal. An intervening edit must
                    // still conflict.
                    val current = editing
                    val revision = removed.revision
                    if (revision != null && revision == current.baseline.revision + 1) {
                        val committed = current.baseline.afterCredentialRemoval(revision)
                        rememberMcpView(target, committed)
                        if (current.draft.changes(current.baseline).isNotEmpty()) {
                            if (revision >= latestSaved.revision) latestSaved = committed
                            editing = McpPageEdit(committed, current.draft.rebased(committed))
                        } else {
                            reset(committed)
                        }
                    }
                    notify("Identifiants retirés")
                    refreshAfterMcpWrite()
                }
            }
        }
    }
    if (discarding)
        AlertDialog(
            onDismissRequest = { discarding = false },
            title = { Text("Abandonner les modifications ?") },
            text = {
                Text(
                    if (changes.size == 1) "La modification non enregistrée de ce MCP sera perdue."
                    else
                        "Les ${changes.size} modifications non enregistrées de ce MCP seront perdues."
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        discarding = false
                        reset(connection)
                        leavingTo?.let(navigate) ?: back()
                    }
                ) {
                    Text("Abandonner")
                }
            },
            dismissButton = {
                TextButton(onClick = { discarding = false }) { Text("Continuer la modification") }
            },
        )
}

@Composable
private fun McpHeader(
    connection: Mcp,
    draft: McpPageDraft,
    health: McpHealth,
    busy: Boolean,
    canSignIn: Boolean,
    canTest: Boolean,
    back: () -> Unit,
    test: () -> Unit,
    available: (Boolean) -> Unit,
    signIn: () -> Unit,
    remove: (String) -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth()) {
        SignalPageHeader(
            connection.name,
            if (connection.transport == "stdio") "S’exécute dans la VM de l’agent"
            else connection.signInLabel(),
            back = back,
            leading = {
                McpMark(
                    draft.name.ifBlank { connection.name },
                    connection.id,
                    32.dp,
                    muted = !connection.enabled,
                )
            },
        ) {
            Box {
                RoundAction("Plus d’actions", CairnIcons.More) { menu = true }
                DropdownMenu(menu, { menu = false }) {
                    if (connection.auth == "oauth")
                        DropdownMenuItem(
                            text = {
                                Text(
                                    if (connection.state == "connected") "Se reconnecter"
                                    else "Se connecter"
                                )
                            },
                            enabled = canSignIn,
                            onClick = {
                                menu = false
                                signIn()
                            },
                        )
                    DropdownMenuItem(
                        text = { Text("Retirer les identifiants") },
                        onClick = {
                            menu = false
                            remove("credentials")
                        },
                    )
                    DropdownMenuItem(
                        text = {
                            Text("Supprimer le MCP", color = MaterialTheme.colorScheme.error)
                        },
                        onClick = {
                            menu = false
                            remove("delete")
                        },
                    )
                }
            }
        }
        FlowRow(
            Modifier.padding(start = 20.dp, end = 20.dp, top = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.testTag("mcp-state")) { ToneChip(health.badge()) }
            connection.checkedAt?.let {
                Text(
                    checkedLabel(it),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            McpAction("Tester", false, canTest, CairnIcons.Retry, test)
            Row(
                Modifier.weight(1f)
                    .heightIn(min = 48.dp)
                    .toggleable(
                        draft.enabled,
                        enabled = !busy,
                        role = Role.Switch,
                        onValueChange = available,
                    )
                    .semantics(mergeDescendants = true) {
                        contentDescription = "Disponible pour les agents"
                    },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.End,
            ) {
                Text("Disponible pour les agents", style = MaterialTheme.typography.labelLarge)
                Spacer(Modifier.width(8.dp))
                Switch(draft.enabled, null, enabled = !busy)
            }
        }
    }
}

@Composable
private fun Overview(
    connection: Mcp,
    health: McpHealth,
    enabledCount: Int,
    access: List<AgentAccess>,
    accountState: String,
    busy: Boolean,
    canSignIn: Boolean,
    changes: List<McpChange>,
    summaries: Map<McpSection, String>,
    http: Boolean,
    signIn: () -> Unit,
    cancelSignIn: () -> Unit,
    open: (McpSection?) -> Unit,
) {
    if (health != McpHealth.CONNECTED) {
        val (container, content) =
            when (health) {
                McpHealth.ERROR -> signal.attentionSoft to signal.attention
                McpHealth.OFF ->
                    MaterialTheme.colorScheme.surfaceVariant to
                        MaterialTheme.colorScheme.onSurfaceVariant
                else -> signal.warningSoft to signal.warning
            }
        Column(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(container)
                .testTag("mcp-status")
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                when (health) {
                    McpHealth.OFF -> DISABLED_MCP
                    McpHealth.SIGN_IN ->
                        oauthSignInReason(
                            connection,
                            "Connectez-vous pour que les agents découvrent et appellent les outils de ${connection.name}.",
                        )
                    McpHealth.UNTESTED -> "Testez la connexion pour découvrir ses outils."
                    McpHealth.CREDENTIALS -> credentialsReason(connection)
                    else -> oauthSignInReason(connection, "La dernière vérification a échoué.")
                },
                style = MaterialTheme.typography.bodyMedium,
                color = content,
            )
            val fix = connectionFix(connection)
            val showManualClientHint =
                http &&
                    health != McpHealth.OFF &&
                    connection.auth == "oauth" &&
                    connection.clientId.isBlank() &&
                    connection.state != "connected" &&
                    fix != McpFix.OAUTH_SETTINGS
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (fix == McpFix.SIGN_IN)
                    McpAction(fix.label, true, canSignIn, CairnIcons.Key, signIn)
                if (
                    connection.state == "needs-auth" &&
                        connection.auth == "oauth" &&
                        (fix == null || fix == McpFix.SIGN_IN)
                )
                    McpAction("Annuler la connexion", false, !busy, onClick = cancelSignIn)
                if (fix != null && fix != McpFix.SIGN_IN && fix.section.availableFor(http))
                    McpAction(fix.label, true, icon = CairnIcons.Key) { open(fix.section) }
                if (showManualClientHint)
                    Explained(
                        "Réglages OAuth",
                        "Si le fournisseur bloque la connexion, saisissez son identifiant client dans Réglages OAuth.",
                    ) {
                        McpAction("Réglages OAuth", false) { open(McpSection.SignIn) }
                    }
            }
        }
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Tile(
            "$enabledCount / ${connection.tools.size}",
            "outils activés",
            Modifier.weight(1f).testTag("mcp-tile-tools"),
        ) {
            open(McpSection.Tools)
        }
        Tile(
            access.size.toString(),
            if (access.size == 1) "agent avec accès" else "agents avec accès",
            Modifier.weight(1f).testTag("mcp-tile-agents"),
        ) {
            open(McpSection.Agents)
        }
    }
    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp)) {
        val endpoint =
            if (connection.transport == "http") connection.url
            else formatMcpCommand(connection.command, connection.args)
        Column(Modifier.padding(horizontal = 16.dp, vertical = 12.dp)) {
            Text(
                if (connection.transport == "http") "URL du serveur"
                else "Commande · s’exécute dans la VM de l’agent",
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Code(endpoint)
            CopyButton(
                if (connection.transport == "http") "Copier l’URL du serveur"
                else "Copier la commande",
                endpoint,
                sensitive = true,
            )
        }
        if (http && connection.transport == "http") {
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            SummaryRow(
                "Connexion",
                listOf(connection.signInLabel(), accountState)
                    .filter { it.isNotBlank() }
                    .joinToString(" · "),
            ) {
                open(McpSection.SignIn)
            }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        SummaryRow(
            "Agents avec accès",
            if (access.isEmpty()) "Aucun agent pour l’instant"
            else access.joinToString(", ") { it.agent.name },
            leading = {
                if (access.isNotEmpty())
                    Row(Modifier.padding(end = 8.dp)) {
                        access.take(4).forEach { entry ->
                            Box(Modifier.padding(end = 2.dp)) {
                                AgentAvatar(entry.agent.name, entry.agent.id, 20.dp)
                            }
                        }
                    }
            },
        ) {
            open(McpSection.Agents)
        }
    }
    val groups =
        listOf(
            "Connexion" to
                if (http) listOf(McpSection.Server, McpSection.SignIn)
                else listOf(McpSection.Server),
            "Accès" to listOf(McpSection.Tools, McpSection.Agents),
        ) + if (http) listOf("Avancé" to listOf(McpSection.Network)) else emptyList()
    groups.forEach { (group, sections) ->
        Eyebrow(group, Modifier.padding(start = 4.dp, top = 8.dp))
        SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp)) {
            sections.forEachIndexed { index, item ->
                if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                SectionLink(
                    item,
                    summaries[item].orEmpty(),
                    changed = changes.any { it.section == item },
                ) {
                    open(item)
                }
            }
        }
    }
}

@Composable
private fun Tile(value: String, label: String, modifier: Modifier, open: () -> Unit) {
    SignalCard(
        modifier,
        onClick = open,
        padding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
    ) {
        Text(value, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.ExtraBold)
        Text(
            label,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun SummaryRow(
    title: String,
    summary: String,
    leading: @Composable () -> Unit = {},
    open: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 56.dp)
            .clickable(onClickLabel = "Ouvrir $title", onClick = open)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                title,
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                leading()
                Text(
                    summary,
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Icon(
            CairnIcons.Right,
            null,
            Modifier.size(18.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun SectionLink(section: McpSection, summary: String, changed: Boolean, open: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 56.dp)
            .clickable(onClickLabel = "Ouvrir ${section.title}", onClick = open)
            .semantics(mergeDescendants = true) {}
            .testTag("mcp-section-${section.name}")
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(section.title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
        if (changed)
            Box(
                Modifier.padding(horizontal = 6.dp)
                    .size(8.dp)
                    .background(signal.warning, RoundedCornerShape(4.dp))
                    .semantics { contentDescription = "Non enregistré" }
            )
        Text(
            summary,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Icon(
            CairnIcons.Right,
            null,
            Modifier.padding(start = 6.dp).size(18.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun ServerSection(
    draft: McpPageDraft,
    /** What saving removes because the endpoint changed; null when nothing. */
    endpointNotice: String?,
    enabled: Boolean,
    change: (McpPageDraft) -> Unit,
) {
    Field("Nom", draft.name, { change(draft.copy(name = limitMcpName(it))) }, enabled = enabled)
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        listOf("http" to "URL distante", "stdio" to "Commande dans la VM de l’agent")
            .forEachIndexed { index, (value, label) ->
                SegmentedButton(
                    selected = draft.transport == value,
                    enabled = enabled,
                    onClick = { change(draft.copy(transport = value)) },
                    shape = SegmentedButtonDefaults.itemShape(index, 2),
                ) {
                    Text(label, maxLines = 2)
                }
            }
    }
    if (draft.transport == "http") {
        Field(
            "Adresse du serveur",
            draft.url,
            { change(draft.copy(url = it)) },
            enabled = enabled,
            keyboardOptions = InputKeyboards.Uri,
        )
        endpointNotice?.let { EndpointNotice(it) }
        return
    }
    endpointNotice?.let { EndpointNotice(it) }

    Field(
        "Commande",
        draft.command,
        { change(draft.copy(command = it)) },
        enabled = enabled,
        keyboardOptions = InputKeyboards.Literal,
        help = "Les commandes s’exécutent dans l’environnement de l’agent.",
    )
    Note(
        "Le test la lance dans le dossier personnel du gestionnaire d’installation, hors de toute VM."
    )
    draft.args.forEachIndexed { index, value ->
        Field(
            "Argument ${index + 1}",
            value,
            { next ->
                change(draft.copy(args = draft.args.toMutableList().also { it[index] = next }))
            },
            3,
            enabled = enabled,
            keyboardOptions = InputKeyboards.Literal,
        )
        TextButton(
            enabled = enabled,
            onClick = {
                change(draft.copy(args = draft.args.filterIndexed { i, _ -> i != index }))
            },
        ) {
            Text("Retirer cet argument")
        }
    }
    TextButton(
        enabled = enabled && draft.args.size < 100,
        onClick = { change(draft.copy(args = draft.args + "")) },
    ) {
        Text("Ajouter un argument")
    }
    Text("Variables d’environnement", style = MaterialTheme.typography.titleSmall)
    draft.env.forEachIndexed { index, row ->
        fun edit(next: McpEnvRow) =
            change(draft.copy(env = draft.env.toMutableList().also { it[index] = next }))
        Field(
            "Nom de la variable ${index + 1}",
            row.key,
            { edit(row.copy(key = it)) },
            enabled = enabled && !row.saved,
            keyboardOptions = InputKeyboards.Literal,
        )
        SecretField(
            when {
                row.needsValue -> "Valeur à renseigner"
                row.saved -> "Valeur (vide = conserver)"
                else -> "Valeur"
            },
            row.value,
            enabled = enabled,
        ) {
            edit(row.copy(value = it, needsValue = false))
        }
        if (row.saved && row.needsValue)
            TextButton(
                enabled = enabled,
                onClick = { edit(row.copy(needsValue = false)) },
            ) {
                Text("Conserver la valeur enregistrée")
            }
        TextButton(
            enabled = enabled,
            onClick = { change(draft.copy(env = draft.env.filterIndexed { i, _ -> i != index })) },
        ) {
            Text("Retirer ${row.key.ifBlank { "la variable ${index + 1}" }}")
        }
    }
    OutlinedButton(
        onClick = { change(draft.copy(env = draft.env + McpEnvRow(""))) },
        enabled = enabled && draft.env.size < 100,
    ) {
        Text("Ajouter une variable")
    }
}

@Composable
private fun EndpointNotice(notice: String) {
    Text(
        notice,
        Modifier.testTag("mcp-endpoint-notice"),
        style = MaterialTheme.typography.bodySmall,
        color = signal.warning,
    )
}

@Composable
private fun SignInSection(
    connection: Mcp,
    draft: McpPageDraft,
    accountState: String,
    busy: Boolean,
    dirty: Boolean,
    canSignIn: Boolean,
    /** What saving removes because the endpoint changed; null when nothing. */
    endpointNotice: String?,
    callbackUrl: String,
    change: (McpPageDraft) -> Unit,
    signIn: () -> Unit,
    removeCredentials: () -> Unit,
) {
    val endpointChanged = endpointNotice != null
    endpointNotice?.let { EndpointNotice(it) }
    Column(Modifier.semantics { contentDescription = "Comment Cairn se connecte" }) {
        listOf(
                Triple(
                    "oauth",
                    "OAuth",
                    "Avec votre compte",
                ),
                Triple("bearer", "Jeton d’API", "Un jeton fourni par le serveur."),
                Triple("none", "Aucune", "Serveurs publics ou du réseau privé."),
            )
            .forEach { (value, title, detail) ->
                AuthChoice(
                    title,
                    detail,
                    draft.auth == value,
                    enabled = !busy,
                    help =
                        "Approuvez l’accès avec votre compte. Les jetons se renouvellent seuls."
                            .takeIf { value == "oauth" },
                ) {
                    change(draft.copy(auth = value))
                }
            }
    }
    if (draft.auth == "bearer") {
        SecretField(
            when {
                draft.tokenNeedsValue -> "Jeton d’API à renseigner"
                connection.hasToken && !endpointChanged -> "Nouveau jeton (vide = conserver)"
                else -> "Jeton d’API"
            },
            draft.token,
            enabled = !busy,
        ) {
            change(draft.copy(token = it, tokenNeedsValue = false))
        }
        if (draft.tokenNeedsValue && connection.hasToken && !endpointChanged)
            TextButton(enabled = !busy, onClick = { change(draft.copy(tokenNeedsValue = false)) }) {
                Text("Conserver le jeton enregistré")
            }
    }
    if (draft.auth == "oauth") {
        SignalCard(Modifier.fillMaxWidth()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Compte", style = MaterialTheme.typography.titleSmall)
                    Text(
                        if (connection.auth == "oauth") accountState
                        else "Enregistrez, puis connectez-vous.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                McpAction(
                    if (connection.state == "connected") "Se reconnecter" else "Se connecter",
                    connection.state != "connected",
                    canSignIn && connection.auth == "oauth",
                    CairnIcons.Key,
                    signIn,
                )
            }
            if (dirty) Note("Enregistrez d’abord vos modifications.")
        }
        val slackEndpoint = isSlackMcpEndpoint(draft.url)
        val scopesHint =
            if (slackEndpoint) "identifiant et scopes Slack requis"
            else "automatiques si pris en charge"
        Text("Client OAuth et scopes · $scopesHint", style = MaterialTheme.typography.titleSmall)
        McpOAuthFields(
            slackEndpoint = slackEndpoint,
            clientId = draft.clientId,
            changeClientId = { change(draft.copy(clientId = it)) },
            scopes = draft.scopes,
            changeScopes = { change(draft.copy(scopes = it)) },
            callbackUrl = callbackUrl,
            enabled = !busy,
        ) {
            SecretField(
                when {
                    draft.clientSecretNeedsValue -> "Secret client OAuth à renseigner"
                    connection.hasClientSecret && !endpointChanged ->
                        "Nouveau secret (vide = conserver)"
                    else -> "Secret du client (facultatif)"
                },
                draft.clientSecret,
                enabled = !busy,
            ) {
                change(draft.copy(clientSecret = it, clientSecretNeedsValue = false))
            }
            if (draft.clientSecretNeedsValue && connection.hasClientSecret && !endpointChanged)
                TextButton(
                    enabled = !busy,
                    onClick = { change(draft.copy(clientSecretNeedsValue = false)) },
                ) {
                    Text("Conserver le secret enregistré")
                }
        }
    }
    Column(
        Modifier.fillMaxWidth()
            .border(1.dp, MaterialTheme.colorScheme.outlineVariant, RoundedCornerShape(14.dp))
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Explained(
            "Retirer les identifiants",
            "Les jetons et secrets enregistrés restent chiffrés sur cette installation.",
        ) {
            Box(Modifier.weight(1f, fill = false)) {
                McpAction(
                    "Retirer les identifiants",
                    false,
                    !busy,
                    CairnIcons.Key,
                    removeCredentials,
                )
            }
        }
    }
}

@Composable
internal fun McpOAuthFields(
    slackEndpoint: Boolean,
    clientId: String,
    changeClientId: (String) -> Unit,
    scopes: String,
    changeScopes: (String) -> Unit,
    callbackUrl: String?,
    enabled: Boolean,
    secretField: @Composable () -> Unit,
) {
    Field(
        if (slackEndpoint) "Identifiant du client Slack (requis)"
        else "Identifiant du client (facultatif)",
        clientId,
        changeClientId,
        enabled = enabled,
        keyboardOptions = InputKeyboards.Literal,
        help =
            "Si le fournisseur refuse le client automatique, saisissez l’identifiant qu’il vous a fourni."
                .takeUnless { slackEndpoint },
    )
    if (slackEndpoint) Note("Utilisez une app Slack qui autorise le MCP et PKCE.")
    secretField()
    Field(
        "Scopes approuvés, séparés par des espaces",
        scopes,
        changeScopes,
        enabled = enabled,
        keyboardOptions = InputKeyboards.Literal,
    )
    if (!callbackUrl.isNullOrBlank()) {
        Text("Adresse de retour", style = MaterialTheme.typography.labelLarge)
        Code(callbackUrl)
        CopyButton("Copier l’adresse de retour", callbackUrl)
    }
}

private enum class ToolFilter(val label: String) {
    All("Tous"),
    On("Activés"),
    Off("Désactivés"),
}

@Composable
private fun ToolsSection(
    connection: Mcp,
    draft: McpPageDraft,
    enabledCount: Int,
    busy: Boolean,
    canTest: Boolean,
    test: () -> Unit,
    change: (McpPageDraft) -> Unit,
) {
    var query by
        rememberSaveable(saver = jsonStateSaver(String.serializer())) { mutableStateOf("") }
    var filter by rememberSaveable { mutableStateOf(ToolFilter.All) }
    var effect by rememberSaveable { mutableStateOf<ToolEffect?>(null) }
    val tools = connection.tools
    Explained(
        "Outils activés",
        "Les agents ayant accès à ${connection.name} ne peuvent appeler que les outils activés. Vous pouvez restreindre davantage par agent.",
    ) {
        Text(
            "$enabledCount sur ${tools.size} activés",
            Modifier.weight(1f, fill = false),
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    Column(Modifier.semantics { contentDescription = "Accès aux outils" }) {
        AuthChoice(
            "Tous les outils, y compris les nouveaux",
            "Disponibles dès leur ajout par le serveur",
            draft.enabledTools == null,
            enabled = !busy,
        ) {
            // Choosing the current policy again keeps the tools picked so far.
            if (draft.enabledTools != null) change(draft.withPolicy(true, tools))
        }
        AuthChoice(
            "Seulement ceux que je choisis",
            "Les nouveaux restent désactivés",
            draft.enabledTools != null,
            enabled = !busy,
        ) {
            if (draft.enabledTools == null) change(draft.withPolicy(false, tools))
        }
    }
    val picked = draft.enabledTools
    val canToggle = picked != null || tools.size <= MAX_PICKED_TOOLS
    if (!canToggle)
        Note(
            "Choisissez « Seulement ceux que je choisis » pour sélectionner jusqu’à $MAX_PICKED_TOOLS outils."
        )
    if (picked != null && (picked.size > MAX_PICKED_TOOLS || tools.size > MAX_PICKED_TOOLS)) {
        val over = picked.size > MAX_PICKED_TOOLS
        Explained(
            "Limite d’outils",
            "${picked.size} sur $MAX_PICKED_TOOLS outils au plus. Pour en donner davantage aux agents, choisissez « Tous les outils, y compris les nouveaux ».",
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(
                    if (over) signal.attentionSoft else MaterialTheme.colorScheme.secondaryContainer
                )
                .testTag("mcp-tool-limit")
                .padding(start = 14.dp),
        ) {
            Text(
                "${picked.size} sur $MAX_PICKED_TOOLS outils au plus",
                Modifier.weight(1f, fill = false).padding(vertical = 14.dp),
                style = MaterialTheme.typography.bodySmall,
                color =
                    if (over) signal.attention else MaterialTheme.colorScheme.onSecondaryContainer,
            )
        }
    }
    if (tools.isEmpty()) {
        Column(
            Modifier.fillMaxWidth()
                .border(1.dp, MaterialTheme.colorScheme.outlineVariant, RoundedCornerShape(14.dp))
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text("Aucun outil pour l’instant. Testez la connexion pour les découvrir.")
            McpAction("Tester", false, canTest, CairnIcons.Retry, test)
        }
        return
    }

    SearchField("Rechercher parmi ${plural(tools.size, "outil")}", query) { query = it }
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        ToolFilter.entries.forEach { entry ->
            SignalChip(
                entry.label,
                filter == entry,
                when (entry) {
                    ToolFilter.All -> null
                    ToolFilter.On -> enabledCount
                    ToolFilter.Off -> tools.size - enabledCount
                },
            ) {
                filter = entry
            }
        }
    }
    if (effect != null || tools.any { toolEffect(it) != null })
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SignalChip("Tout effet", effect == null) { effect = null }
            ToolEffect.entries.forEach { entry ->
                SignalChip(entry.label, effect == entry) { effect = entry }
            }
        }
    val text = query.trim().lowercase()
    val shown = tools.filter { tool ->
        val on = toolEnabled(draft.enabledTools, tool.name)
        when {
            filter == ToolFilter.On && !on -> false
            filter == ToolFilter.Off && on -> false
            effect != null && toolEffect(tool) != effect -> false
            else ->
                text.isEmpty() ||
                    "${tool.name} ${tool.title.orEmpty()} ${tool.description.orEmpty()}"
                        .lowercase()
                        .contains(text)
        }
    }
    if (shown.isEmpty()) {
        Note("Aucun outil ne correspond.")
        return
    }
    val catalogueGroups = groupTools(tools)
    val grouped = catalogueGroups.size > 1
    val visible = shown.map { it.name }.toSet()
    val groups = catalogueGroups.mapNotNull { group ->
        val matching = group.tools.filter { it.name in visible }
        if (matching.isEmpty()) null else group to matching
    }
    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp)) {
        // The internal key tells a family literally named « Autres » from the leftover group.
        groups.forEachIndexed { index, (group, matching) ->
            key("${group.key}:${group.label}") {
                if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                var open by rememberSaveable { mutableStateOf(true) }
                val names = matching.map { it.name }
                val filtered = names.size != group.tools.size
                if (grouped) {
                    val on = names.count { toolEnabled(draft.enabledTools, it) }
                    Row(
                        Modifier.fillMaxWidth()
                            .background(MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.5f))
                            .clickable(onClickLabel = if (open) "Replier" else "Déplier") {
                                open = !open
                            }
                            .padding(horizontal = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        TriStateCheckbox(
                            when (on) {
                                names.size -> ToggleableState.On
                                0 -> ToggleableState.Off
                                else -> ToggleableState.Indeterminate
                            },
                            onClick = { change(draft.withTools(names, on < names.size, tools)) },
                            Modifier.semantics {
                                contentDescription =
                                    if (filtered) "Outils correspondants dans ${group.label}"
                                    else "Tous les outils ${group.label}"
                            },
                            enabled = !busy && canToggle,
                        )
                        Text(
                            group.label,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.Bold,
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            if (filtered) "$on sur ${names.size} affichés"
                            else "$on sur ${names.size}",
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Icon(
                            if (open) CairnIcons.Up else CairnIcons.Down,
                            null,
                            Modifier.padding(end = 10.dp).size(16.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                if (open || !grouped)
                    matching.forEach { tool ->
                        ToolRow(
                            tool,
                            toolEnabled(draft.enabledTools, tool.name),
                            !busy && canToggle,
                        ) { on ->
                            change(draft.withTools(listOf(tool.name), on, tools))
                        }
                    }
            }
        }
    }
}

@Composable
private fun ToolRow(tool: McpTool, on: Boolean, enabled: Boolean, toggle: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .toggleable(on, enabled = enabled, role = Role.Checkbox, onValueChange = toggle)
            .testTag("mcp-tool-${tool.name}")
            .padding(horizontal = 12.dp, vertical = 8.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Checkbox(on, null, enabled = enabled)
        Spacer(Modifier.width(8.dp))
        Column(Modifier.weight(1f).padding(top = 2.dp)) {
            Text(
                tool.title ?: tool.name,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
            )
            if (tool.title != null)
                Text(
                    tool.name,
                    style = MaterialTheme.typography.labelSmall,
                    fontFamily = FontFamily.Monospace,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            Text(
                tool.description?.ifBlank { null } ?: "Aucune description fournie.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        toolEffect(tool)?.let { effect ->
            Spacer(Modifier.width(8.dp))
            val (container, content) =
                when (effect) {
                    ToolEffect.READ -> signal.success.copy(alpha = 0.14f) to signal.success
                    ToolEffect.WRITE -> signal.warningSoft to signal.warning
                    ToolEffect.DESTRUCTIVE -> signal.attentionSoft to signal.attention
                }
            Pill(effect.label, container, content)
        }
    }
}

private const val DISABLED_MCP =
    "Désactivé : les agents ne peuvent plus l’appeler. Leurs sélections sont conservées."

@Composable
private fun AgentsSection(
    connection: Mcp,
    draft: McpPageDraft,
    access: List<AgentAccess>,
    enabledCount: Int,
    navigate: (String) -> Unit,
) {
    if (!connection.enabled || !draft.enabled) InfoBox(DISABLED_MCP)
    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp)) {
        if (access.isEmpty())
            Text(
                "Aucun agent ne peut encore utiliser ce MCP.",
                Modifier.padding(16.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        access.forEachIndexed { index, entry ->
            if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Row(
                Modifier.fillMaxWidth()
                    .testTag("mcp-agent-${entry.agent.id}")
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                AgentAvatar(entry.agent.name, entry.agent.id, 32.dp)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        entry.agent.name,
                        style = MaterialTheme.typography.bodyLarge,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        when {
                            entry.fixed -> "Toutes les connexions et tous les outils activés"
                            entry.tools == null ->
                                if (enabledCount == 1) "L’outil activé"
                                else "Les $enabledCount outils activés"
                            else -> "${entry.tools.size} sur ${plural(enabledCount, "outil")}"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (entry.fixed)
                    Pill(
                        "Toujours",
                        MaterialTheme.colorScheme.surfaceVariant,
                        MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                else
                    TextButton(
                        onClick = { navigate(agentRoute(entry.agent.id, AgentSection.Mcp)) },
                        modifier =
                            Modifier.semantics {
                                contentDescription = "Modifier l’accès de ${entry.agent.name}"
                            },
                    ) {
                        Text("Modifier l’accès ›")
                    }
            }
        }
    }
    Explained(
        "Agents",
        "Donnez l’accès à un autre agent depuis sa page, dans MCP & outils.",
    ) {
        TextButton(onClick = { navigate("agents") }) { Text("Agents") }
    }
}

/** The route of an agent's page, opened on [section]. */
internal fun agentRoute(id: String, section: AgentSection? = null) =
    "agents/${segment(id)}?section=${section?.name.orEmpty()}"
