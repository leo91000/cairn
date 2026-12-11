@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.Manifest
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.BuildConfig
import build.cairn.app.data.*
import build.cairn.contracts.ListPluginPackagesInput
import build.cairn.contracts.listPluginPackages
import kotlinx.coroutines.CancellationException

/** The coding-agent account health shown in Réglages. */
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

    fun remaining(provider: String): Double? =
        ready(provider).mapNotNull { it.remainingPercent }.maxOrNull()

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

@Composable
fun AtelierScreen(vm: CairnViewModel, state: Workspace, navigate: (String) -> Unit) {
    val context = LocalContext.current
    val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
    val notificationsEnabled by vm.notifications.enabled.collectAsStateWithLifecycle(false)
    val reenrollmentRequired by
        vm.notifications.nativeReenrollmentRequired.collectAsStateWithLifecycle(false)
    var notificationsAllowed by remember { mutableStateOf(notificationsAllowed(context)) }
    Poll("atelier-notification-permission", 3000) {
        notificationsAllowed = notificationsAllowed(context)
    }
    val notificationPermission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            notificationsAllowed = granted && notificationsAllowed(context)
            if (notificationsAllowed) vm.perform { setNativeNotifications(true) }
            else navigate("settings/notifications")
        }

    var signingOut by rememberSaveable { mutableStateOf(false) }
    var showAppearance by rememberSaveable { mutableStateOf(false) }
    var showConnection by rememberSaveable { mutableStateOf(false) }

    val scrollState = rememberScrollState()
    val collapseThresholdPx = with(LocalDensity.current) { 40.dp.roundToPx() }
    val collapsed by
        remember(collapseThresholdPx) {
            derivedStateOf { scrollState.value > collapseThresholdPx }
        }

    Column(Modifier.fillMaxSize()) {
        SettingsTopBar(
            collapsed = collapsed,
            onSearch = { navigate("settings/search") },
        )

        Column(
            Modifier.weight(1f)
                .fillMaxWidth()
                .verticalScroll(scrollState)
                .padding(horizontal = 16.dp)
                .padding(top = 4.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            Text(
                "Réglages",
                style = MaterialTheme.typography.headlineLarge,
                modifier = Modifier.padding(horizontal = 4.dp).testTag("settings-home-title"),
            )

            AccountAndInstallationCard(
                state = state,
                openAccount = { navigate("settings/account") },
                openConnection = { showConnection = true },
            )

            WorkspaceSettingsSection(state, navigate)

            if (state.isOwner) {
                IntegrationsSettingsSection(vm, state, navigate)
            }

            if (state.isOwner) {
                SettingsSection("Installation") {
                    SettingsRow(
                        title = "Configuration",
                        subtitle = "Agents par défaut, Mode Plan, stockage",
                        icon = CairnIcons.Tune,
                        tone = SettingsTone.WARNING,
                        position = SettingsRowPosition.FIRST,
                        onClick = { navigate("settings") },
                    )
                    SettingsRow(
                        title = "Accès et assistants",
                        subtitle = "Autoriser un assistant, jetons, audit",
                        icon = CairnIcons.Shield,
                        tone = SettingsTone.WARNING,
                        position = SettingsRowPosition.MIDDLE,
                        onClick = { navigate("settings/access") },
                    )
                    SettingsRow(
                        title = "Journal des exécutions",
                        subtitle = "Historique complet des tours",
                        icon = CairnIcons.History,
                        tone = SettingsTone.ANSWER,
                        position = SettingsRowPosition.LAST,
                        onClick = { navigate("runs") },
                    )
                }
            } else {
                SettingsSection("Activité") {
                    SettingsRow(
                        title = "Journal des exécutions",
                        subtitle = "Historique complet des tours",
                        icon = CairnIcons.History,
                        tone = SettingsTone.ANSWER,
                        position = SettingsRowPosition.SINGLE,
                        onClick = { navigate("runs") },
                    )
                }
            }

            SettingsSection("Cet appareil") {
                val notifSubtitle =
                    when {
                        reenrollmentRequired -> "Réactivation requise"
                        !notificationsAllowed -> "Désactivées dans Android"
                        notificationsEnabled -> "Alertes quand un agent vous attend"
                        else -> "Désactivées sur cet appareil"
                    }
                val notifSubtitleColor =
                    if (reenrollmentRequired) signal.attention
                    else MaterialTheme.colorScheme.onSurfaceVariant
                SettingsRow(
                    title = "Notifications",
                    subtitle = notifSubtitle,
                    subtitleColor = notifSubtitleColor,
                    icon = CairnIcons.Bell,
                    tone = SettingsTone.NEUTRAL,
                    position = SettingsRowPosition.FIRST,
                    showChevron = false,
                    onClick = { navigate("settings/notifications") },
                    trailing = {
                        Switch(
                            checked = notificationsEnabled,
                            enabled = !state.busy,
                            onCheckedChange = { next ->
                                if (next && !notificationsAllowed) {
                                    if (Build.VERSION.SDK_INT >= 33) {
                                        notificationPermission.launch(
                                            Manifest.permission.POST_NOTIFICATIONS
                                        )
                                    } else {
                                        navigate("settings/notifications")
                                    }
                                } else {
                                    vm.perform { setNativeNotifications(next) }
                                }
                            },
                            modifier =
                                Modifier.semantics { contentDescription = "Notifications push" },
                        )
                    },
                )
                SettingsRow(
                    title = "Apparence",
                    subtitle = themeLabel(theme),
                    icon = CairnIcons.Contrast,
                    tone = SettingsTone.NEUTRAL,
                    position = SettingsRowPosition.MIDDLE,
                    onClick = { showAppearance = true },
                )
                SettingsRow(
                    title = "Mises à jour et diagnostic",
                    subtitle = "v${BuildConfig.VERSION_NAME} · Performances",
                    icon = CairnIcons.DeviceUpdate,
                    tone = SettingsTone.NEUTRAL,
                    position = SettingsRowPosition.LAST,
                    onClick = { navigate("settings/app") },
                )
            }

            SignOutButton(
                busy = state.busy,
                onClick = {
                    if (state.isOwner) {
                        vm.clearMessage()
                        signingOut = true
                    } else {
                        vm.perform { logout() }
                    }
                },
            )

            Text(
                "Cairn Android ${BuildConfig.VERSION_NAME} · Les tâches continuent sur le serveur",
                modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        }
    }

    if (showAppearance) {
        AppearanceBottomSheet(
            currentTheme = theme,
            onSelect = { next ->
                vm.setTheme(next)
                showAppearance = false
            },
            onDismiss = { showAppearance = false },
        )
    }

    if (showConnection) {
        ConnectionSheet(
            vm = vm,
            state = state,
            close = { showConnection = false },
            openSettings =
                if (state.isOwner) {
                    { navigate("settings") }
                } else null,
        )
    }

    if (signingOut) {
        Confirm(
            "Se déconnecter ?",
            "Les tâches continueront sur le serveur.",
            state.busy,
            state.error,
            { signingOut = false },
        ) {
            vm.perform { logout() }
        }
    }
}

@Composable
private fun SettingsTopBar(collapsed: Boolean, onSearch: () -> Unit) {
    Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
        Row(
            Modifier.fillMaxWidth()
                .heightIn(min = 52.dp)
                .padding(start = 20.dp, end = 12.dp, top = 4.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                androidx.compose.animation.AnimatedVisibility(
                    visible = collapsed,
                    enter = fadeIn(),
                    exit = fadeOut(),
                ) {
                    Text(
                        "Réglages",
                        style = MaterialTheme.typography.titleLarge,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            RoundAction(
                label = "Rechercher dans les réglages",
                icon = CairnIcons.Search,
                size = 40.dp,
                onClick = onSearch,
            )
        }
        HorizontalDivider(
            color = if (collapsed) MaterialTheme.colorScheme.outlineVariant else Color.Transparent
        )
    }
}

@Composable
private fun AccountAndInstallationCard(
    state: Workspace,
    openAccount: () -> Unit,
    openConnection: () -> Unit,
) {
    val email = state.session.account?.email.orEmpty()
    val installation = state.installation
    val route = connectionRoute(installation, state.transportRoute)
    val several = state.session.installations.size > 1

    Surface(
        modifier = Modifier.fillMaxWidth().testTag("settings-hero-card"),
        shape = RoundedCornerShape(26.dp),
        color = MaterialTheme.colorScheme.surface,
    ) {
        Column {
            Surface(onClick = openAccount, color = Color.Transparent) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(
                        Modifier.size(46.dp)
                            .clip(CircleShape)
                            .background(MaterialTheme.colorScheme.primaryContainer)
                            .clearAndSetSemantics {},
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            initial(email.substringBefore('@')),
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.Bold,
                            color = MaterialTheme.colorScheme.onPrimaryContainer,
                        )
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                            itemVerticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                "Compte Cairn",
                                style = MaterialTheme.typography.titleMedium,
                                color = MaterialTheme.colorScheme.onSurface,
                            )
                            installation?.let {
                                SettingsStatusPill(it.role.label, SettingsTone.PRIMARY)
                            }
                        }
                        if (email.isNotBlank()) {
                            Text(
                                email,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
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

            if (installation != null) {
                HorizontalDivider(
                    Modifier.padding(horizontal = 16.dp),
                    color = MaterialTheme.colorScheme.outlineVariant,
                )
                Surface(
                    onClick = openConnection,
                    color = Color.Transparent,
                    modifier = Modifier.testTag("settings-installation-switcher"),
                ) {
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        ConnectionDot(route, description = null)
                        Column(Modifier.weight(1f)) {
                            Text(
                                installation.name,
                                style = MaterialTheme.typography.titleSmall,
                                color = MaterialTheme.colorScheme.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                route.summary,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Row(
                            Modifier.clip(CircleShape)
                                .background(MaterialTheme.colorScheme.surfaceVariant)
                                .padding(horizontal = 10.dp, vertical = 5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Text(
                                if (several) "Changer" else "Connexion",
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurface,
                            )
                            if (several) {
                                Icon(
                                    CairnIcons.Down,
                                    null,
                                    Modifier.size(14.dp),
                                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun WorkspaceSettingsSection(state: Workspace, navigate: (String) -> Unit) {
    val visibleAgents =
        if (state.isOwner) state.agents
        else state.agents.filter { canUseAgent(state.usableAgents, it.id) }
    val agentProviders =
        visibleAgents
            .map { providerLabel(it.provider.ifBlank { "codex" }) }
            .distinct()
            .take(3)
            .joinToString(", ")
    val agentsSummary =
        when {
            visibleAgents.isEmpty() -> "Aucun agent configuré"
            agentProviders.isBlank() ->
                "${visibleAgents.size} agent${if (visibleAgents.size > 1) "s" else ""}"
            else ->
                "${visibleAgents.size} agent${if (visibleAgents.size > 1) "s" else ""} · $agentProviders"
        }
    val projectsSummary =
        if (state.projects.isEmpty()) "Aucun dépôt autorisé"
        else
            "${state.projects.size} dépôt${if (state.projects.size > 1) "s" else ""} autorisé${if (state.projects.size > 1) "s" else ""}"
    val skillsSummary =
        if (state.skills.isEmpty()) "Aucune compétence"
        else
            "${state.skills.size} compétence${if (state.skills.size > 1) "s" else ""} disponible${if (state.skills.size > 1) "s" else ""}"

    SettingsSection("Espace de travail") {
        SettingsRow(
            title = "Agents",
            subtitle = agentsSummary,
            icon = CairnIcons.Spark,
            tone = SettingsTone.PRIMARY,
            position = SettingsRowPosition.FIRST,
            onClick = { navigate("agents") },
        )
        SettingsRow(
            title = "Projets",
            subtitle = projectsSummary,
            icon = CairnIcons.Folder,
            tone = SettingsTone.PRIMARY,
            position = SettingsRowPosition.MIDDLE,
            onClick = { navigate("projects") },
        )
        SettingsRow(
            title = "Skills",
            subtitle = skillsSummary,
            icon = CairnIcons.Book,
            tone = SettingsTone.PRIMARY,
            position = SettingsRowPosition.LAST,
            onClick = { navigate("skills") },
        )
    }
}

@Composable
private fun IntegrationsSettingsSection(
    vm: CairnViewModel,
    state: Workspace,
    navigate: (String) -> Unit,
) {
    var accounts by remember { mutableStateOf<AccountsView?>(null) }
    var plugins by remember { mutableStateOf<PluginCatalog?>(null) }
    var loaded by remember { mutableStateOf(false) }
    Poll("atelier", 30_000) {
        accounts = optional(vm) { vm.api.get<AccountsView>("/accounts") }
        plugins = optional(vm) { vm.api.listPluginPackages(ListPluginPackagesInput()) }
        loaded = true
    }
    val pending = if (loaded) "Indisponible" else "…"
    val connections =
        ConnectionSummary(state.agents.map { it.provider.ifBlank { "codex" } }.toSet(), accounts)

    val lowQuotaProvider = codingAgents.firstOrNull {
        (connections.remaining(it.provider) ?: 100.0) < LowPercent
    }
    val connectionSubtitle =
        when {
            accounts == null -> pending
            connections.missing.isNotEmpty() ->
                "Compte ${providerLabel(connections.missing.first())} requis"
            lowQuotaProvider != null -> "Quota faible · ${lowQuotaProvider.label}"
            else -> {
                val readyAccounts = codingAgents.sumOf { connections.ready(it.provider).size }
                val activeProviders = codingAgents.count {
                    connections.ready(it.provider).isNotEmpty()
                }
                if (readyAccounts == 0) "Aucun compte connecté"
                else
                    "$readyAccounts compte${if (readyAccounts > 1) "s" else ""} prêt${if (readyAccounts > 1) "s" else ""} sur $activeProviders fournisseur${if (activeProviders > 1) "s" else ""}"
            }
        }
    val connectionAlert =
        accounts != null && (connections.missing.isNotEmpty() || lowQuotaProvider != null)

    val pluginPresentation = remember(plugins, pending) { summarizePlugins(plugins, pending) }
    val mcpPresentation = remember(state.mcps) { summarizeMcps(state.mcps) }

    SettingsSection("Intégrations et infrastructure") {
        SettingsRow(
            title = "Connexions IA",
            subtitle = connectionSubtitle,
            subtitleColor =
                if (connectionAlert) signal.attention
                else MaterialTheme.colorScheme.onSurfaceVariant,
            icon = CairnIcons.Bolt,
            tone = if (connectionAlert) SettingsTone.ATTENTION else SettingsTone.SUCCESS,
            position = SettingsRowPosition.FIRST,
            onClick = { navigate("connections") },
            footer =
                if (accounts != null) {
                    { ConnectionQuotaGrid(connections) }
                } else null,
        )

        SettingsRow(
            title = "Plugins",
            subtitle = pluginPresentation.subtitle,
            subtitleColor =
                when (pluginPresentation.subtitleTone) {
                    SettingsTone.ATTENTION -> signal.attention
                    SettingsTone.WARNING -> signal.warning
                    else -> MaterialTheme.colorScheme.onSurfaceVariant
                },
            icon = CairnIcons.Layers,
            tone = pluginPresentation.iconTone,
            position = SettingsRowPosition.MIDDLE,
            onClick = { navigate("plugins") },
            trailing =
                pluginPresentation.pill?.let { pill ->
                    { SettingsStatusPill(pill.label, pill.tone, dot = pill.dot) }
                },
        )

        SettingsRow(
            title = "Serveurs MCP",
            subtitle = mcpPresentation.subtitle,
            subtitleColor =
                when (mcpPresentation.subtitleTone) {
                    SettingsTone.ATTENTION -> signal.attention
                    SettingsTone.WARNING -> signal.warning
                    else -> MaterialTheme.colorScheme.onSurfaceVariant
                },
            icon = CairnIcons.Hub,
            tone = mcpPresentation.iconTone,
            position = SettingsRowPosition.MIDDLE,
            onClick = { navigate("mcps") },
            trailing =
                mcpPresentation.pill?.let { pill ->
                    { SettingsStatusPill(pill.label, pill.tone, dot = pill.dot) }
                },
        )

        SettingsRow(
            title = "Nœuds",
            subtitle = "Machines d’exécution et modes",
            icon = CairnIcons.Server,
            tone = SettingsTone.SUCCESS,
            position = SettingsRowPosition.LAST,
            onClick = { navigate("nodes") },
        )
    }
}

@Composable
private fun ConnectionQuotaGrid(connections: ConnectionSummary) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        codingAgents.chunked(2).forEach { pair ->
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                pair.forEach { agent ->
                    ConnectionQuotaTile(
                        provider = agent.provider,
                        connections = connections,
                        modifier = Modifier.weight(1f),
                    )
                }
                if (pair.size == 1) Spacer(Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun ConnectionQuotaTile(
    provider: String,
    connections: ConnectionSummary,
    modifier: Modifier = Modifier,
) {
    val shortName =
        when (provider) {
            "claude" -> "Claude"
            else -> providerLabel(provider)
        }
    val ready = connections.ready(provider).size
    val total = connections.total(provider)
    val remaining = connections.remaining(provider)
    val isMissing = provider in connections.missing
    val isLow = remaining != null && remaining < LowPercent
    val isAttention = isMissing || isLow

    val headerLabel = if (total > 0) "$shortName · $ready/$total" else shortName
    val statusLabel =
        when {
            isMissing -> "Requis"
            total == 0 -> "Aucun"
            ready == 0 -> "Hors ligne"
            remaining != null -> "${remaining.toInt()} %"
            else -> "Prêt"
        }
    val progress =
        when {
            isMissing || ready == 0 -> 0f
            remaining != null -> (remaining.toFloat() / 100f).coerceIn(0f, 1f)
            else -> 1f
        }
    val container =
        if (isAttention) signal.attentionSoft else MaterialTheme.colorScheme.surfaceVariant
    val statusColor =
        when {
            isAttention -> signal.attention
            ready > 0 && (remaining == null || remaining >= 80.0) -> signal.success
            else -> MaterialTheme.colorScheme.onSurface
        }
    val barColor =
        when {
            isAttention -> signal.attention
            ready > 0 && (remaining == null || remaining >= 80.0) -> signal.success
            ready > 0 -> MaterialTheme.colorScheme.primary
            else -> MaterialTheme.colorScheme.outlineVariant
        }

    Column(
        modifier
            .clip(RoundedCornerShape(10.dp))
            .background(container)
            .padding(horizontal = 9.dp, vertical = 7.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                headerLabel,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = MaterialTheme.colorScheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(4.dp))
            Text(
                statusLabel,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = statusColor,
                maxLines = 1,
            )
        }
        Box(
            Modifier.fillMaxWidth()
                .height(3.5.dp)
                .clip(CircleShape)
                .background(MaterialTheme.colorScheme.outlineVariant)
        ) {
            if (progress > 0f) {
                Box(
                    Modifier.fillMaxWidth(progress)
                        .fillMaxHeight()
                        .clip(CircleShape)
                        .background(barColor)
                )
            }
        }
    }
}

internal data class PluginPill(val label: String, val tone: SettingsTone, val dot: Boolean)

internal data class PluginSummaryPresentation(
    val subtitle: String,
    val subtitleTone: SettingsTone,
    val iconTone: SettingsTone,
    val pill: PluginPill?,
)

internal fun summarizePlugins(
    catalog: PluginCatalog?,
    pending: String,
): PluginSummaryPresentation {
    if (catalog == null) {
        return PluginSummaryPresentation(
            subtitle = pending,
            subtitleTone = SettingsTone.NEUTRAL,
            iconTone = SettingsTone.NEUTRAL,
            pill = null,
        )
    }
    if (catalog.packages.isEmpty()) {
        return PluginSummaryPresentation(
            subtitle = "Aucun plugin installé",
            subtitleTone = SettingsTone.NEUTRAL,
            iconTone = SettingsTone.NEUTRAL,
            pill = null,
        )
    }
    val summaries = catalog.packages.map { it to it.summary(catalog.connections) }
    val totalRequests = summaries.sumOf { it.second.requests }
    val attentionEntry =
        summaries.firstOrNull { it.second.requests > 0 }
            ?: summaries.firstOrNull { it.second.badge.tone == PluginTone.ATTENTION }
    val warningEntry = summaries.firstOrNull { it.second.badge.tone == PluginTone.WARNING }
    val okCount = summaries.count { it.second.badge.tone == PluginTone.OK }
    val mutedEntry =
        summaries.firstOrNull {
            it.second.badge.tone == PluginTone.MUTED && it.second.badge.label != "À configurer"
        } ?: summaries.firstOrNull { it.second.badge.tone == PluginTone.MUTED }

    val pill =
        when {
            totalRequests > 0 ->
                PluginPill(
                    "$totalRequests demande${if (totalRequests > 1) "s" else ""}",
                    SettingsTone.ATTENTION,
                    dot = true,
                )
            attentionEntry != null -> PluginPill("À vérifier", SettingsTone.ATTENTION, dot = true)
            warningEntry != null -> PluginPill("Attention", SettingsTone.WARNING, dot = true)
            okCount > 0 ->
                PluginPill(
                    "$okCount prêt${if (okCount > 1) "s" else ""}",
                    SettingsTone.SUCCESS,
                    dot = true,
                )
            else ->
                PluginPill(
                    mutedEntry?.second?.badge?.label ?: "À configurer",
                    SettingsTone.NEUTRAL,
                    dot = false,
                )
        }

    val subtitle =
        when {
            attentionEntry != null -> {
                val requests =
                    if (attentionEntry.second.requests > 0)
                        "${attentionEntry.second.requests} demande${if (attentionEntry.second.requests > 1) "s" else ""} · "
                    else ""
                "${attentionEntry.first.name} · $requests${attentionEntry.second.badge.label}"
            }
            warningEntry != null ->
                "${warningEntry.first.name} · ${warningEntry.second.badge.label}"
            okCount == 0 && mutedEntry != null ->
                "${mutedEntry.first.name} · ${mutedEntry.second.badge.label}"
            else -> catalog.packages.joinToString(", ") { it.name }
        }

    val subtitleTone =
        when {
            attentionEntry != null -> SettingsTone.ATTENTION
            warningEntry != null -> SettingsTone.WARNING
            else -> SettingsTone.NEUTRAL
        }

    val iconTone =
        when {
            attentionEntry != null -> SettingsTone.ATTENTION
            warningEntry != null -> SettingsTone.WARNING
            okCount > 0 -> SettingsTone.SUCCESS
            else -> SettingsTone.NEUTRAL
        }

    return PluginSummaryPresentation(subtitle, subtitleTone, iconTone, pill)
}

internal fun summarizeMcps(mcps: List<Mcp>): PluginSummaryPresentation {
    if (mcps.isEmpty()) {
        return PluginSummaryPresentation(
            subtitle = "Aucun serveur configuré",
            subtitleTone = SettingsTone.NEUTRAL,
            iconTone = SettingsTone.NEUTRAL,
            pill = null,
        )
    }
    val healths = mcps.map(::connectionHealth)
    val failingCount = healths.count {
        it in setOf(McpHealth.ERROR, McpHealth.SIGN_IN, McpHealth.CREDENTIALS)
    }
    val enabledCount = mcps.count { it.enabled }
    val connectedCount = healths.count { it == McpHealth.CONNECTED }

    if (failingCount > 0) {
        return PluginSummaryPresentation(
            subtitle = "$failingCount serveur${if (failingCount > 1) "s" else ""} à vérifier",
            subtitleTone = SettingsTone.ATTENTION,
            iconTone = SettingsTone.ATTENTION,
            pill = PluginPill("$failingCount à vérifier", SettingsTone.ATTENTION, dot = true),
        )
    }
    if (enabledCount == 0) {
        return PluginSummaryPresentation(
            subtitle = if (mcps.size == 1) "Désactivé" else "Tous désactivés",
            subtitleTone = SettingsTone.NEUTRAL,
            iconTone = SettingsTone.NEUTRAL,
            pill = PluginPill("0 / ${mcps.size}", SettingsTone.NEUTRAL, dot = false),
        )
    }
    if (connectedCount == mcps.size) {
        return PluginSummaryPresentation(
            subtitle = if (mcps.size == 1) "Connecté" else "Tous connectés",
            subtitleTone = SettingsTone.NEUTRAL,
            iconTone = SettingsTone.SUCCESS,
            pill = PluginPill("$connectedCount / ${mcps.size}", SettingsTone.NEUTRAL, dot = false),
        )
    }
    return PluginSummaryPresentation(
        subtitle = "$enabledCount actif${if (enabledCount > 1) "s" else ""} sur ${mcps.size}",
        subtitleTone = SettingsTone.NEUTRAL,
        iconTone = SettingsTone.SUCCESS,
        pill = PluginPill("$enabledCount / ${mcps.size}", SettingsTone.NEUTRAL, dot = false),
    )
}

@Composable
private fun SignOutButton(busy: Boolean, onClick: () -> Unit) {
    Surface(
        onClick = onClick,
        enabled = !busy,
        modifier = Modifier.fillMaxWidth().heightIn(min = 50.dp),
        shape = CircleShape,
        color = signal.attentionSoft,
    ) {
        Row(
            Modifier.padding(horizontal = 20.dp, vertical = 13.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(CairnIcons.Logout, null, Modifier.size(18.dp), tint = signal.attention)
            Text(
                "Se déconnecter",
                style = MaterialTheme.typography.titleSmall,
                color = signal.attention,
            )
        }
    }
}
