@file:OptIn(
    ExperimentalLayoutApi::class,
    androidx.compose.material3.ExperimentalMaterial3Api::class,
)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.AgentInput
import build.cairn.contracts.ListPluginPackagesInput
import build.cairn.contracts.PluginGrantAccess
import build.cairn.contracts.getAgentPluginGrants
import build.cairn.contracts.listPluginPackages
import kotlinx.coroutines.CancellationException
import kotlinx.serialization.json.*

/** Resolve an authenticated installation page for external links. */
internal fun webPage(api: CairnApi, path: String): String =
    api.origin
        .newBuilder()
        .encodedPath(api.installationId?.let { "/installations/${segment(it)}$path" } ?: path)
        .build()
        .toString()

@Composable
internal fun pluginAgentDisplay(
    vm: CairnViewModel,
    state: Workspace,
    needed: Boolean,
): PluginAgentDisplay {
    if (!needed || !state.isOwner) return PluginAgentDisplay()
    if (!state.agentsLoaded) return PluginAgentDisplay(status = "Accès des agents inconnu")

    val api = vm.api
    val revisions = state.agents.map { it.id to it.revision }
    var display by
        remember(api, revisions) {
            mutableStateOf(PluginAgentDisplay(status = "Vérification des accès…"))
        }
    LaunchedEffect(api, revisions) {
        val selected = mutableMapOf<String, MutableSet<String>>()
        var unavailable = false
        for ((agentId, _) in revisions) {
            try {
                val access = api.getAgentPluginGrants(AgentInput(agentId))
                for (grant in access.grants) {
                    if (grant.access is PluginGrantAccess.B)
                        selected.getOrPut(grant.instanceId) { mutableSetOf() }.add(access.agentId)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                unavailable = true
            }
        }
        display =
            PluginAgentDisplay(
                selected,
                if (unavailable) "Certains accès sont indisponibles" else null,
            )
    }
    return display
}

internal fun PluginConnection.authorizedAgentsSummary(
    agents: List<Agent>,
    display: PluginAgentDisplay,
): String {
    val names =
        display.agentIds(this).map { id -> agents.find { it.id == id }?.name ?: "Agent supprimé" }
    if (display.status != null)
        return if (names.isEmpty()) display.status
        else "Agents autorisés : ${names.joinToString(", ")} · ${display.status}"
    return if (names.isEmpty()) "Aucun agent ne peut l’utiliser pour l’instant."
    else "Agents autorisés : ${names.joinToString(", ")}"
}

/** One plugin: its instances, what it gives agents, and its review. */
@Composable
fun PluginScreen(
    vm: CairnViewModel,
    state: Workspace,
    id: String,
    back: () -> Unit = {},
    openAgents: () -> Unit = {},
    openRules: (String) -> Unit = {},
    openChat: (String) -> Unit,
) {
    var catalog by remember { mutableStateOf<PluginCatalog?>(null) }
    var editing by remember { mutableStateOf<PluginConnection?>(null) }
    var removing by remember { mutableStateOf<PluginConnection?>(null) }
    var reviewing by remember { mutableStateOf(false) }
    suspend fun load() {
        catalog = vm.api.listPluginPackages(ListPluginPackagesInput())
    }
    Poll("plugin-$id", 5000) {
        if (editing == null && !reviewing && !state.busy)
            try {
                load()
            } catch (e: Exception) {
                vm.report(e)
            }
    }
    val entry = catalog?.packages?.find { it.id == id }
    val manifest = entry?.manifest
    val instances = catalog?.connections.orEmpty().filter { it.pluginId == id }
    val display =
        pluginAgentDisplay(vm, state, manifest?.agentAccess != null && instances.isNotEmpty())
    SignalPage(
        entry?.name ?: "Service",
        back,
        Modifier.testTag("plugin-screen"),
        subtitle =
            if (entry == null || manifest == null) ""
            else
                "${if (entry.builtin) "Intégré" else "Installé"} · version ${entry.active ?: manifest.version}",
        spacing = 12.dp,
        leading = entry?.let { { PluginMark(it.id, 32.dp, it.manifest?.brand) } },
    ) {
        if (catalog == null) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
            return@SignalPage
        }
        if (entry == null || manifest == null) {
            Empty(
                "Plugin introuvable",
                "Ce plugin n’est pas installé ou ses fichiers sont invalides.",
            )
            if (entry != null)
                SignalButton("Examiner le package", height = 40.dp) { reviewing = true }
            return@SignalPage
        }
        PluginSummaryText(
            manifest.description,
            manifest.capabilities.map(::capabilityLabel) + manifest.contributions(),
        )
        if (entry.status != "active")
            Surface(
                shape = RoundedCornerShape(16.dp),
                color = signal.warningSoft,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    Modifier.padding(start = 14.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        if (entry.status == "update")
                            "Une nouvelle version attend votre validation."
                        else "Validez ce plugin avant d’ajouter une instance.",
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.bodySmall,
                        color = signal.warning,
                    )
                    TextButton(onClick = { reviewing = true }) { Text("Examiner") }
                }
            }

        fun start() {
            vm.clearMessage()
            editing =
                PluginConnection(
                    name = if (manifest.instances == null) manifest.name else "",
                    accessMode = "requests",
                    settings = JsonObject(emptyMap()),
                    status = PluginStatus(),
                    usage = PluginUsage(),
                    enabled = true,
                )
        }

        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SignalButton(
                "Accès et versions",
                icon = CairnIcons.Shield,
                container = MaterialTheme.colorScheme.surface,
                content = MaterialTheme.colorScheme.onSurface,
                border = true,
                height = 40.dp,
            ) {
                vm.clearMessage()
                reviewing = true
            }
            if (entry.active != null)
                SignalButton(
                    if (manifest.instances != null) "Ajouter · ${manifest.noun()}"
                    else "Ajouter une instance",
                    icon = CairnIcons.Plus,
                    height = 40.dp,
                    onClick = ::start,
                )
        }
        if (instances.isEmpty() && entry.active != null)
            FirstSetup(manifest, entry.resolvedSetup(), ::start)
        instances.forEach { connection ->
            InstanceCard(
                vm,
                state,
                manifest,
                connection,
                catalog?.grantsOf(connection.agentId).orEmpty(),
                display,
                openChat = openChat,
                openAgents = openAgents,
                openRules = { openRules(connection.id) },
                edit = {
                    vm.clearMessage()
                    editing = connection
                },
                remove = {
                    vm.clearMessage()
                    removing = connection
                },
                changed = { load() },
            )
        }
        if (entry.active != null && manifest.programs.any { it.installer.isNotBlank() })
            PluginPrograms(vm, state, manifest.id)
        if (manifest.agentAccess != null) AgentUsage(manifest)
    }
    if (reviewing && entry != null)
        PluginReview(
            vm,
            state,
            entry,
            catalog?.capabilities.orEmpty(),
            close = { reviewing = false },
        ) {
            load()
        }
    editing?.let { initial ->
        manifest?.let {
            InstanceEditor(
                vm,
                state,
                id,
                requireNotNull(entry),
                it,
                initial,
                catalog?.connections.orEmpty(),
                display = display,
                close = { editing = null },
                openAgents = {
                    editing = null
                    openAgents()
                },
            ) {
                editing = null
                load()
            }
        }
    }
    removing?.let { connection ->
        Confirm(
            "Supprimer ${connection.name} ?",
            "L’instance s’arrête ; son identifiant, ses valeurs enregistrées et ses minuteurs sont supprimés. Les conversations restent dans Cairn.",
            state.busy,
            state.error,
            dismiss = { removing = null },
        ) {
            vm.perform {
                api.deletePlugin(id, connection.id)
                removing = null
                load()
            }
        }
    }
}

@Composable
private fun InstanceCard(
    vm: CairnViewModel,
    state: Workspace,
    manifest: PluginManifest,
    connection: PluginConnection,
    /** Other plugins the delegated agent is authorized on, for what it can do. */
    grants: List<String>,
    display: PluginAgentDisplay,
    openChat: (String) -> Unit,
    openAgents: () -> Unit,
    openRules: () -> Unit,
    edit: () -> Unit,
    remove: () -> Unit,
    changed: suspend () -> Unit,
) {
    val agent = state.agents.find { it.id == connection.agentId }
    val project = state.projects.find { it.id == connection.projectId }
    val badge = connection.state()
    fun person(userId: String, action: String) = vm.perform {
        api.pluginPerson(connection.pluginId, connection.id, userId, action)
        changed()
    }
    SignalCard(
        Modifier.fillMaxWidth().semantics { contentDescription = connection.name },
        padding = PaddingValues(18.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(
                        connection.name,
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    // The package's own words, e.g. who it is signed in as.
                    connection.status.message
                        ?.takeIf { it.isNotBlank() && connection.status.state != "needs_review" }
                        ?.let {
                            Text(
                                it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                }
                ToneChip(badge)
            }
            if (connection.enabled && connection.status.state == "needs_review")
                Text(
                    connection.status.message
                        ?.takeIf { it.isNotBlank() }
                        ?.let {
                            "$it Modifiez l’instance pour la vérifier."
                        } ?: "Cairn a arrêté cette instance. Modifiez-la pour la vérifier.",
                    Modifier.clip(RoundedCornerShape(12.dp))
                        .background(signal.attentionSoft)
                        .padding(12.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = signal.attention,
                )
            if (connection.requests.isNotEmpty()) {
                Eyebrow("En attente de validation")
                connection.requests.forEach { request ->
                    val name = request.name.ifBlank { request.userId }
                    Row(
                        Modifier.fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(signal.attentionSoft)
                            .padding(start = 12.dp, end = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AgentAvatar(name, request.userId, 28.dp)
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text(name, style = MaterialTheme.typography.titleSmall, maxLines = 1)
                            Text(
                                "Demande l’accès" +
                                    if (request.mentions > 1) " · ${request.mentions} mentions"
                                    else "",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        TextButton(
                            onClick = { person(request.userId, "deny") },
                            enabled = !state.busy,
                        ) {
                            Text("Refuser")
                        }
                        TextButton(
                            onClick = { person(request.userId, "approve") },
                            enabled = !state.busy,
                        ) {
                            Text("Approuver")
                        }
                    }
                }
            }
            // Packages with their own panel describe the instance there; secrets show as set.
            manifest.settingFields
                .filter { !it.hidden && (!manifest.instanceView || it.type == "secret") }
                .forEach { field ->
                    if (field.type == "secret")
                        Fact(
                            field.title,
                            if (field.key in connection.secretKeys) "Enregistré" else "Non défini",
                        )
                    else Fact(field.title, connection.display(field.key))
                }
            TextButton(onClick = openRules) { Text("Règles utilisant cette instance ›") }
            if (manifest.agentAccess != null) {
                Text(
                    connection.authorizedAgentsSummary(state.agents, display),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                TextButton(onClick = openAgents) { Text("Gérer sur les fiches agents ›") }
            }
            if (manifest.delegates) {
                Fact(
                    "Répond en tant que",
                    agent?.name ?: "Agent introuvable",
                    project?.name ?: "Aucun projet",
                )
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row {
                        Text(
                            "Usage cette heure",
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            if (connection.unlimitedMessages)
                                "${connection.usage.hour} messages · sans plafond horaire"
                            else
                                "${connection.usage.hour} / ${connection.maxMessagesPerHour} messages",
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                    if (!connection.unlimitedMessages)
                        LinearProgressIndicator(
                            progress = {
                                (connection.usage.hour.toFloat() /
                                        connection.maxMessagesPerHour.coerceAtLeast(1))
                                    .coerceIn(0f, 1f)
                            },
                            modifier = Modifier.fillMaxWidth().height(6.dp).clip(CircleShape),
                            drawStopIndicator = {},
                        )
                }
                Eyebrow(
                    "Qui peut l’utiliser · " +
                        when (connection.accessMode) {
                            "everyone" ->
                                if (connection.unlimitedMessages) "tout le monde"
                                else
                                    "tout le monde · ${connection.maxPerPersonPerHour ?: 5}/heure chacun"
                            "requests" -> "validation à la demande"
                            else -> "personnes listées"
                        }
                )
                if (connection.userIds.isEmpty() && connection.accessMode != "everyone")
                    Text(
                        if (connection.accessMode == "requests")
                            "Personne pour l’instant. Écrivez-lui et approuvez votre propre demande ici."
                        else "Personne pour l’instant.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                connection.userIds.forEach { user ->
                    val name = connection.personName(user)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        AgentAvatar(name, user, 28.dp)
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text(name, style = MaterialTheme.typography.bodyMedium, maxLines = 1)
                            Text(
                                user,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        ActionIcon("Retirer $name", CairnIcons.Close, enabled = !state.busy) {
                            person(user, "remove")
                        }
                    }
                }

                Eyebrow("Ce qu’on peut lui faire faire")
                connection.abilities(agent, project?.name, grants).forEach { Ability(it) }
                Eyebrow("Activité récente")
                if (connection.activity.isEmpty())
                    Text(
                        "Rien pour l’instant.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                connection.activity.forEach { item ->
                    ActivityRow(connection, item) { openChat(item.chatId) }
                }
            }
            if (manifest.instanceView) PluginPanel(vm, state, connection.pluginId, connection.id)
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Toggle(
                if (manifest.delegates) "Accepter les nouveaux messages" else "Active",
                connection.enabled,
            ) { enabled ->
                if (!state.busy)
                    vm.perform {
                        api.enablePlugin(connection.pluginId, connection.id, enabled)
                        changed()
                    }
            }
            FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                if (manifest.credential?.oauth != null)
                    TextButton(
                        onClick = {
                            vm.perform {
                                notify(api.disconnectPlugin(connection.pluginId, connection.id))
                                changed()
                            }
                        },
                        enabled = !state.busy,
                    ) {
                        Text("Déconnecter")
                    }
                if (manifest.instanceTest)
                    TextButton(
                        onClick = {
                            vm.perform {
                                val message = api.testPlugin(connection.pluginId, connection.id)
                                notify(
                                    "${connection.name} : ${message.ifBlank { "ça fonctionne" }}"
                                )
                            }
                        },
                        enabled = !state.busy,
                    ) {
                        Text("Tester")
                    }
                TextButton(onClick = edit, enabled = !state.busy) { Text("Modifier") }
                TextButton(onClick = remove, enabled = !state.busy) {
                    Text("Supprimer", color = MaterialTheme.colorScheme.error)
                }
            }
        }
    }
}

@Composable
private fun ActivityRow(connection: PluginConnection, item: PluginActivity, open: () -> Unit) {
    val name = item.name.ifBlank { connection.personName(item.userId) }
    Surface(
        onClick = open,
        color = Color.Transparent,
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
    ) {
        Row(Modifier.padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            AgentAvatar(name, item.userId, 28.dp)
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    "$name · ${shortStamp(item.createdAt)}",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    "« ${item.preview} »",
                    style = MaterialTheme.typography.bodySmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.width(8.dp))
            when (item.status) {
                "working" ->
                    Pill(
                        "En cours",
                        MaterialTheme.colorScheme.primaryContainer,
                        MaterialTheme.colorScheme.primary,
                    )
                "replied" -> Pill("Répondu", signal.success.copy(alpha = 0.14f), signal.success)
                "failed" -> Pill("Non livré", signal.attentionSoft, signal.attention)
                else ->
                    Pill(
                        "Arrêté",
                        MaterialTheme.colorScheme.surfaceVariant,
                        MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
        }
    }
}
