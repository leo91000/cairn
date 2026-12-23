@file:OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.ListAccountsInput
import build.cairn.contracts.ListPluginPackagesInput
import build.cairn.contracts.listCodingAgentAccounts
import build.cairn.contracts.listPluginPackages
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope

/** The coding-agent account health shown in Espace. */
internal data class ConnectionSummary(
    /** Coding agents that at least one agent runs on. */
    val used: Set<String>,
    val view: AccountsView?,
) {
    val accounts
        get() = view?.accounts

    fun ready(provider: String) =
        accounts.orEmpty().filter { it.provider == provider && it.enabled && it.state == "ready" }

    fun total(provider: String) = accounts.orEmpty().count { it.provider == provider }

    /** The account with the most left; a current figure counts before an old one. */
    fun remaining(provider: String): QuotaLeft? =
        ready(provider)
            .mapNotNull { it.quotaLeft() }
            .maxWithOrNull(compareBy({ !it.stale }, { it.percent }))

    /**
     * Coding agents in use whose runs wait for the user to connect, reconnect or resume an account.
     */
    val missing: List<String>
        get() = view?.required.orEmpty().filter { it in used }
}

private suspend fun <T> optional(vm: CairnViewModel, load: suspend () -> T): T? =
    try {
        load()
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        // A signed-out session must still return to the login screen.
        if (e is ApiException && e.status == 401) vm.report(e)
        null
    }

/** One thing that needs the owner before agents can work as set up. */
internal data class SpaceAlert(
    val route: String,
    val title: String,
    val detail: String,
    val action: String,
    /** The coding agent whose mark the row carries. */
    val provider: String? = null,
    /** The plugin whose mark the row carries. */
    val plugin: PluginEntry? = null,
    val icon: ImageVector = CairnIcons.Alert,
)

/** The listed nodes, with what successive listings showed of them. */
internal class ObservedNodes
private constructor(
    val nodes: List<ExecutionNode>,
    private val runner: RunnerObservation?,
    private val unready: Map<String, UnreadyObservation>,
) {
    private val clock = fleetClock(nodes, runner)

    fun health(node: ExecutionNode) =
        nodeHealth(node, clock = clock, runner = runner, unready = unready)

    companion object {
        /** A built-in runner that no longer answers is only told by its unchanged contact. */
        fun of(
            nodes: List<ExecutionNode>,
            previous: ObservedNodes? = null,
            now: Long = System.currentTimeMillis(),
        ): ObservedNodes {
            val runner = observeRunner(nodes, previous?.runner, now)
            val clock = fleetClock(nodes, runner)
            val unready = observeUnready(nodes, previous?.unready.orEmpty(), now, clock, runner)
            return ObservedNodes(nodes, runner, unready)
        }
    }
}

/** Accounts that hold work back come first, then what each other resource waits for. */
internal fun spaceAlerts(
    connections: ConnectionSummary,
    plugins: PluginCatalog?,
    mcps: List<Mcp>,
    observed: ObservedNodes?,
): List<SpaceAlert> = buildList {
    connections.missing.forEach {
        add(
            SpaceAlert(
                "connections",
                providerLabel(it),
                "Compte ${providerLabel(it)} requis",
                "Connecter",
                provider = it,
            )
        )
    }
    plugins?.packages.orEmpty().forEach { entry ->
        val summary = entry.summary(plugins?.connections.orEmpty())
        if (summary.requests == 0 && summary.badge.tone !in PluginNeedsOwner) return@forEach
        add(
            SpaceAlert(
                "plugins/${segment(entry.id)}",
                entry.name,
                if (summary.requests > 0) "${plural(summary.requests, "demande")} d’accès"
                else summary.badge.label,
                "Voir",
                plugin = entry,
            )
        )
    }
    mcps.forEach { mcp ->
        val health = connectionHealth(mcp)
        if (health in FailingMcp)
            add(
                SpaceAlert(
                    "mcps/${segment(mcp.id)}",
                    mcp.name,
                    health.label,
                    "Voir",
                    icon = CairnIcons.Hub,
                )
            )
    }
    observed?.nodes.orEmpty().forEach { node ->
        val health = checkNotNull(observed).health(node)
        if (health.state == NodeHealthState.ATTENTION)
            add(SpaceAlert("nodes", node.name, health.detail, "Voir", icon = CairnIcons.Server))
    }
}

/** A plugin that failed, or whose files or update wait for approval. */
private val PluginNeedsOwner = setOf(PluginTone.ATTENTION, PluginTone.WARNING)

/** Machines that take work now, and how much more they can take. */
internal fun nodesSummary(observed: ObservedNodes): String {
    val listed = observed.nodes.filter { !it.revoked }
    if (listed.isEmpty()) return "Aucune machine"
    val states = listed.groupBy { observed.health(it).state }
    fun of(vararg state: NodeHealthState) = state.flatMap { states[it].orEmpty() }
    val open = of(NodeHealthState.READY)
    val ready = open.size + of(NodeHealthState.FULL).size
    // Short of memory or disk: new work waits, whatever slots are left.
    val loaded = of(NodeHealthState.BUSY).size
    val offline = of(NodeHealthState.OFFLINE).size
    val free = open.sumOf(::freeSlots).toInt()
    return listOfNotNull(
            when (ready) {
                0 -> "Aucune prête"
                1 -> "1 prête"
                else -> "$ready prêtes"
            },
            "$loaded chargée${if (loaded > 1) "s" else ""}".takeIf { loaded > 0 },
            "$offline hors ligne".takeIf { offline > 0 },
            "$free place${if (free > 1) "s" else ""} libre${if (free > 1) "s" else ""}"
                .takeIf { ready > 0 },
        )
        .joinToString(" · ")
}

/** The first names, then how many others. */
internal fun namesSummary(names: List<String>): String =
    when {
        names.size <= 3 -> names.joinToString(", ")
        else -> names.take(2).joinToString(", ") + " et ${names.size - 2} autres"
    }

internal fun skillsSummary(skills: List<Skill>): String {
    if (skills.isEmpty()) return "Aucun skill"
    val global = skills.count { it.scope == "global" }
    val broken = skills.count { !it.valid }
    return listOfNotNull(
            "$global ${if (global > 1) "globaux" else "global"}".takeIf { global > 0 },
            "${skills.size - global} de projet".takeIf { skills.size > global },
            "$broken à corriger".takeIf { broken > 0 },
        )
        .joinToString(" · ")
}

/**
 * The MCP servers whose health can be told: those the workspace already lists until the page has
 * read them itself, then only what the last read answered.
 */
internal fun knownServers(listed: List<Mcp>, loaded: Boolean, answered: Boolean): List<Mcp>? =
    listed.takeIf {
        if (loaded) answered else it.isNotEmpty()
    }

/** What the page reads from the server; null until read, or when it cannot be read. */
private class SpaceResources(
    val accounts: AccountsView? = null,
    val plugins: PluginCatalog? = null,
    val nodes: ObservedNodes? = null,
    /** Lists the workspace holds: whether the last read answered. */
    val projects: Boolean = false,
    val skills: Boolean = false,
    val mcps: Boolean = false,
    val loaded: Boolean = false,
) {
    /** What stands for a row that has not been read. */
    val pending
        get() = if (loaded) "Indisponible" else "…"
}

@Composable
private fun rememberSpaceResources(vm: CairnViewModel, state: Workspace): SpaceResources {
    var resources by remember { mutableStateOf(SpaceResources()) }
    val owner = state.isOwner
    var observed by remember { mutableStateOf<ObservedNodes?>(null) }
    Poll(owner, 30_000) {
        coroutineScope {
            fun <T> read(load: suspend () -> T) = async { optional(vm, load) }
            // The accounts to ask for depend on what the agents run on.
            val agents = read { vm.refreshAgentList() }
            val projects = read { vm.refreshProjects() }
            val skills = read { vm.refreshSkills() }
            val mcps = if (owner) read { vm.refreshMcps() } else null
            val accounts =
                if (owner) read { vm.api.listCodingAgentAccounts(ListAccountsInput()) } else null
            val plugins =
                if (owner) read { vm.api.listPluginPackages(ListPluginPackagesInput()) } else null
            val nodes = if (owner) read { vm.api.get<List<ExecutionNode>>("/nodes") } else null
            agents.await()
            val listed = nodes?.await()?.let { ObservedNodes.of(it, observed) }
            if (listed != null) observed = listed
            resources =
                SpaceResources(
                    accounts?.await(),
                    plugins?.await(),
                    listed,
                    projects.await() != null,
                    skills.await() != null,
                    mcps?.await() != null,
                    loaded = true,
                )
        }
    }
    return resources
}

/** What agents work with: projects, skills, accounts, plugins, tools and machines. */
@Composable
internal fun SpaceScreen(
    vm: CairnViewModel,
    state: Workspace,
    search: () -> Unit,
    openAccount: () -> Unit,
    openSettings: () -> Unit,
    navigate: (String) -> Unit,
) {
    val resources = rememberSpaceResources(vm, state)
    val connections =
        ConnectionSummary(
            state.agents.map { it.provider.ifBlank { "codex" } }.toSet(),
            resources.accounts,
        )
    val servers = knownServers(state.mcps, resources.loaded, resources.mcps)
    val alerts =
        if (state.isOwner)
            spaceAlerts(connections, resources.plugins, servers.orEmpty(), resources.nodes)
        else emptyList()

    var connection by rememberSaveable { mutableStateOf(false) }
    if (connection)
        ConnectionSheet(
            vm,
            state,
            close = { connection = false },
            openSettings = openSettings,
            openAccount = openAccount,
        )

    val scroll = rememberScrollState()
    var headerHeight by remember { mutableIntStateOf(0) }
    val density = LocalDensity.current
    val bottom = LocalChatBottomInset.current
    // The header and the dock float over the page: a focused row must stay between them.
    val unobscured =
        rememberUnobscured(
            LocalBringIntoViewSpec.current,
            headerHeight + with(density) { bottom.roundToPx() },
            headerHeight,
        )
    Box(Modifier.fillMaxSize()) {
        CompositionLocalProvider(LocalBringIntoViewSpec provides unobscured) {
            Column(
                Modifier.fillMaxSize()
                    .testTag("space")
                    .headerBackdrop(headerHeight, MaterialTheme.colorScheme.background, scroll)
                    .verticalScroll(scroll)
                    .padding(top = with(density) { headerHeight.toDp() }, bottom = bottom + 24.dp)
                    .wrapContentWidth(Alignment.Start)
                    .widthIn(max = 760.dp)
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp)
            ) {
                if (alerts.isNotEmpty()) {
                    SignalSection("À voir", alerts.size)
                    alerts.forEachIndexed { index, alert ->
                        if (index > 0) RowDivider()
                        AlertRow(alert) { navigate(alert.route) }
                    }
                }
                if (state.isOwner && resources.accounts != null) {
                    SignalSection(
                        "Quotas restants",
                        action = "Détails",
                        onAction = { navigate("connections") },
                    )
                    QuotaCard(connections)
                }
                SignalSection("Avec quoi vos agents travaillent")
                SpaceRow(
                    "Projets",
                    when {
                        state.projects.isNotEmpty() -> namesSummary(state.projects.map { it.name })
                        resources.projects -> "Aucun dépôt autorisé"
                        else -> resources.pending
                    },
                    CairnIcons.Folder,
                    state.projects.size.takeIf { it > 0 || resources.projects },
                ) {
                    navigate("projects")
                }
                RowDivider()
                val skillsKnown = state.skills.isNotEmpty() || resources.skills
                SpaceRow(
                    "Skills",
                    if (skillsKnown) skillsSummary(state.skills) else resources.pending,
                    CairnIcons.Book,
                    state.skills.size.takeIf { skillsKnown },
                ) {
                    navigate("skills")
                }
                if (state.isOwner) OwnerRows(servers, connections, resources, navigate)
                SignalSection("Application")
                SpaceRow("Réglages", "Compte, installation et cet appareil", CairnIcons.Gear) {
                    openSettings()
                }
            }
        }
        SignalTopHeader(
            state,
            "Espace",
            openConnection = { connection = true },
            search = search,
            Modifier.onSizeChanged { headerHeight = it.height }
                .scrollable(scroll, Orientation.Vertical, reverseDirection = true),
        ) {
            TitlePill("Espace")
        }
    }
}

@Composable
private fun OwnerRows(
    servers: List<Mcp>?,
    connections: ConnectionSummary,
    resources: SpaceResources,
    navigate: (String) -> Unit,
) {
    val pending = resources.pending
    RowDivider()
    SpaceRow(
        "Connexions IA",
        if (resources.accounts == null) pending else accountsSummary(connections),
        CairnIcons.Bolt,
        resources.accounts?.accounts?.size,
    ) {
        navigate("connections")
    }
    RowDivider()
    SpaceRow(
        "Plugins",
        resources.plugins?.let(::pluginsSummary) ?: pending,
        CairnIcons.Layers,
        resources.plugins?.packages?.size,
    ) {
        navigate("plugins")
    }
    RowDivider()
    SpaceRow(
        "Serveurs MCP",
        servers?.let(::mcpsSummary) ?: pending,
        CairnIcons.Hub,
        servers?.size,
    ) {
        navigate("mcps")
    }
    RowDivider()
    SpaceRow(
        "Nœuds",
        resources.nodes?.let(::nodesSummary) ?: pending,
        CairnIcons.Server,
        resources.nodes?.nodes?.count { !it.revoked },
    ) {
        navigate("nodes")
    }
}

internal fun accountsSummary(connections: ConnectionSummary): String {
    val ready = codingAgents.sumOf { connections.ready(it.provider).size }
    val providers = codingAgents.count { connections.ready(it.provider).isNotEmpty() }
    if (ready == 0) return "Aucun compte prêt"
    return "${plural(ready, "compte")} prêt${if (ready > 1) "s" else ""} sur ${plural(providers, "fournisseur")}"
}

@Composable
private fun AlertRow(alert: SpaceAlert, open: () -> Unit) {
    SignalRow(
        alert.title,
        alert.detail,
        Modifier.testTag("space-alert"),
        leading = {
            when {
                alert.provider != null -> ProviderBrand(alert.provider, 40.dp)
                alert.plugin != null ->
                    PluginMark(alert.plugin.id, 40.dp, alert.plugin.manifest?.brand)
                else -> RowMark(alert.icon, signal.warning, signal.warningSoft)
            }
        },
        subtitleColor = signal.warning,
        trailing = {
            // The row says it all and does the same.
            SignalButton(
                alert.action,
                Modifier.clearAndSetSemantics {},
                height = 40.dp,
                onClick = open,
            )
        },
        onClick = open,
    )
}

/** A row that leads to a list, with how many it holds. */
@Composable
internal fun SpaceRow(
    title: String,
    subtitle: String,
    icon: ImageVector,
    count: Int? = null,
    open: () -> Unit,
) =
    SignalRow(
        title,
        subtitle,
        leading = { RowMark(icon) },
        trailing = { RowEnd(count?.toString()) },
        onClick = open,
    )

/** The end of a row that opens a page: what it holds, then the way in. */
@Composable
internal fun RowEnd(text: String?) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (text != null)
            Text(
                text,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        Icon(
            CairnIcons.Right,
            null,
            Modifier.size(18.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** What is left on the coding agents that have an account, or that an agent waits for. */
@Composable
internal fun QuotaCard(connections: ConnectionSummary) {
    val shown = codingAgents.filter {
        connections.total(it.provider) > 0 || it.provider in connections.missing
    }
    if (shown.isEmpty()) {
        Note("Aucun compte connecté.")
        return
    }
    SignalCard(Modifier.fillMaxWidth().testTag("space-quotas"), padding = PaddingValues(16.dp)) {
        BoxWithConstraints {
            // A narrow screen or large text needs the whole width for the longest name.
            val name = QuotaNameWidth * LocalDensity.current.fontScale
            val tile = (maxWidth - QuotaTileGap) / 2
            val columns = if (tile >= QuotaMark + QuotaMarkGap + name) 2 else 1
            Column(verticalArrangement = Arrangement.spacedBy(18.dp)) {
                shown.chunked(columns).forEach { row ->
                    Row(horizontalArrangement = Arrangement.spacedBy(QuotaTileGap)) {
                        row.forEach { QuotaTile(it.provider, connections, Modifier.weight(1f)) }
                        if (row.size < columns) Spacer(Modifier.weight(1f))
                    }
                }
            }
        }
    }
}

private val QuotaTileGap = 22.dp
private val QuotaMark = 26.dp
private val QuotaMarkGap = 10.dp

/** "Antigravity", the longest provider name, at the default text size. */
private val QuotaNameWidth = 80.dp

@Composable
private fun QuotaTile(provider: String, connections: ConnectionSummary, modifier: Modifier) {
    val remaining = connections.remaining(provider)
    val missing = provider in connections.missing
    val ready = connections.ready(provider).isNotEmpty()
    val low = remaining != null && !remaining.stale && remaining.percent < LowPercent
    val name = if (provider == "claude") "Claude" else providerLabel(provider)
    val status =
        when {
            missing -> "Requis"
            !ready -> "Hors ligne"
            remaining != null -> "${remaining.percent.toInt()} %"
            else -> "Prêt"
        }
    Column(
        modifier.semantics(mergeDescendants = true) {
            if (remaining?.stale == true) stateDescription = "Relevé ancien"
        },
        verticalArrangement = Arrangement.spacedBy(9.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(QuotaMarkGap),
        ) {
            ProviderBrand(provider, QuotaMark)
            // The state goes under the name: beside it, "Hors ligne" leaves no room to read it.
            Column(Modifier.weight(1f)) {
                Text(
                    name,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    status,
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.SemiBold,
                    color =
                        when {
                            missing || low -> signal.warning
                            remaining?.stale == true -> MaterialTheme.colorScheme.onSurfaceVariant
                            else -> Color.Unspecified
                        },
                    maxLines = 1,
                )
            }
        }
        // Without a figure, a bar would be read as one.
        if (ready && remaining == null) Spacer(Modifier.height(5.dp))
        else
            QuotaBar(
                if (missing || remaining == null) 0f
                else (remaining.percent / 100).toFloat().coerceIn(0f, 1f),
                when {
                    low -> signal.warning
                    remaining?.stale == true -> MaterialTheme.colorScheme.outline
                    else -> MaterialTheme.colorScheme.primary
                },
            )
    }
}

@Composable
private fun QuotaBar(filled: Float, color: Color) {
    Box(
        Modifier.fillMaxWidth()
            .height(5.dp)
            .clip(CircleShape)
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
    ) {
        if (filled > 0f)
            Box(Modifier.fillMaxWidth(filled).fillMaxHeight().clip(CircleShape).background(color))
    }
}

/** The plugin that most needs someone, or every plugin's name when all is well. */
internal fun pluginsSummary(catalog: PluginCatalog): String {
    if (catalog.packages.isEmpty()) return "Aucun plugin installé"
    val summaries = catalog.packages.map { it to it.summary(catalog.connections) }
    fun first(tone: PluginTone) = summaries.firstOrNull { it.second.badge.tone == tone }
    val asking = summaries.firstOrNull { it.second.requests > 0 } ?: first(PluginTone.ATTENTION)
    asking?.let { (entry, summary) ->
        return listOfNotNull(
                entry.name,
                plural(summary.requests, "demande").takeIf { summary.requests > 0 },
                summary.badge.label,
            )
            .joinToString(" · ")
    }
    val muted =
        summaries.firstOrNull {
            it.second.badge.tone == PluginTone.MUTED && it.second.badge.label != "À configurer"
        } ?: first(PluginTone.MUTED)
    val shown = first(PluginTone.WARNING) ?: muted.takeIf { first(PluginTone.OK) == null }
    return shown?.let { (entry, summary) -> "${entry.name} · ${summary.badge.label}" }
        ?: namesSummary(catalog.packages.map { it.name })
}

/** Enabled servers that cannot serve agents until someone acts. */
private val FailingMcp = setOf(McpHealth.ERROR, McpHealth.SIGN_IN, McpHealth.CREDENTIALS)

internal fun mcpsSummary(mcps: List<Mcp>): String {
    if (mcps.isEmpty()) return "Aucun serveur configuré"
    val healths = mcps.map(::connectionHealth)
    val failing = healths.count { it in FailingMcp }
    val enabled = mcps.count { it.enabled }
    return when {
        failing > 0 -> "${plural(failing, "serveur")} à vérifier"
        enabled == 0 -> if (mcps.size == 1) "Désactivé" else "Tous désactivés"
        healths.all { it == McpHealth.CONNECTED } ->
            if (mcps.size == 1) "Connecté" else "Tous connectés"
        else -> "$enabled actif${if (enabled > 1) "s" else ""} sur ${mcps.size}"
    }
}
