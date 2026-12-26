package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.ListPluginResourcesInput
import build.cairn.contracts.PluginGrantAccess
import build.cairn.contracts.PluginInstanceGrant
import build.cairn.contracts.PluginResource
import build.cairn.contracts.PluginResourceRef
import build.cairn.contracts.PluginResourceType
import build.cairn.contracts.ResolvePluginResourceInput
import build.cairn.contracts.listPluginResources
import build.cairn.contracts.resolvePluginResource
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull

internal const val MAX_PLUGIN_RESOURCE_ROOTS_PER_CONTRIBUTION = 100

private const val PLUGIN_RESOURCE_PATH_CACHE_MS = 60_000L

private data class PluginResourcePathLock(val mutex: Mutex = Mutex(), var references: Int = 0)

internal class PluginResourcePathCache(
    private val maxEntries: Int = 512,
    private val expirationMs: Long = PLUGIN_RESOURCE_PATH_CACHE_MS,
    private val now: () -> Long = { System.currentTimeMillis() },
) {
    private data class Entry(val path: String, val createdAt: Long)

    private val monitor = Any()
    private val entries = LinkedHashMap<String, Entry>()

    init {
        require(maxEntries > 0)
        require(expirationMs > 0)
    }

    val size: Int
        get() = synchronized(monitor) { entries.size }

    fun get(key: String): String? =
        synchronized(monitor) {
            val cached = entries[key]
            if (cached == null || now() - cached.createdAt >= expirationMs) {
                entries.remove(key)
                null
            } else {
                cached.path
            }
        }

    fun put(key: String, path: String) {
        synchronized(monitor) {
            val currentTime = now()
            entries.entries.removeIf { currentTime - it.value.createdAt >= expirationMs }
            entries[key] = Entry(path, currentTime)
            while (entries.size > maxEntries) {
                val oldestKey = entries.keys.firstOrNull() ?: break
                entries.remove(oldestKey)
            }
        }
    }
}

private val resolvedPluginResourcePaths = PluginResourcePathCache()
private val pluginResourcePathLocks = ConcurrentHashMap<String, PluginResourcePathLock>()

private fun retainPluginResourcePathLock(key: String): PluginResourcePathLock =
    pluginResourcePathLocks.compute(key) { _, existing ->
        (existing ?: PluginResourcePathLock()).also { it.references++ }
    }!!

private fun releasePluginResourcePathLock(key: String, lock: PluginResourcePathLock) {
    pluginResourcePathLocks.computeIfPresent(key) { _, current ->
        if (current !== lock) current else if (--current.references == 0) null else current
    }
}

internal suspend fun resolvePluginResourcePath(
    api: CairnApi,
    plugin: String,
    instance: String,
    root: PluginResourceRef,
): String {
    val key = "$plugin:$instance:${root.resourceType}:${root.id}"
    resolvedPluginResourcePaths.get(key)?.let {
        return it
    }

    val lock = retainPluginResourcePathLock(key)
    return try {
        lock.mutex.withLock {
            resolvedPluginResourcePaths.get(key)
                ?: run {
                    val resolved = withPluginResourcePreparation {
                        api.resolvePluginResource(
                            ResolvePluginResourceInput(
                                id = root.id,
                                instanceId = instance,
                                pluginId = plugin,
                                resourceType = root.resourceType,
                            )
                        )
                    }
                    pluginResourcePathLabel(
                            resolved.ancestors.map { it.name },
                            resolved.resource.name,
                        )
                        .also { resolvedPluginResourcePaths.put(key, it) }
                }
        }
    } finally {
        releasePluginResourcePathLock(key, lock)
    }
}

internal suspend fun listPluginGrantResources(api: CairnApi, input: ListPluginResourcesInput) =
    withPluginResourcePreparation {
        api.listPluginResources(input)
    }

internal suspend fun resolvePluginResourcePage(
    api: CairnApi,
    plugin: String,
    instance: String,
    resources: List<PluginResource>,
): List<Pair<PluginResource, String?>> = coroutineScope {
    resources
        .map { resource ->
            async {
                val path =
                    try {
                        resolvePluginResourcePath(
                            api,
                            plugin,
                            instance,
                            PluginResourceRef(resource.id, resource.resourceType),
                        )
                    } catch (error: Exception) {
                        if (error is CancellationException) throw error
                        null
                    }
                resource to path
            }
        }
        .awaitAll()
}

private const val REVIEW_RESOURCE_PATH_TIMEOUT_MS = 5_000L

/**
 * Resolves the resource roots [draft] restricts its contributions to, for the review. A root that
 * cannot be resolved in time is left out: the review then shows its type and id.
 */
internal suspend fun resolveGrantReviewPaths(
    api: CairnApi,
    catalog: PluginCatalog?,
    draft: PluginGrantDraft,
): Map<String, String> = coroutineScope {
    draft.grants
        .flatMap { grant ->
            val plugin =
                catalog?.connections?.find { it.id == grant.instanceId }?.pluginId
                    ?: return@flatMap emptyList()
            (grant.access as? PluginGrantAccess.B)
                ?.contributions
                .orEmpty()
                .flatMap { it.resources }
                .distinct()
                .map { root -> Triple(plugin, grant.instanceId, root) }
        }
        .map { (plugin, instance, root) ->
            async {
                val path =
                    try {
                        withTimeoutOrNull(REVIEW_RESOURCE_PATH_TIMEOUT_MS) {
                            resolvePluginResourcePath(api, plugin, instance, root)
                        }
                    } catch (error: Exception) {
                        if (error is CancellationException) throw error
                        null
                    }
                path?.let { pluginResourcePathKey(instance, root) to it }
            }
        }
        .awaitAll()
        .filterNotNull()
        .toMap()
}

internal fun canSelectPluginResourceRoot(selectedCount: Int, alreadySelected: Boolean): Boolean =
    alreadySelected || selectedCount < MAX_PLUGIN_RESOURCE_ROOTS_PER_CONTRIBUTION

@Composable
fun PluginGrantEditor(
    api: CairnApi,
    catalog: PluginCatalog,
    draft: PluginGrantDraft,
    change: (PluginGrantDraft) -> Unit,
    agentId: String,
    navigate: (String) -> Unit,
    enabled: Boolean = true,
) {
    var query by rememberSaveable { mutableStateOf("") }
    OutlinedTextField(
        query,
        { query = it },
        label = { Text("Rechercher une instance ou un plugin") },
        modifier = Modifier.fillMaxWidth(),
        enabled = enabled,
    )
    val groups = catalog.agentGrantable()
    val delegations = catalog.connections.filter { agentId.isNotBlank() && it.agentId == agentId }
    val unavailable = catalog.unavailableGrants(draft.grants.map { it.instanceId })
    val missing =
        draft.grants.map { it.instanceId }.filter { id -> catalog.connections.none { it.id == id } }

    groups.forEach { (entry, connections) ->
        val manifest = entry.manifest ?: return@forEach
        connections
            .filter { (it.name + " " + entry.name).contains(query, ignoreCase = true) }
            .forEach { connection ->
                key(connection.id) {
                    val grant = draft.grants.find { it.instanceId == connection.id }
                    var selectedMode by rememberSaveable {
                        mutableStateOf(grant?.access is PluginGrantAccess.B)
                    }
                    val mode =
                        when (grant?.access) {
                            is PluginGrantAccess.A -> "full"
                            is PluginGrantAccess.B -> "selected"
                            null -> if (selectedMode) "selected" else "none"
                        }
                    OutlinedCard(
                        Modifier.fillMaxWidth().testTag("agent-plugin-instance-${connection.id}")
                    ) {
                        Column(
                            Modifier.padding(16.dp),
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Text(
                                if (entry.id == "onepassword") "1Password · comptes de service"
                                else entry.name,
                                style = MaterialTheme.typography.titleMedium,
                            )
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Switch(
                                    grant != null,
                                    { on ->
                                        selectedMode = false
                                        val next = draft.without(connection.id)
                                        change(
                                            if (on)
                                                next.copy(
                                                    grants =
                                                        next.grants +
                                                            PluginInstanceGrant(
                                                                PluginGrantAccess.A(),
                                                                connection.id,
                                                            )
                                                )
                                            else next
                                        )
                                    },
                                    modifier =
                                        Modifier.semantics {
                                            contentDescription = "Accès à ${connection.name}"
                                        },
                                    enabled = enabled,
                                )
                                Spacer(Modifier.width(12.dp))
                                Explained(
                                    "${entry.name} · ${connection.name}",
                                    listOfNotNull(
                                            manifest.agentAccess?.description?.takeIf {
                                                it.isNotBlank()
                                            },
                                            "Avec un compte accordé, l’agent peut lister les coffres, les éléments et les noms de champs, puis lire une valeur avec cairn plugin onepassword read. Il ne peut créer des éléments et modifier des champs qu’avec les comptes dont l’écriture est autorisée ; il ne supprime jamais d’élément.\n\nCe que le compte voit et écrit se règle dans 1Password : créez un autre compte de service pour d’autres droits.\n\nRetirer l’accès bloque immédiatement les lectures suivantes ; un secret déjà lu ne peut pas être rappelé."
                                                .takeIf { entry.id == "onepassword" },
                                        )
                                        .joinToString("\n\n")
                                        .ifEmpty { null },
                                    Modifier.weight(1f),
                                ) {
                                    Text(connection.name, Modifier.weight(1f, fill = false))
                                }
                            }
                            if (entry.id == "onepassword")
                                Text(
                                    "Aucun accès par défaut, Main compris",
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                ToneChip(connection.state())
                                Spacer(Modifier.weight(1f))
                                TextButton(
                                    onClick = { navigate("plugins/${segment(entry.id)}") },
                                    enabled = enabled,
                                ) {
                                    Text(
                                        if (entry.id == "onepassword") "Configurer le compte ↗"
                                        else "Configurer ↗"
                                    )
                                }
                            }
                            if (!connection.enabled)
                                Text(
                                    if (entry.id == "onepassword") "Compte désactivé"
                                    else
                                        "Instance désactivée : les droits sont conservés mais inutilisables."
                                )
                            listOf(
                                    "none" to "Aucun accès",
                                    "full" to "Accès complet",
                                    "selected" to "Choisir les contributions",
                                )
                                .forEach { (value, label) ->
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        RadioButton(
                                            mode == value,
                                            onClick = {
                                                if (mode != value) {
                                                    selectedMode = value == "selected"
                                                    change(
                                                        draft.withAccess(
                                                            connection.id,
                                                            if (value == "full")
                                                                PluginGrantAccess.A()
                                                            else null,
                                                        )
                                                    )
                                                }
                                            },
                                            modifier =
                                                Modifier.semantics {
                                                    contentDescription =
                                                        "Accès à ${connection.name} : $value"
                                                },
                                            enabled = enabled,
                                        )
                                        Explained(
                                            "$label · ${connection.name}",
                                            when (value) {
                                                "full" ->
                                                    "Toutes les contributions actuelles et futures. Les identifiants exigent en plus un choix explicite, plus bas. Les étapes partagées de configuration exigent l’accès complet."
                                                "selected" ->
                                                    "Seules les contributions cochées sont accordées. Les nouveautés restent désactivées. Rien ne change avant l’enregistrement."
                                                else -> null
                                            },
                                        ) {
                                            Text(label, Modifier.weight(1f, fill = false))
                                        }
                                    }
                                }
                            if (mode == "full")
                                Text(
                                    "Tout, y compris les ajouts futurs",
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            if (mode == "selected") {
                                val availableContributions = manifest.grantContributions()
                                availableContributions.forEach { contribution ->
                                    val item = contribution.grant
                                    val held =
                                        (grant?.access as? PluginGrantAccess.B)
                                            ?.contributions
                                            ?.find { it.kind == item.kind && it.name == item.name }
                                    fun update(
                                        on: Boolean,
                                        resources: List<PluginResourceRef> = item.resources,
                                    ) {
                                        val items =
                                            (grant?.access as? PluginGrantAccess.B)
                                                ?.contributions
                                                .orEmpty()
                                                .filterNot {
                                                    it.kind == item.kind && it.name == item.name
                                                } +
                                                if (on) listOf(item.copy(resources = resources))
                                                else emptyList()
                                        var next = draft.without(connection.id)
                                        if (items.isNotEmpty())
                                            next =
                                                next.copy(
                                                    grants =
                                                        next.grants +
                                                            PluginInstanceGrant(
                                                                PluginGrantAccess.B(items),
                                                                connection.id,
                                                            )
                                                )
                                        if (
                                            (connection.id in draft.runCredentialInstances ||
                                                on && item.kind == "runCredentials") &&
                                                items.any { it.kind == "runCredentials" }
                                        )
                                            next =
                                                next.copy(
                                                    runCredentialInstances =
                                                        next.runCredentialInstances + connection.id
                                                )
                                        if (on && item.kind == "runCredentials")
                                            next =
                                                next.chooseSupplier(
                                                    connections.map { it.id },
                                                    connection.id,
                                                )
                                        change(next)
                                    }
                                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            Checkbox(
                                                held != null,
                                                { update(it) },
                                                modifier =
                                                    Modifier.semantics {
                                                        contentDescription =
                                                            "${contribution.label} (${contribution.kindLabel})"
                                                    },
                                                enabled = enabled,
                                            )
                                            Column(
                                                Modifier.weight(1f),
                                                verticalArrangement = Arrangement.spacedBy(4.dp),
                                            ) {
                                                Text(
                                                    contribution.label,
                                                    style = MaterialTheme.typography.labelLarge,
                                                )
                                                ToneChip(
                                                    PluginBadge(
                                                        contribution.kindLabel,
                                                        PluginTone.MUTED,
                                                    )
                                                )
                                                contribution.hint?.let {
                                                    Text(
                                                        it,
                                                        style = MaterialTheme.typography.bodySmall,
                                                    )
                                                }
                                            }
                                        }
                                        val staleResources =
                                            held
                                                ?.let {
                                                    staleResourceRestrictions(
                                                        it.resources,
                                                        contribution.resourceTypes,
                                                    )
                                                }
                                                .orEmpty()
                                        if (staleResources.isNotEmpty()) {
                                            OutlinedCard(
                                                Modifier.fillMaxWidth()
                                                    .testTag("stale-plugin-resource-roots")
                                            ) {
                                                Column(
                                                    Modifier.padding(12.dp),
                                                    verticalArrangement =
                                                        Arrangement.spacedBy(8.dp),
                                                ) {
                                                    Text(
                                                        "Certaines restrictions enregistrées ne correspondent plus aux ressources proposées. Les requêtes échouent de façon restrictive. Retirer la dernière restriction rendra cette contribution sans restriction.",
                                                        color = MaterialTheme.colorScheme.error,
                                                        style = MaterialTheme.typography.bodySmall,
                                                    )
                                                    staleResources.forEach { resource ->
                                                        Column(Modifier.fillMaxWidth()) {
                                                            Text(
                                                                pluginResourceFallbackLabel(
                                                                    resource,
                                                                    manifest.resources,
                                                                ),
                                                                Modifier.fillMaxWidth(),
                                                                style =
                                                                    MaterialTheme.typography
                                                                        .bodySmall,
                                                            )
                                                            TextButton(
                                                                onClick = {
                                                                    update(
                                                                        true,
                                                                        held!!.resources - resource,
                                                                    )
                                                                },
                                                                enabled = enabled,
                                                                modifier =
                                                                    Modifier.align(Alignment.End)
                                                                        .semantics {
                                                                            contentDescription =
                                                                                "Retirer la restriction obsolète ${contribution.label} ${pluginResourceFallbackLabel(resource, manifest.resources)}"
                                                                        },
                                                            ) {
                                                                Text("Retirer")
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if (
                                            held != null &&
                                                item.kind in listOf("tool", "command", "hook") &&
                                                contribution.resourceTypes.isNotEmpty()
                                        ) {
                                            ResourceGrantPicker(
                                                api,
                                                entry.id,
                                                connection.id,
                                                contribution.resourceTypes,
                                                manifest.resources,
                                                held.resources,
                                                "Ressources · ${contribution.label} · ${connection.name}",
                                                enabled,
                                            ) {
                                                update(true, it)
                                            }
                                        } else if (held != null && staleResources.isEmpty())
                                            Note(
                                                "Sans restriction de ressource.",
                                                about =
                                                    "Ressources · ${contribution.label} · ${connection.name}",
                                                help =
                                                    "Sans restriction de ressource. L’attente reste limitée par l’accès aux projets."
                                                        .takeIf { item.kind == "condition" },
                                            )
                                    }
                                }
                                val availableKeys =
                                    availableContributions
                                        .map { "${it.grant.kind}:${it.grant.name}" }
                                        .toSet()
                                val staleContributions =
                                    (grant?.access as? PluginGrantAccess.B)
                                        ?.contributions
                                        .orEmpty()
                                        .filterNot { "${it.kind}:${it.name}" in availableKeys }
                                if (staleContributions.isNotEmpty()) {
                                    OutlinedCard {
                                        Column(
                                            Modifier.padding(12.dp),
                                            verticalArrangement = Arrangement.spacedBy(8.dp),
                                        ) {
                                            Text(
                                                "Certains accès enregistrés concernent des contributions que ce plugin ne fournit plus. Retirez chaque accès obsolète avant d’enregistrer.",
                                                color = MaterialTheme.colorScheme.error,
                                                style = MaterialTheme.typography.bodySmall,
                                            )
                                            staleContributions.forEach { stale ->
                                                val staleLabel =
                                                    "${pluginContributionLabel(stale.kind, stale.name)} (${pluginContributionKindLabel(stale.kind)})"
                                                Row(
                                                    verticalAlignment = Alignment.CenterVertically
                                                ) {
                                                    Column(Modifier.weight(1f)) {
                                                        Text(staleLabel)
                                                        Text(
                                                            "Restrictions enregistrées : " +
                                                                if (stale.resources.isEmpty())
                                                                    "sans restriction"
                                                                else
                                                                    stale.resources.joinToString {
                                                                        pluginResourceFallbackLabel(
                                                                            it,
                                                                            manifest.resources,
                                                                        )
                                                                    },
                                                            style =
                                                                MaterialTheme.typography.bodySmall,
                                                        )
                                                    }
                                                    TextButton(
                                                        onClick = {
                                                            change(
                                                                draft.withoutContribution(
                                                                    connection.id,
                                                                    stale.kind,
                                                                    stale.name,
                                                                )
                                                            )
                                                        },
                                                        enabled = enabled,
                                                        modifier =
                                                            Modifier.semantics {
                                                                contentDescription =
                                                                    "Retirer l’accès obsolète $staleLabel"
                                                            },
                                                    ) {
                                                        Text("Retirer")
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            connection.status.message
                                ?.takeIf { it.isNotBlank() }
                                ?.let {
                                    Text(it, style = MaterialTheme.typography.bodySmall)
                                }
                            if (manifest.runCredentials != null) {
                                val supplier =
                                    catalog.connections.find {
                                        it.pluginId == entry.id &&
                                            it.id in draft.runCredentialInstances
                                    }
                                Explained(
                                    "Identifiants de run · ${connection.name}",
                                    "Les identifiants de run donnent tout le pouvoir du compte de service et rendent vaines les restrictions de ressource des outils. Une seule instance par plugin les fournit.\n\nRetirer ce fournisseur laisse l’agent sans identifiants jusqu’à un nouveau choix. L’accès complet aux autres instances n’en fournit pas.",
                                ) {
                                    Text(
                                        "Les identifiants de run donnent tout le pouvoir du compte de service. Fournisseur actuel : ${supplier?.name ?: "Aucun"}.",
                                        Modifier.weight(1f, fill = false),
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                }
                                if (mode == "full")
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        Checkbox(
                                            connection.id in draft.runCredentialInstances,
                                            { on ->
                                                change(
                                                    draft.chooseSupplier(
                                                        connections.map { it.id },
                                                        if (on) connection.id else null,
                                                    )
                                                )
                                            },
                                            modifier =
                                                Modifier.semantics {
                                                    contentDescription =
                                                        "Fournir les identifiants depuis ${connection.name}"
                                                },
                                            enabled = enabled,
                                        )
                                        Text(
                                            "Fournir les identifiants depuis ${connection.name}",
                                            Modifier.weight(1f),
                                        )
                                    }
                            }
                            if (entry.id == "onepassword")
                                Note("Un secret déjà lu ne peut pas être rappelé.")
                        }
                    }
                }
            }
    }
    unavailable.forEach { connection ->
        val packageName = catalog.packages.find { it.id == connection.pluginId }?.name
        Column(Modifier.fillMaxWidth().testTag("agent-plugin-unavailable-${connection.id}")) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    connection.name + (packageName?.let { " · $it" } ?: ""),
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.titleSmall,
                )
                ToneChip(PluginBadge("Indisponible", PluginTone.ATTENTION))
                TextButton(
                    { change(draft.without(connection.id)) },
                    enabled = enabled,
                    modifier =
                        Modifier.semantics { contentDescription = "Retirer ${connection.name}" },
                ) {
                    Text("Retirer")
                }
            }
            Note(
                "Accès conservé, mais sans effet.",
                about = connection.name + (packageName?.let { " · $it" } ?: ""),
                help =
                    "Ce plugin ne donne plus d’accès aux agents (version non approuvée, invalide ou sans accès agent). L’accès est conservé, mais ne donne rien tant qu’il ne redevient pas disponible.",
            )
        }
    }
    missing.forEach { id ->
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Instance supprimée", Modifier.weight(1f))
            ToneChip(PluginBadge("Introuvable", PluginTone.ATTENTION))
            TextButton(
                { change(draft.without(id)) },
                enabled = enabled,
                modifier = Modifier.semantics { contentDescription = "Retirer l’instance $id" },
            ) {
                Text("Retirer")
            }
        }
    }
    if (delegations.isNotEmpty())
        Panel {
            Text("Délégations", style = MaterialTheme.typography.titleMedium)
            delegations.forEach { connection ->
                val plugin = catalog.packages.find { it.id == connection.pluginId }?.name
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        "Répond en tant que cet agent sur « ${connection.name} »" +
                            (plugin?.let { " ($it)" } ?: ""),
                        Modifier.weight(1f),
                    )
                    ToneChip(PluginBadge("Réglé sur l’instance", PluginTone.MUTED))
                }
                TextButton(
                    onClick = { navigate("plugins/${segment(connection.pluginId)}") },
                    enabled = enabled,
                ) {
                    Text("Ouvrir ↗")
                }
            }
            Note(
                "Modifier les accès suspend ces bots.",
                about = "Délégations",
                help =
                    "Modifier les accès de cet agent suspend ces bots jusqu’à leur reconfirmation (vous pourrez les réapprouver en enregistrant).",
            )
        }
    if (groups.isEmpty() && delegations.isEmpty() && unavailable.isEmpty()) {
        Empty(
            "Aucun plugin ne donne d’accès aux agents",
            "Ajoutez un compte de service 1Password ou une instance de plugin pour l’accorder ici.",
        )
        TextButton(onClick = { navigate("plugins") }) { Text("Ouvrir les plugins ›") }
    }
}

@Composable
private fun ResourceGrantPicker(
    api: CairnApi,
    plugin: String,
    instance: String,
    types: List<PluginResourceType>,
    manifestTypes: List<PluginResourceType>,
    selected: List<PluginResourceRef>,
    /** Names this contribution's resources, for its help. */
    about: String,
    enabled: Boolean,
    change: (List<PluginResourceRef>) -> Unit,
) {
    var open by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    var type by rememberSaveable { mutableStateOf(types.first().name) }
    var page by remember { mutableStateOf(1) }
    var nextPage by remember { mutableStateOf<Int?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    var items by remember { mutableStateOf(emptyList<Pair<PluginResource, String?>>()) }
    var selectedPaths by remember(plugin, instance) { mutableStateOf(emptyMap<String, String>()) }
    var loading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(plugin, instance, selected) {
        selectedPaths = emptyMap()
        selectedPaths = coroutineScope {
            selected
                .map { root ->
                    async {
                        val path =
                            try {
                                resolvePluginResourcePath(api, plugin, instance, root)
                            } catch (e: Exception) {
                                if (e is CancellationException) throw e
                                pluginResourceFallbackLabel(root, manifestTypes)
                            }
                        "${root.resourceType}:${root.id}" to path
                    }
                }
                .awaitAll()
                .toMap()
        }
    }
    if (selected.isEmpty())
        Text("Toutes les ressources", style = MaterialTheme.typography.bodySmall)
    Explained(
        about,
        "Sans choix, la contribution s’étend à toutes les ressources. Choisissez une ressource pour restreindre cette contribution.\n\nElle se limite alors aux ressources racines sélectionnées et à leurs descendants. Chaque type restreint doit correspondre ; les autres types restent libres.\n\n$MAX_PLUGIN_RESOURCE_ROOTS_PER_CONTRIBUTION ressources racines au maximum pour cette contribution ; retirez-en une pour en choisir une autre.",
    ) {
        Text(
            "${selected.size}/$MAX_PLUGIN_RESOURCE_ROOTS_PER_CONTRIBUTION ressources",
            Modifier.weight(1f, fill = false).testTag("plugin-resource-root-count"),
            style = MaterialTheme.typography.bodySmall,
        )
    }
    selected.forEach { item ->
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                "${selectedPaths["${item.resourceType}:${item.id}"] ?: pluginResourceFallbackLabel(item, manifestTypes)} et descendants",
                Modifier.weight(1f),
                style = MaterialTheme.typography.bodySmall,
            )
            TextButton({ change(selected - item) }, enabled = enabled) { Text("Retirer") }
        }
    }
    OutlinedButton({ open = true }, enabled = enabled) { Text("Choisir les ressources") }
    if (!open) return
    LaunchedEffect(type, query) {
        page = 1
        nextPage = null
        items = emptyList()
    }
    LaunchedEffect(plugin, instance, type, query, page, attempt) {
        loading = true
        error = null
        try {
            val result =
                listPluginGrantResources(
                    api,
                    ListPluginResourcesInput(
                        instanceId = instance,
                        page = page,
                        pluginId = plugin,
                        query = query,
                        resourceType = type,
                    ),
                )
            val resolved = resolvePluginResourcePage(api, plugin, instance, result.items)
            items =
                if (page == 1) resolved
                else
                    (items + resolved)
                        .associateBy { it.first.resourceType to it.first.id }
                        .values
                        .toList()
            val failedPaths = resolved.any { it.second == null }
            nextPage = if (failedPaths) null else result.nextPage
            if (failedPaths)
                error =
                    "Certaines hiérarchies n’ont pas pu être confirmées. Les choix résolus et les racines sélectionnées sont conservés ; réessayez pour les autres."
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = e.message
        } finally {
            loading = false
        }
    }
    AlertDialog(
        onDismissRequest = { if (enabled) open = false },
        title = { Text("Ressources autorisées") },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                types.forEach { resourceType ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        RadioButton(
                            type == resourceType.name,
                            { type = resourceType.name },
                            modifier =
                                Modifier.semantics {
                                    contentDescription =
                                        "Type de ressource ${pluginResourceTypeLabel(resourceType)}"
                                },
                            enabled = enabled,
                        )
                        Text(pluginResourceTypeHierarchyLabel(resourceType, manifestTypes))
                    }
                }
                OutlinedTextField(
                    query,
                    { query = it },
                    label = { Text("Rechercher des ressources") },
                    modifier =
                        Modifier.semantics {
                            contentDescription = "Rechercher des ressources"
                        },
                    enabled = enabled,
                )
                error?.let {
                    Text(it, color = MaterialTheme.colorScheme.error)
                    TextButton({ attempt++ }, enabled = enabled) { Text("Réessayer") }
                }
                items.forEach { (item, path) ->
                    val ref = PluginResourceRef(item.id, item.resourceType)
                    val label =
                        path
                            ?: "${pluginResourceTypeLabel(item.resourceType, manifestTypes)} · ${item.name}"
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(
                            ref in selected,
                            { checked ->
                                if (canSelectPluginResourceRoot(selected.size, ref in selected))
                                    change(if (checked) selected + ref else selected - ref)
                            },
                            modifier = Modifier.semantics { contentDescription = label },
                            enabled =
                                enabled &&
                                    path != null &&
                                    canSelectPluginResourceRoot(selected.size, ref in selected),
                        )
                        Text(label, Modifier.weight(1f))
                    }
                }
                if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
                else if (items.isEmpty() && error == null) Text("Aucune ressource trouvée")
                nextPage
                    ?.takeIf { error == null }
                    ?.let { availablePage ->
                        TextButton({ page = availablePage }, enabled = enabled && !loading) {
                            Text("Charger plus de ressources")
                        }
                    }
            }
        },
        confirmButton = {
            TextButton({ open = false }, enabled = enabled) { Text("Terminé") }
        },
    )
}
