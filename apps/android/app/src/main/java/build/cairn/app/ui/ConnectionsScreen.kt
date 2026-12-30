package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.AccountInput
import build.cairn.contracts.ListAccountsInput
import build.cairn.contracts.ListPluginPackagesInput
import build.cairn.contracts.OrderAccountsInput
import build.cairn.contracts.OrderAccountsOutput
import build.cairn.contracts.RefreshAccountsOutput
import build.cairn.contracts.installPluginPackage
import build.cairn.contracts.listCodingAgentAccounts
import build.cairn.contracts.listPluginPackages
import build.cairn.contracts.orderCodingAgentAccounts
import build.cairn.contracts.reconnectCodingAgentAccount
import build.cairn.contracts.refreshCodingAgentAccounts
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** What the page is narrowed to. */
enum class ConnectionKind(internal val label: String) {
    All("Tout"),
    Accounts("Comptes IA"),
    Services("Services"),
    Mcp("MCP");

    internal fun shows(kind: ConnectionKind) = this == All || this == kind

    internal companion object {
        fun of(name: String?) = entries.find { it.name.equals(name, ignoreCase = true) } ?: All
    }
}

/** The page narrowed to [kind]. */
internal fun connectionsRoute(kind: ConnectionKind) = "connections?kind=${kind.name}"

/** An account no run can use until its owner signs in. */
internal fun Account.needsOwner() = state != "ready" || status == "signIn" || status == "reconnect"

/**
 * Coding agents in use that have no account to run on, when no listed account already asks to be
 * signed in: a paused account to resume, or none at all.
 */
internal fun waitingProviders(view: AccountsView?, used: Set<String>): Map<String, Account?> =
    ConnectionSummary(used, view)
        .missing
        .filter { provider ->
            view?.accounts.orEmpty().none { it.provider == provider && it.needsOwner() }
        }
        .associateWith { provider ->
            view?.accounts.orEmpty().find { it.provider == provider && !it.enabled }
        }

/** Coding agents a conversation stopped on for want of an account. */
internal fun awaitedProviders(chats: List<Chat>): Set<String> =
    chats
        .filter { it.status == "running" || it.status == "queued" }
        .mapNotNull { it.accountRequired ?: it.execution?.accountRequired }
        .toSet()

/** A plugin that failed, waits for a review, or holds access requests. */
internal fun PluginSummary.needsOwner() =
    requests > 0 || badge.tone == PluginTone.ATTENTION || badge.tone == PluginTone.WARNING

/** The accounts of one coding agent, in the order its runs try them when it has one. */
internal fun orderedAccounts(agent: CodingAgent, accounts: List<Account>): List<Account> {
    val mine = accounts.filter { it.provider == agent.provider }
    return if (agent.ordered)
        mine.sortedWith(compareBy({ it.priority ?: Int.MAX_VALUE }, { it.createdAt ?: 0L }))
    else mine
}

/** [ids] with [moved] taking the place of [neighbour]; the rows between them may be hidden. */
internal fun reordered(ids: List<String>, moved: String, neighbour: String): List<String> {
    val target = ids.indexOf(neighbour)
    if (target < 0 || moved !in ids) return ids
    return (ids - moved).toMutableList().apply { add(target, moved) }
}

/**
 * Everything the agents are connected to: coding-agent accounts, plugins and MCP servers. What
 * waits for the owner comes first with its action. Owner only.
 */
@Composable
fun ConnectionsScreen(
    vm: CairnViewModel,
    state: Workspace,
    start: ConnectionKind = ConnectionKind.All,
    back: () -> Unit = {},
    openChat: (String) -> Unit = {},
    navigate: (String) -> Unit = {},
) {
    var kind by rememberSaveable { mutableStateOf(start) }
    val scope = "${state.origin}|${state.installation?.id}|${state.session.account?.id}"
    // A pasted address may hold a token: the query never enters saved instance state.
    var query by rememberInMemory("mcp-list-query-$scope") { "" }
    var searching by rememberSaveable { mutableStateOf(false) }
    val text = query.trim().lowercase()

    // Accounts.
    var view by remember { mutableStateOf<AccountsView?>(null) }
    var accountsFailed by remember { mutableStateOf(false) }
    var opened by rememberSaveable { mutableStateOf<String?>(null) }
    var adding by remember { mutableStateOf<String?>(null) }
    var addingAccount by remember { mutableStateOf(false) }
    var replacing by remember { mutableStateOf<Account?>(null) }
    fun show(next: AccountsView) {
        val previous = view?.signIn
        if (previous?.state == "pending" && next.signIn?.state == "complete") {
            vm.notify(
                "${next.accounts.find { it.id == next.signIn.accountId }?.name ?: "Compte"} connecté"
            )
            addingAccount = false
            adding = null
            replacing = null
        }
        view = next
        accountsFailed = false
    }
    suspend fun loadAccounts() {
        val next = vm.api.listCodingAgentAccounts(ListAccountsInput())
        // The sheets are separate windows: their state changes on the main thread only.
        withContext(Dispatchers.Main) { show(next) }
    }
    fun reconnect(account: Account) {
        vm.clearMessage()
        if (replacesKey(account)) {
            replacing = account
            adding = account.provider
        } else
            vm.perform {
                api.reconnectCodingAgentAccount(AccountInput(account.id)).requireConnection()
                loadAccounts()
            }
    }
    fun checkUsage() {
        if (state.busy || view == null) return
        vm.perform {
            val next =
                when (val result = api.refreshCodingAgentAccounts(ListAccountsInput())) {
                    is RefreshAccountsOutput.A -> result.overview
                    is RefreshAccountsOutput.B -> error(result.message)
                }
            withContext(Dispatchers.Main) { show(next) }
        }
    }
    fun reorder(provider: String, ids: List<String>) = vm.perform {
        val next =
            when (
                val result =
                    api.orderCodingAgentAccounts(OrderAccountsInput(provider = provider, ids = ids))
            ) {
                is OrderAccountsOutput.A -> result.overview
                is OrderAccountsOutput.B -> error(result.message)
            }
        withContext(Dispatchers.Main) { show(next) }
    }
    /** What the page does not show stays quiet, except a session that ended. */
    fun report(error: Exception, of: ConnectionKind) {
        if (error is CancellationException) throw error
        if (kind.shows(of) || (error is ApiException && error.status == 401)) vm.report(error)
    }
    Poll("accounts", if (view?.signIn?.state == "pending") 1500 else 4000) {
        try {
            loadAccounts()
        } catch (e: Exception) {
            // A read stopped with the page is no failure: reporting rethrows it first.
            report(e, ConnectionKind.Accounts)
            accountsFailed = true
        }
    }

    // Services.
    var catalog by remember { mutableStateOf<PluginCatalog?>(null) }
    var catalogFailed by remember { mutableStateOf(false) }
    val display =
        pluginAgentDisplay(
            vm,
            state,
            kind.shows(ConnectionKind.Services) &&
                catalog?.connections.orEmpty().any { connection ->
                    catalog?.packages.orEmpty().any {
                        it.id == connection.pluginId && it.manifest?.agentAccess != null
                    }
                },
        )
    Poll("plugins", 10_000) {
        try {
            catalog = vm.api.listPluginPackages(ListPluginPackagesInput())
            catalogFailed = false
        } catch (e: Exception) {
            report(e, ConnectionKind.Services)
            catalogFailed = true
        }
    }
    val context = LocalContext.current
    val install =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { folder ->
            if (folder != null)
                vm.perform {
                    val version = api.installPluginPackage(readPluginPackage(context, folder))
                    catalog = api.listPluginPackages(ListPluginPackagesInput())
                    notify(
                        "${version.manifest?.name ?: version.version} installé · examinez-le avant activation"
                    )
                }
        }

    // MCP servers.
    val servers = rememberMcpList(vm, state, scope, navigate) { report(it, ConnectionKind.Mcp) }

    var choosing by rememberSaveable { mutableStateOf(false) }
    fun addAccount(provider: String?) {
        vm.clearMessage()
        // The sign-in goes on where its account will show, and reopens there after a rotation.
        if (!kind.shows(ConnectionKind.Accounts)) kind = ConnectionKind.Accounts
        if (provider == null) addingAccount = true else adding = provider
    }
    fun add() =
        when (kind) {
            ConnectionKind.Accounts -> addAccount(null)
            ConnectionKind.Mcp -> servers.add()
            else -> {
                vm.clearMessage()
                choosing = true
            }
        }

    // A conversation may run on another coding agent than its agent's own.
    val chats = LocalFilSnapshot.current?.state?.chats
    val awaited = remember(chats) { awaitedProviders(chats.orEmpty()) }

    val accounts = view?.accounts.orEmpty()
    val account = accounts.find { it.id == opened }
    val scroll = rememberScrollState()
    val moves = rememberCoroutineScope()
    if (account != null) {
        BackHandler { opened = null }
        // Another account is another page, read from its top.
        key(account.id) {
            AccountPage(
                vm,
                state,
                account,
                accounts.filter { it.provider == account.provider && it.id != account.id },
                openChat,
                openAccount = { opened = it },
                reconnect = { reconnect(account) },
                checkUsage = ::checkUsage,
                changed = { loadAccounts() },
                back = { opened = null },
            )
        }
    } else
        SignalPage(
            "Connexions",
            back,
            Modifier.testTag("connections"),
            action = {
                Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    RoundAction(
                        if (searching) "Fermer la recherche" else "Rechercher",
                        if (searching) CairnIcons.Close else CairnIcons.Search,
                    ) {
                        searching = !searching
                        if (!searching) query = ""
                    }
                    RoundAction(
                        when (kind) {
                            ConnectionKind.Accounts -> "Ajouter un compte"
                            ConnectionKind.Mcp -> "Ajouter un MCP"
                            else -> "Ajouter une connexion"
                        },
                        CairnIcons.Plus,
                        container = signal.ink,
                        content = signal.onInk,
                        outlined = false,
                        enabled = !state.busy,
                        onClick = ::add,
                    )
                }
            },
            scroll = scroll,
            pinned = {
                if (searching || query.isNotEmpty())
                    PinnedSearch("Rechercher un nom, une URL ou un outil", query) { query = it }
                KindChips(
                    kind,
                    mapOf(
                        ConnectionKind.Accounts to view?.accounts?.size,
                        ConnectionKind.Services to catalog?.packages?.size,
                        ConnectionKind.Mcp to state.mcps.size.takeIf { servers.loaded },
                    ),
                ) {
                    kind = it
                    // What waits for the owner comes first in every kind.
                    moves.launch { scroll.scrollTo(0) }
                }
            },
        ) {
            if (kind.shows(ConnectionKind.Mcp)) servers.SignInState(state)

            val listedAccounts =
                accounts
                    .filter { kind.shows(ConnectionKind.Accounts) && it.matches(text) }
                    .partition { it.needsOwner() }
            val waiting =
                waitingProviders(view, usedProviders(state.agents) + awaited).filter {
                    (provider, account) ->
                    kind.shows(ConnectionKind.Accounts) &&
                        (providerLabel(provider).lowercase().contains(text) ||
                            account?.matches(text) == true)
                }
            val services =
                catalog
                    ?.packages
                    .orEmpty()
                    .filter { kind.shows(ConnectionKind.Services) && it.matches(text) }
                    .map { it to it.summary(catalog?.connections.orEmpty(), display) }
                    .partition { it.second.needsOwner() }
            val mcps =
                state.mcps
                    .filter { kind.shows(ConnectionKind.Mcp) && it.matches(text) }
                    .partition(::needsAttention)
            val paused = waiting.values.mapNotNull { it?.id }.toSet()
            val attention =
                listedAccounts.first.size + waiting.size + services.first.size + mcps.first.size

            if (attention > 0) {
                SignalSection("À voir", attention)
                Column(Modifier.testTag("connections-attention")) {
                    var shown = 0
                    @Composable
                    fun divide() {
                        if (shown++ > 0) RowDivider()
                    }
                    waiting.forEach { (provider, account) ->
                        divide()
                        WaitingRow(
                            provider,
                            account,
                            state.busy,
                            connect = { addAccount(provider) },
                            open = { opened = it },
                        )
                    }
                    listedAccounts.first.forEach { account ->
                        divide()
                        AccountRow(account, open = { opened = account.id }) {
                            SignalButton(
                                reconnectLabel(account, short = true),
                                height = 40.dp,
                                enabled = !state.busy && account.activeChatIds.isEmpty(),
                            ) {
                                reconnect(account)
                            }
                        }
                    }
                    services.first.forEach { (entry, summary) ->
                        divide()
                        PluginRow(entry, summary, navigate)
                    }
                    if (mcps.first.isNotEmpty())
                        Column(Modifier.testTag("mcps-Attention")) {
                            mcps.first.forEach { item ->
                                divide()
                                servers.AttentionRow(item, state)
                            }
                        }
                }
            }

            if (kind.shows(ConnectionKind.Accounts))
                AccountsSection(
                    accounts,
                    listedAccounts.second.filter { it.id !in paused },
                    known = view != null,
                    failed = accountsFailed,
                    filtered = text.isNotEmpty(),
                    busy = state.busy,
                    checkUsage = ::checkUsage,
                    add = { addAccount(null) },
                    reorder = ::reorder,
                    open = { opened = it },
                )
            if (kind.shows(ConnectionKind.Services))
                Resources(
                    "Services",
                    services.second,
                    known = catalog != null,
                    failed = catalogFailed,
                    empty =
                        "Aucun service installé.".takeIf { catalog?.packages?.isEmpty() == true },
                ) { (entry, summary) ->
                    PluginRow(entry, summary, navigate)
                }
            if (kind.shows(ConnectionKind.Mcp)) {
                val (on, off) = mcps.second.partition { it.enabled }
                if (state.mcps.isEmpty() && servers.loaded) {
                    if (text.isEmpty()) FirstMcp(servers::add)
                } else
                    Resources(
                        "MCP",
                        on,
                        known = servers.loaded,
                        failed = servers.failed,
                        modifier = Modifier.testTag("mcps-Connected"),
                    ) {
                        McpRow(it, state.agents) { servers.open(it) }
                    }
                if (off.isNotEmpty())
                    Resources(
                        "MCP désactivés",
                        off,
                        known = true,
                        failed = false,
                        modifier = Modifier.testTag("mcps-Off"),
                    ) {
                        McpRow(it, state.agents) { servers.open(it) }
                    }
            }
            val found =
                attention + listedAccounts.second.size + services.second.size + mcps.second.size
            // What was not read may match: its section says so instead.
            val read =
                (view != null || !kind.shows(ConnectionKind.Accounts)) &&
                    (catalog != null || !kind.shows(ConnectionKind.Services)) &&
                    (servers.loaded || !kind.shows(ConnectionKind.Mcp))
            if (text.isNotEmpty() && found == 0 && read)
                Empty("Aucune connexion ne correspond", "Modifiez la recherche.")
        }

    if (choosing)
        AddConnectionSheet(
            catalog,
            addMcp = {
                choosing = false
                servers.add()
            },
            addAccount = {
                choosing = false
                addAccount(it)
            },
            openPlugin = {
                choosing = false
                navigate("plugins/${segment(it)}")
            },
            install = {
                choosing = false
                install.launch(null)
            },
            failed = catalogFailed,
            close = { choosing = false },
        )
    servers.Sheet(state)
    // A sign-in that is still pending or failed reopens its sheet, including after a restart. One
    // started elsewhere waits until accounts show and no other form is open: closing it cancels it.
    val flow = view?.signIn?.takeIf { it.state == "pending" || it.state == "failed" }
    val resumes =
        flow != null && kind.shows(ConnectionKind.Accounts) && !choosing && !servers.sheetOpen
    if (addingAccount || adding != null || resumes)
        AccountSignInSheet(
            vm,
            state,
            flow,
            adding,
            account = replacing,
            changed = { loadAccounts() },
        ) {
            addingAccount = false
            adding = null
            replacing = null
        }
}

private fun Account.matches(text: String) =
    text.isEmpty() ||
        listOfNotNull(name, email, modelProviderName, providerLabel(provider)).any {
            it.lowercase().contains(text)
        }

private fun PluginEntry.matches(text: String) =
    text.isEmpty() ||
        listOfNotNull(id, name, manifest?.description).any { it.lowercase().contains(text) }

private fun Mcp.matches(text: String) =
    text.isEmpty() ||
        (listOf(name, url, command) + args + tools.map { it.name }).any {
            it.lowercase().contains(text)
        }

@Composable
private fun KindChips(
    selected: ConnectionKind,
    counts: Map<ConnectionKind, Int?>,
    select: (ConnectionKind) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .testTag("connection-kinds")
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 20.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        ConnectionKind.entries.forEach { kind ->
            val count =
                if (kind != ConnectionKind.All) counts[kind]
                else counts.values.takeIf { null !in it }?.sumOf { it ?: 0 }
            SignalChip(kind.label, selected == kind, count) { select(kind) }
        }
    }
}

/** One kind of connection: its rows, what stands for them until they are read, or none. */
@Composable
private fun <T> Resources(
    title: String,
    rows: List<T>,
    known: Boolean,
    failed: Boolean,
    modifier: Modifier = Modifier,
    empty: String? = null,
    row: @Composable (T) -> Unit,
) {
    if (known && rows.isEmpty() && empty == null) return
    Column(modifier) {
        SignalSection(title, rows.size.takeIf { known && it > 0 })
        if (!known) Unread(failed) else if (rows.isEmpty()) Note(empty.orEmpty())
        rows.forEachIndexed { index, item ->
            if (index > 0) RowDivider()
            row(item)
        }
    }
}

@Composable
private fun Unread(failed: Boolean) {
    if (failed) Note("Indisponible pour l’instant.")
    else LinearProgressIndicator(Modifier.fillMaxWidth())
}

@Composable
private fun AccountsSection(
    /** Every account: a hidden one keeps its place when others move. */
    all: List<Account>,
    shown: List<Account>,
    known: Boolean,
    failed: Boolean,
    filtered: Boolean,
    busy: Boolean,
    checkUsage: () -> Unit,
    add: () -> Unit,
    reorder: (String, List<String>) -> Unit,
    open: (String) -> Unit,
) {
    if (known && shown.isEmpty() && (all.isNotEmpty() || filtered)) return
    fun canReorder(agent: CodingAgent) =
        agent.ordered && !filtered && orderedAccounts(agent, shown).size > 1
    val prioritized = codingAgents.filter(::canReorder).map { providerLabel(it.provider) }
    Column(Modifier.testTag("connections-accounts")) {
        SignalSection(
            "Comptes IA",
            shown.size.takeIf { known && it > 0 },
            action = "Vérifier l’usage".takeIf { shown.isNotEmpty() },
            help =
                prioritized
                    .takeIf { it.isNotEmpty() }
                    ?.let {
                        "${it.joinToString(", ")} : un modèle proposé par plusieurs comptes passe par le premier disponible, de haut en bas."
                    },
            onAction = checkUsage,
        )
        if (!known) {
            Unread(failed)
            return@Column
        }
        if (all.isEmpty()) {
            Note(
                "Vos agents travaillent avec vos comptes Claude, Codex, OpenCode, Antigravity ou ACP."
            )
            SignalButton(
                "Ajouter votre premier compte",
                Modifier.padding(top = 8.dp),
                icon = CairnIcons.Plus,
                enabled = !busy,
                onClick = add,
            )
        }
        var rows = 0
        codingAgents.forEach { agent ->
            val everyId = orderedAccounts(agent, all).map { it.id }
            val mine = orderedAccounts(agent, shown)
            val movable = canReorder(agent)
            mine.forEachIndexed { index, account ->
                if (rows++ > 0) RowDivider()
                AccountRow(account, open = { open(account.id) }) {
                    if (!movable) RowEnd(null)
                    else
                        Reorder(
                            account.name,
                            busy,
                            up = mine.getOrNull(index - 1)?.id,
                            down = mine.getOrNull(index + 1)?.id,
                        ) { neighbour ->
                            reorder(agent.provider, reordered(everyId, account.id, neighbour))
                        }
                }
            }
        }
    }
}

@Composable
private fun Reorder(
    name: String,
    busy: Boolean,
    up: String?,
    down: String?,
    move: (String) -> Unit,
) {
    Row {
        IconButton(onClick = { up?.let(move) }, enabled = !busy && up != null) {
            Icon(CairnIcons.Up, "Monter $name", Modifier.size(18.dp))
        }
        IconButton(onClick = { down?.let(move) }, enabled = !busy && down != null) {
            Icon(CairnIcons.Bottom, "Descendre $name", Modifier.size(18.dp))
        }
    }
}

/** A coding agent in use has no account to run on: one to resume, or none. */
@Composable
private fun WaitingRow(
    provider: String,
    paused: Account?,
    busy: Boolean,
    connect: () -> Unit,
    open: (String) -> Unit,
) {
    val act = { if (paused != null) open(paused.id) else connect() }
    SignalRow(
        paused?.name ?: providerLabel(provider),
        if (paused != null) "En pause · vos agents en ont besoin"
        else "Vos agents ont besoin d’un compte",
        leading = { ProviderBrand(provider, 40.dp) },
        subtitleColor = signal.warning,
        trailing = {
            // The row says it all and does the same.
            SignalButton(
                if (paused != null) "Voir" else "Connecter",
                Modifier.clearAndSetSemantics {},
                height = 40.dp,
                enabled = !busy,
                onClick = act,
            )
        },
        onClick = { if (paused != null || !busy) act() },
    )
}

/** Where a plugin stands: requests to answer, else its status and what it takes or holds. */
internal fun pluginSummary(summary: PluginSummary): String =
    if (summary.requests > 0) "${plural(summary.requests, "demande")} d’accès"
    else "${summary.badge.label} · ${effortLabel(summary.effort) ?: summary.meta}"

@Composable
private fun PluginRow(entry: PluginEntry, summary: PluginSummary, navigate: (String) -> Unit) {
    val waits = summary.needsOwner()
    SignalRow(
        entry.name,
        pluginSummary(summary),
        Modifier.testTag("plugin-${entry.id}"),
        leading = { PluginMark(entry.id, 40.dp, entry.manifest?.brand) },
        subtitleColor = if (waits) signal.warning else MaterialTheme.colorScheme.onSurfaceVariant,
        trailing = {
            RowEnd(summary.requests.toString().takeIf { summary.requests > 0 })
        },
    ) {
        navigate("plugins/${segment(entry.id)}")
    }
}

/** One account: how much is left on it, and what runs there. */
@Composable
internal fun AccountRow(
    account: Account,
    open: () -> Unit,
    trailing: @Composable () -> Unit = { RowEnd(null) },
) {
    val low = account.status == "low" || account.needsOwner()
    val summary = accountSummary(account)
    SignalRow(
        account.name,
        summary,
        Modifier.testTag("account-${account.id}").semantics {
            // Replaces the texts of the row: the mark alone names the coding agent on screen.
            contentDescription = "${account.name}, ${providerLabel(account.provider)}, $summary"
        },
        leading = { ProviderBrand(account.provider, 40.dp) },
        subtitleColor = if (low) signal.warning else MaterialTheme.colorScheme.onSurfaceVariant,
        trailing = trailing,
        onClick = open,
    )
}

@Composable
private fun FirstMcp(add: () -> Unit) {
    SignalSection("MCP")
    Explained(
        "Connectez vos outils",
        "Collez l’URL d’un serveur, une commande ou une configuration mcpServers. Choisissez ensuite les agents qui peuvent l’utiliser.",
    ) {
        Text(
            "Connectez vos outils",
            Modifier.weight(1f, fill = false),
            style = MaterialTheme.typography.titleSmall,
        )
    }
    Text(
        "Collez une URL, une commande ou une configuration.",
        Modifier.padding(top = 2.dp, bottom = 8.dp),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    SignalButton("Ajouter votre premier MCP", icon = CairnIcons.Plus, onClick = add)
}

/** Every way to connect something, from the most to the least common. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AddConnectionSheet(
    catalog: PluginCatalog?,
    addMcp: () -> Unit,
    addAccount: (String) -> Unit,
    openPlugin: (String) -> Unit,
    install: () -> Unit,
    failed: Boolean,
    close: () -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.background,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .testTag("add-connection")
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 24.dp)
        ) {
            Text("Ajouter une connexion", style = MaterialTheme.typography.titleLarge)
            SignalSection("Comptes IA")
            ProviderTiles(codingAgents.map { it.provider to it.subscription }) {
                provider,
                detail,
                modifier ->
                ProviderTile(provider, detail, false, true, modifier) { addAccount(provider) }
            }
            SignalSection("Outils et services")
            SignalRow(
                "Serveur MCP",
                "URL, commande ou configuration",
                leading = { RowMark(CairnIcons.Hub) },
                onClick = addMcp,
            )
            if (catalog == null) Unread(failed)
            catalog?.packages.orEmpty().forEach { entry ->
                RowDivider()
                SignalRow(
                    entry.name,
                    entry.manifest?.description,
                    leading = { PluginMark(entry.id, 40.dp, entry.manifest?.brand) },
                ) {
                    openPlugin(entry.id)
                }
            }
            RowDivider()
            SignalRow(
                "Installer un package",
                "Depuis un dossier, à examiner avant l’activation",
                leading = { RowMark(CairnIcons.External) },
                onClick = install,
            )
        }
    }
}
