package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Person
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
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
    var signingOut by rememberSaveable { mutableStateOf(false) }
    Page {
        ScreenTitle("Réglages", modifier = Modifier.testTag("settings-home-title"))
        SettingsGroup("Espace de travail") {
            SettingsLink("Agents", CairnIcons.Spark, { navigate("agents") })
            SettingsLink("Projets", CairnIcons.Folder, { navigate("projects") })
            SettingsLink("Skills", CairnIcons.Book, { navigate("skills") })
            if (state.isOwner) {
                IntegrationSettingsLinks(vm, state, navigate)
                SettingsLink("Nœuds", CairnIcons.Terminal, { navigate("nodes") })
            }
            SettingsLink("Règles", CairnIcons.Workflow, { navigate("rules") })
        }
        SettingsGroup("Activité") {
            SettingsLink("Journal des exécutions", CairnIcons.Log, { navigate("runs") })
        }
        SettingsGroup("Installation et compte") {
            SettingsLink("Paramètres et accès", CairnIcons.Gear, { navigate("settings") })
            SettingsLink(
                "Notifications",
                Icons.Default.Notifications,
                { navigate("settings/notifications") },
            )
            SettingsLink("Compte Cairn", Icons.Default.Person, { navigate("settings/account") }) {
                Text(state.session.account?.email.orEmpty())
            }
            SettingsLink("Thème", CairnIcons.Tune, { navigate("settings/appearance") })
            if (state.isOwner) {
                SettingsLink("Autoriser un assistant", CairnIcons.Shield, { navigate("authorize") })
            }
        }
        TextButton(
            onClick = {
                if (state.isOwner) {
                    vm.clearMessage()
                    signingOut = true
                } else {
                    vm.perform { logout() }
                }
            },
            enabled = !state.busy,
        ) {
            Text("Se déconnecter")
        }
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
private fun SettingsGroup(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Eyebrow(title, Modifier.padding(horizontal = 12.dp).semantics { heading() })
        SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp), content = content)
    }
}

@Composable
private fun SettingsLink(
    title: String,
    icon: ImageVector,
    open: () -> Unit,
    summary: (@Composable () -> Unit)? = null,
) {
    Surface(onClick = open, modifier = Modifier.fillMaxWidth(), color = Color.Transparent) {
        Row(
            Modifier.heightIn(min = 52.dp).padding(horizontal = 12.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                icon,
                null,
                Modifier.size(20.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(title, style = MaterialTheme.typography.titleSmall)
                CompositionLocalProvider(
                    LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant
                ) {
                    ProvideTextStyle(MaterialTheme.typography.bodySmall) { summary?.invoke() }
                }
            }
            Icon(
                CairnIcons.Right,
                null,
                Modifier.size(16.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun IntegrationSettingsLinks(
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
    val colors = signal
    SettingsLink("Connexions", CairnIcons.Plug, { navigate("connections") }) {
        if (accounts == null) {
            Text(pending)
        } else {
            codingAgents.forEach { (provider, _) ->
                val name = providerLabel(provider)
                val ready = connections.ready(provider).size
                val total = connections.total(provider)
                val remaining = connections.remaining(provider)
                val detail =
                    when {
                        provider in connections.missing -> "Compte $name requis"
                        total == 0 -> "$name · Aucun compte"
                        ready == 0 -> "$name · Aucun compte disponible"
                        else ->
                            "$name · $ready/$total prêt${if (ready > 1) "s" else ""}" +
                                (remaining?.let { " · ${it.toInt()} % restant" } ?: "")
                    }
                Text(
                    detail,
                    color =
                        if (provider in connections.missing || (remaining ?: 100.0) < LowPercent)
                            colors.attention
                        else Color.Unspecified,
                )
            }
        }
    }
    SettingsLink("Plugins", CairnIcons.Layers, { navigate("plugins") }) {
        val catalog = plugins
        if (catalog == null) {
            Text(pending)
        } else {
            catalog.packages.forEach { entry ->
                val summary = entry.summary(catalog.connections)
                val requests =
                    if (summary.requests > 0)
                        "${summary.requests} demande${if (summary.requests > 1) "s" else ""} · "
                    else ""
                Text(
                    "${entry.name} · $requests${summary.badge.label}",
                    color =
                        when (summary.badge.tone) {
                            PluginTone.OK -> colors.success
                            PluginTone.ATTENTION -> colors.attention
                            PluginTone.WARNING -> colors.warning
                            PluginTone.MUTED -> Color.Unspecified
                        },
                )
            }
        }
    }
    val enabled = state.mcps.count { it.enabled }
    SettingsLink("Serveurs MCP", CairnIcons.Plug, { navigate("mcps") }) {
        if (state.mcps.isNotEmpty()) Text("$enabled actifs sur ${state.mcps.size}")
    }
}
