@file:OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.flow.first

@Composable
internal fun ScopeChoice(all: Boolean, feminine: Boolean, change: (Boolean) -> Unit) {
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        SegmentedButton(
            selected = all,
            onClick = { change(true) },
            shape = SegmentedButtonDefaults.itemShape(0, 2),
        ) {
            Text(
                if (feminine) "Toutes, y compris futures" else "Tous, y compris futurs",
                maxLines = 2,
            )
        }
        SegmentedButton(
            selected = !all,
            onClick = { change(false) },
            shape = SegmentedButtonDefaults.itemShape(1, 2),
        ) {
            Text("Choisir")
        }
    }
}

/** One choosable item; [unavailable] says why it cannot be used now, [missing] that it is gone. */
internal data class ChoiceItem(
    val id: String,
    val label: String,
    val detail: String = "",
    val unavailable: String? = null,
    val missing: Boolean = false,
)

private const val MAX_ACCESS_SELECTION = 100

@Composable
private fun choiceQuery(label: String, count: Int): String {
    if (count < 8) return ""
    var query by rememberSaveable { mutableStateOf("") }
    SearchField(label, query) { query = it }
    return query.trim()
}

/**
 * The « Choisir » list: search from 8 items, « Sélectionnés » / « Indisponibles » filters, a count,
 * « Tout sélectionner (filtrés) » / « Effacer », and a « Retirer » action for missing targets.
 */
@Composable
internal fun ChooseList(
    items: List<ChoiceItem>,
    selected: List<String>,
    search: String,
    change: (List<String>) -> Unit,
    extra: @Composable (ChoiceItem, Boolean) -> Unit = { _, _ -> },
) {
    val query = choiceQuery(search, items.size)
    var onlySelected by rememberSaveable { mutableStateOf(false) }
    val onlyUnavailable =
        if (items.any { it.unavailable != null || it.missing })
            rememberSaveable { mutableStateOf(false) }
        else null

    if (items.isNotEmpty())
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(
                onlySelected,
                { onlySelected = !onlySelected },
                label = { Text("Sélectionnés") },
            )
            if (onlyUnavailable != null)
                FilterChip(
                    onlyUnavailable.value,
                    { onlyUnavailable.value = !onlyUnavailable.value },
                    label = { Text("Indisponibles") },
                )
        }
    val filtered = items.filter {
        (query.isEmpty() || "${it.label} ${it.detail}".contains(query, true)) &&
            (!onlySelected || it.id in selected) &&
            (onlyUnavailable?.value != true || it.unavailable != null || it.missing)
    }
    val allFiltered =
        (selected + filtered.filter { !it.missing && it.unavailable == null }.map { it.id })
            .distinct()
    val atLimit = selected.size >= MAX_ACCESS_SELECTION
    val bulkExceedsLimit = allFiltered.size > MAX_ACCESS_SELECTION

    // Wraps at narrow widths instead of squeezing the count.
    FlowRow(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.Center,
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            "${selected.count { id -> items.any { it.id == id && !it.missing } }} sur ${items.count { !it.missing }}",
            Modifier.padding(end = 8.dp),
            style = MaterialTheme.typography.labelLarge,
        )
        Spacer(Modifier.weight(1f))
        TextButton(
            onClick = { change(allFiltered) },
            enabled = filtered.isNotEmpty() && !bulkExceedsLimit,
        ) {
            Text("Tout sélectionner (filtrés)")
        }
        TextButton(
            onClick = { change(selected - filtered.map { it.id }.toSet()) },
            enabled = filtered.any { it.id in selected },
        ) {
            Text("Effacer")
        }
    }
    if (atLimit || bulkExceedsLimit)
        Note(
            "Sélection limitée à $MAX_ACCESS_SELECTION éléments. Affinez la recherche ou retirez des éléments."
        )
    if (items.isEmpty()) Note("Rien à choisir pour l’instant.")
    else if (filtered.isEmpty()) Note("Aucun résultat.")
    filtered.forEach { item ->
        val checked = item.id in selected
        val enabled = checked || !atLimit
        Column {
            Row(
                Modifier.fillMaxWidth()
                    .heightIn(min = 48.dp)
                    .then(
                        if (item.missing) Modifier
                        else
                            Modifier.toggleable(
                                value = checked,
                                enabled = enabled,
                                role = Role.Checkbox,
                            ) { on ->
                                change(if (on) selected + item.id else selected - item.id)
                            }
                    )
                    .semantics(mergeDescendants = true) {},
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (!item.missing) Checkbox(checked, null, enabled = enabled)
                Column(Modifier.weight(1f).padding(start = 4.dp)) {
                    Text(item.label, style = MaterialTheme.typography.bodyLarge)
                    if (item.detail.isNotBlank()) Note(item.detail)
                    item.unavailable?.let { Note(it) }
                }
                when {
                    item.missing -> {
                        ToneChip(PluginBadge("Introuvable", PluginTone.ATTENTION))
                        TextButton(onClick = { change(selected - item.id) }) { Text("Retirer") }
                    }
                    item.unavailable != null ->
                        ToneChip(PluginBadge("Indisponible", PluginTone.WARNING))
                }
            }
            extra(item, checked)
        }
    }
}

/** What a section's page explains behind the "i" of its header. */
internal fun sectionHelp(section: AgentSection, agent: Agent, agentName: String): String? {
    val name = agentName.ifBlank { "cet agent" }
    val main = agent.id == MAIN_AGENT_ID
    return when (section) {
        AgentSection.Projects ->
            "Les projets que cet agent peut ouvrir. Une réduction vaut pour les prochaines exécutions : le travail en file qui n’est plus couvert ne démarrera pas.\n\nTous : les nouveaux projets seront accessibles dès leur ajout."
                .takeUnless { main }
        AgentSection.Skills ->
            "Seules les skills globales et celles des projets autorisés peuvent être choisies. S’applique aux prochaines exécutions."
                .takeUnless { main }
        AgentSection.Mcp ->
            "L’accès réel combine les connexions accordées ici et les outils activés sur chaque connexion. S’applique aux prochaines exécutions.\n\nToutes : les nouvelles connexions MCP seront accessibles dès leur ajout."
                .takeUnless { main }
        AgentSection.Sandbox ->
            "Un mode plus strict bloque les exécutions en file qui demandaient plus."
        AgentSection.Engine ->
            if (agent.provider == ACP)
                "Cet agent utilise uniquement le compte de l’instance ACP choisie."
            else
                "Utilise le pool partagé de comptes ${providerLabel(agent.provider)} de l’installation. Ce n’est pas une permission."
        AgentSection.People ->
            "Les personnes que vous autorisez ici peuvent démarrer des conversations avec $name, les poursuivre et les orienter, répondre à ses questions et programmer cet agent. Tout le monde dans l’installation voit toujours chaque conversation et peut mettre en pause ou arrêter le travail.\n\nLes changements s’appliquent tout de suite ; les messages qu’un membre a déjà mis en file partent quand même, sauf s’ils en sont retirés. Un membre sans accès continue de lire les conversations ; ses programmations sur cet agent sont suspendues jusqu’au retour de l’accès."
        else -> null
    }
}

@Composable
internal fun ProjectsSection(
    access: AccessPolicy,
    projects: List<Project>,
    chooseAll: (Boolean) -> Unit,
    change: ((AccessPolicy) -> AccessPolicy) -> Unit,
) {
    ScopeChoice(access.projects == null, false, chooseAll)
    if (access.projects == null) return
    val selected = access.projects
    val items =
        projects.map { ChoiceItem(it.id, it.name, it.path) } +
            selected
                .filter { id -> projects.none { it.id == id } }
                .map { ChoiceItem(it, it, missing = true) }
    ChooseList(
        items,
        selected,
        "Rechercher un projet",
        { list ->
            change { it.copy(projects = list) }
        },
    )
}

@Composable
internal fun SkillsSection(
    access: AccessPolicy,
    skills: List<Skill>,
    projects: List<Project>,
    change: ((AccessPolicy) -> AccessPolicy) -> Unit,
) {
    val choosable = choosableSkills(skills, access)
    ScopeChoice(access.skills == null, true) { all ->
        // Choosing starts with no skill selected, as on the web.
        change { it.copy(skills = if (all) null else it.skills ?: emptyList()) }
    }
    if (access.skills == null) {
        Note("${choosable.size} disponibles")
        return
    }
    val selected = access.skills
    val items =
        choosable.map { ChoiceItem(skillKey(it), skillLabel(it, projects), it.description) } +
            selected
                .filter { key -> choosable.none { skillKey(it) == key } }
                .map { key ->
                    val exists = skills.any { skillKey(it) == key }
                    ChoiceItem(
                        key,
                        skillKeyLabel(key, projects),
                        unavailable = if (exists) "Son projet n’est pas autorisé." else null,
                        missing = !exists,
                    )
                }
    ChooseList(
        items,
        selected,
        "Rechercher une skill",
        { list ->
            change { it.copy(skills = list) }
        },
    )
}

@Composable
internal fun McpTools(
    mcp: Mcp,
    access: AccessPolicy,
    change: ((AccessPolicy) -> AccessPolicy) -> Unit,
) {
    var open by rememberSaveable(mcp.id) { mutableStateOf(false) }
    val enabled = mcp.tools.filter { mcp.enabledTools == null || it.name in mcp.enabledTools }
    val chosen = access.mcpTools[mcp.id]
    Column(Modifier.padding(start = 12.dp)) {
        TextButton(onClick = { open = !open }) {
            Text(
                "Outils : " +
                    if (chosen == null) "tous les outils activés"
                    else
                        "${enabled.size} activés sur la connexion · ${chosen.count { name -> enabled.any { it.name == name } }} choisis"
            )
        }
        if (open) {
            Toggle("Tous les outils activés de « ${mcp.name} »", chosen == null) { all ->
                change {
                    it.copy(
                        mcpTools =
                            build.cairn.contracts.McpTools(
                                if (all) it.mcpTools - mcp.id
                                // Choosing starts with no tool selected, as on the web.
                                else it.mcpTools + (mcp.id to emptyList())
                            )
                    )
                }
            }
            if (chosen != null)
                enabled.forEach { tool ->
                    Toggle(tool.title ?: tool.name, tool.name in chosen) { on ->
                        change {
                            val old = it.mcpTools[mcp.id].orEmpty()
                            it.copy(
                                mcpTools =
                                    build.cairn.contracts.McpTools(
                                        it.mcpTools +
                                            (mcp.id to if (on) old + tool.name else old - tool.name)
                                    )
                            )
                        }
                    }
                }
            if (enabled.isEmpty())
                Note("Testez la connexion depuis Espace › Connexions pour découvrir ses outils.")
        }
    }
}

@Composable
internal fun McpSection(
    access: AccessPolicy,
    mcps: List<Mcp>,
    openMcps: () -> Unit,
    change: ((AccessPolicy) -> AccessPolicy) -> Unit,
) {
    ScopeChoice(access.mcps == null, true) { all ->
        change {
            it.copy(
                // Choosing starts with no connection selected, as on the web.
                mcps = if (all) null else it.mcps ?: emptyList()
            )
        }
    }
    if (access.mcps == null) {
        if (mcps.isEmpty()) Note("Les nouvelles connexions MCP seront accessibles dès leur ajout.")
        mcps.forEach { mcp ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(mcp.name, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                if (!mcp.enabled)
                    ToneChip(PluginBadge("Désactivée sur l’installation", PluginTone.WARNING))
            }
            McpTools(mcp, access, change)
        }
        return
    }
    val selected = access.mcps
    if (mcps.isEmpty()) {
        Empty("Aucune connexion MCP", "Ajoutez une connexion pour la proposer à vos agents.")
        TextButton(onClick = openMcps) { Text("Ouvrir les serveurs MCP ›") }
    }
    val items =
        mcps.map {
            ChoiceItem(
                it.id,
                it.name,
                it.url.ifBlank { it.command },
                unavailable = if (it.enabled) null else "Désactivée sur l’installation.",
            )
        } +
            selected
                .filter { id -> mcps.none { it.id == id } }
                .map { ChoiceItem(it, it, missing = true) }
    ChooseList(
        items,
        selected,
        "Rechercher une connexion",
        { list ->
            // Tool choices stay in the draft: granting the connection again restores them.
            change { it.copy(mcps = list) }
        },
    ) { item, checked ->
        mcps.find { it.id == item.id }?.let { if (checked) McpTools(it, access, change) }
    }
}

@Composable
internal fun RadioRow(
    label: String,
    detail: String,
    selected: Boolean,
    enabled: Boolean = true,
    help: String? = null,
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
            Text(
                label,
                style = MaterialTheme.typography.bodyLarge,
                color =
                    if (enabled) MaterialTheme.colorScheme.onSurface
                    else MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (detail.isNotBlank()) Note(detail)
        }
        if (help != null) HelpTip(label, help)
    }
}

@Composable
internal fun SwitchRow(
    label: String,
    detail: String,
    checked: Boolean,
    enabled: Boolean = true,
    power: Boolean = false,
    description: String = label,
    help: String? = null,
    change: (Boolean) -> Unit,
) {
    val (_, powerContent) = powerColors()
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 56.dp)
            .toggleable(
                value = checked,
                enabled = enabled,
                role = Role.Switch,
                onValueChange = change,
            )
            .semantics(mergeDescendants = true) { contentDescription = description }
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                label,
                style = MaterialTheme.typography.bodyLarge,
                color =
                    if (enabled) MaterialTheme.colorScheme.onSurface
                    else MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (detail.isNotBlank()) Note(detail)
        }
        // At the end, clear of the middle of the row, which presses the switch.
        if (help != null) HelpTip(label, help) else Spacer(Modifier.width(12.dp))
        Switch(
            checked,
            null,
            enabled = enabled,
            colors =
                if (power)
                    SwitchDefaults.colors(
                        checkedTrackColor = powerContent,
                        checkedBorderColor = powerContent,
                    )
                else SwitchDefaults.colors(),
        )
    }
}

internal fun nodeStatus(node: ExecutionNode): PluginBadge =
    when {
        node.local -> PluginBadge("En ligne", PluginTone.OK)
        node.status == "offline" -> PluginBadge("Hors ligne", PluginTone.WARNING)
        node.maintenance != null || (node.status == "online" && !node.executionReady) ->
            PluginBadge("Runtime à mettre à jour", PluginTone.WARNING)
        !node.accepting -> PluginBadge("N’accepte pas de travaux", PluginTone.MUTED)
        else -> PluginBadge("En ligne", PluginTone.OK)
    }

@Composable
internal fun NodesSection(
    agent: Agent,
    nodes: List<ExecutionNode>,
    loaded: Boolean,
    failed: Boolean,
    retry: () -> Unit,
    change: ((Agent) -> Agent) -> Unit,
) {
    val access = agent.access
    // Without the machine list, any change could restrict the agent to the current runner.
    val editable = loaded && !failed
    if (!loaded && !failed) LinearProgressIndicator(Modifier.fillMaxWidth())
    if (failed)
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                "Impossible de charger les machines. Leurs accès ne peuvent pas être modifiés pour l’instant.",
                Modifier.weight(1f),
                color = MaterialTheme.colorScheme.error,
            )
            TextButton(onClick = retry) { Text("Réessayer") }
        }
    val native = access.backend == NATIVE_BACKEND
    val automatic = access.backend == "auto"
    // Only machines of the agent's backend can run it; the current runner is a VM runner.
    val choices = agent.nodeChoices(nodes)
    val selectionTooLarge =
        access.nodes == null && choices.explicitNodeIds(agent.id).size > MAX_AGENT_NODES
    val runLimit = access.nodes?.size == MAX_AGENT_NODES
    val exclusiveLimit = agent.exclusiveNodes.size == MAX_AGENT_NODES
    val priorityLimit = agent.nodePriorities.size == MAX_AGENT_NODES

    val acp = agent.provider == ACP
    if (acp)
        Note(
            if (agent.grokBuild) "Grok Build fonctionne sur Linux x86-64 en VM ou en natif."
            else "ACP nécessite une VM Firecracker Linux x86-64."
        )
    SwitchRow(
        "Choix automatique · VM ou natif",
        "Peut utiliser un hôte natif, moins isolé qu’une VM",
        automatic,
        enabled = editable && (!acp || automatic),
        help =
            "Les nouvelles conversations suivent les priorités de cet agent, puis les autres machines autorisées disponibles. Les conversations existantes gardent leur environnement jusqu’à une migration explicite.",
    ) { on ->
        change { it.withBackend(if (on) "auto" else VM_BACKEND) }
    }
    if (!automatic)
        SwitchRow(
            "Exécution native sur l’hôte",
            if (native) "Isolation plus faible qu’une VM" else "Dans une VM Firecracker isolée.",
            native,
            enabled = editable && (!acp || agent.grokBuild || native),
            power = true,
            help =
                "Partage le GPU et les outils de l’hôte, avec une isolation plus faible qu’une VM. Chaque machine doit aussi autoriser les personnes qui dirigent cet agent.",
        ) { on ->
            change { it.withBackend(on) }
        }
    Explained(
        "Priorités de cet agent",
        "Première machine autorisée disponible, puis les suivantes. Une priorité ne donne aucun droit d’accès.\n\nGlissez une poignée sur une autre machine, ou utilisez Monter et Descendre.",
    ) {
        Text(
            "Priorités de cet agent",
            Modifier.weight(1f, fill = false),
            style = MaterialTheme.typography.titleSmall,
        )
    }
    NodePriorityList(
        ids = agent.nodePriorities,
        name = { id ->
            choices.find { it.id == id }?.name ?: nodes.find { it.id == id }?.name ?: id
        },
        enabled = editable,
        reorder = { order -> change { it.copy(nodePriorities = order) } },
        remove = { id -> change { it.copy(nodePriorities = it.nodePriorities - id) } },
    )
    if (priorityLimit) Note("La liste des priorités est limitée à $MAX_AGENT_NODES machines.")
    choices
        .filter { it.id !in agent.nodePriorities }
        .forEach { node ->
            TextButton(
                enabled = editable && access.runsOn(node.id) && !priorityLimit,
                onClick = { change { it.withNodePriority(node.id) } },
            ) {
                Text("Prioriser ${node.name}")
            }
        }
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    SwitchRow(
        if (automatic) "Toutes les machines, y compris futures"
        else if (native) "Toutes les machines natives, y compris futures"
        else "Toutes les machines VM, y compris futures",
        "",
        access.nodes == null,
        enabled = editable && !selectionTooLarge,
        help =
            if (native || automatic)
                "Chaque machine doit aussi activer l’exécution native et autoriser toutes les personnes qui dirigent la conversation. Une machine en mode administrateur demande votre validation sur sa fiche : l’accès à toutes les machines ne donne jamais root sans le dire."
            else "Les nouvelles machines seront utilisables par cet agent dès leur inscription.",
    ) { all ->
        change { it.withAllNodes(all, nodes) }
    }
    if (selectionTooLarge)
        Note(
            "La sélection individuelle est limitée à $MAX_AGENT_NODES machines. Les machines actuelles dépassent cette limite."
        )
    if (runLimit)
        Note(
            "Vous avez sélectionné $MAX_AGENT_NODES machines. Retirez-en une pour en ajouter une autre."
        )
    if (exclusiveLimit)
        Note("Les réservations exclusives sont limitées à $MAX_AGENT_NODES machines.")
    if (native && loaded && choices.isEmpty())
        Note(
            "Aucune machine native. Inscrivez-en une avec l’exécution native depuis Espace › Machines."
        )
    if (!loaded) {
        // The machines are unknown: what the agent holds is listed as saved, read-only.
        Note(
            when {
                access.nodes == null ->
                    if (native) "Exécution autorisée sur toutes les machines natives de confiance."
                    else "Exécution autorisée sur toutes les machines VM."
                access.nodes.isEmpty() -> "Exécution autorisée sur aucune machine."
                else -> "Exécution autorisée sur : ${access.nodes.joinToString(", ")}"
            }
        )
        if (agent.exclusiveNodes.isNotEmpty())
            Note("Réservation exclusive sur : ${agent.exclusiveNodes.joinToString(", ")}")
    }
    if (loaded)
        agent.unusableNodes(nodes).forEach { held ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    if (held.otherBackend) "« ${held.name} » · autre mode d’exécution"
                    else "Machine supprimée ou révoquée",
                    Modifier.weight(1f),
                )
                ToneChip(
                    if (held.otherBackend) PluginBadge("Indisponible", PluginTone.ATTENTION)
                    else PluginBadge("Introuvable", PluginTone.ATTENTION)
                )
                TextButton(
                    onClick = { change { it.withNodeRun(held.id, false) } },
                    modifier =
                        Modifier.semantics {
                            contentDescription = "Retirer ${held.name ?: held.id}"
                        },
                ) {
                    Text("Retirer")
                }
            }
        }
    Explained(
        "Exécuter ou suspendre les autres",
        "Exécuter : ses conversations peuvent démarrer ou être déplacées sur cette machine et partagent ses slots et budgets avec les autres agents.\n\nRéserver en exclusivité : pendant un travail intensif, l’agent peut suspendre toutes les autres conversations de la machine, pour 15 minutes par demande et 1 heure au total avec les renouvellements. Elles reprennent automatiquement. Ce droit exige le droit d’exécuter.\n\nCes droits s’appliquent immédiatement, y compris dans les conversations en cours, et ne bloquent jamais le travail en file.",
    ) {
        Text(
            "Exécuter ou suspendre les autres",
            Modifier.weight(1f, fill = false),
            style = MaterialTheme.typography.titleSmall,
        )
    }
    val query =
        key(access.backend) {
            choiceQuery("Rechercher une machine ou un tag", if (loaded) choices.size else 0)
        }
    (if (loaded) choices else emptyList())
        .filter {
            query.isEmpty() ||
                "${it.name} ${it.tags.joinToString(" ")} ${it.capabilities.os}"
                    .contains(query, true)
        }
        .forEach { node ->
            val runs = access.runsOn(node.id)
            val exclusive = node.id in agent.exclusiveNodes
            Column(
                Modifier.fillMaxWidth().testTag("agent-node-${node.id}"),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Row(
                    Modifier.padding(top = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        node.name,
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Spacer(Modifier.width(8.dp))
                    ToneChip(nodeStatus(node))
                }
                val facts =
                    (node.tags +
                            listOfNotNull(
                                node.capabilities.os.ifBlank { null },
                                if (node.local) null else "${node.capabilities.cpu} CPU",
                            ))
                        .joinToString(" · ")
                if (facts.isNotBlank()) Note(facts)
                val administrator = node.nativeModeRequest?.mode == "administrator"
                if (administrator)
                    Note(
                        if (node.windows) "⚠ Donne les droits administrateur sur l’ordinateur réel."
                        else "⚠ Donne sudo sans mot de passe sur l’hôte réel.",
                        "Natif administrateur · ${node.name}",
                        if (node.windows)
                            "Natif administrateur : accorder l’accès donne les droits administrateur sur l’ordinateur réel. Un administrateur peut lire les fichiers et identifiants locaux, modifier les services et contourner les limites coopératives. Retirer l’accès ne restaure pas la machine."
                        else
                            "Natif administrateur : accorder l’accès donne sudo sans mot de passe sur l’hôte réel. Root peut lire les fichiers et identifiants locaux, modifier les services et contourner les limites coopératives. Le retour en protégé ne restaure pas la machine.",
                    )
                SwitchRow(
                    "Exécuter ses conversations",
                    if (administrator && agent.id !in node.nativeReviewedAgents)
                        "Accès administrateur à examiner par le propriétaire"
                    else if (access.nodes == null) "Inclus dans « Toutes les machines »" else "",
                    runs,
                    enabled = editable && access.nodes != null && (runs || !runLimit),
                    power = administrator,
                    description = "Exécuter ses conversations sur ${node.name}",
                ) { on ->
                    change { it.withNodeRun(node.id, on) }
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                SwitchRow(
                    "Réserver en exclusivité",
                    if (runs) "Suspend les autres conversations"
                    else "Nécessite le droit d’exécuter",
                    exclusive,
                    enabled = editable && runs && (exclusive || !exclusiveLimit),
                    power = true,
                    description = "Réserver ${node.name} en exclusivité",
                ) { on ->
                    change { it.withExclusive(node.id, on) }
                }
                if (exclusive && !runs)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Note("Inactif : ne peut pas s’exécuter ici.", Modifier.weight(1f))
                        TextButton(onClick = { change { it.withExclusive(node.id, false) } }) {
                            Text("Retirer")
                        }
                    }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            }
        }
    if (nodes.isNotEmpty())
        agent.exclusiveNodes
            .filter { id -> id != LOCAL_NODE_ID && choices.none { it.id == id } }
            .forEach { id ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("Machine supprimée ou révoquée", Modifier.weight(1f))
                    ToneChip(PluginBadge("Introuvable", PluginTone.ATTENTION))
                    TextButton(onClick = { change { it.withExclusive(id, false) } }) {
                        Text("Retirer")
                    }
                }
            }
}

@Composable
internal fun SandboxSection(
    value: String,
    backend: String,
    acp: Boolean = false,
    change: (String) -> Unit,
) {
    if (acp) Note("ACP ne prend en charge que le mode YOLO.")
    SANDBOX_CHOICES.forEach { (key, label, effect) ->
        if (acp && key != "yolo") return@forEach
        val description =
            when {
                key != "yolo" || backend == VM_BACKEND -> effect
                backend == "auto" -> "Droits de la machine choisie"
                else -> "Droits de l’hôte"
            }
        val help =
            when {
                key != "yolo" || backend == VM_BACKEND -> null
                backend == "auto" ->
                    "Les droits suivent la machine choisie : VM privée ou hôte natif de confiance."
                else ->
                    "Processus natif. Les droits de l’hôte suivent son mode protégé ou administrateur confirmé."
            }
        RadioRow(label, description, value == key, help = help) { change(key) }
    }
}

private fun formatBrowserProfileBytes(bytes: Long): String =
    when {
        bytes < 1024L -> "$bytes o"
        bytes < 1024L * 1024L -> String.format(java.util.Locale.US, "%.1f Kio", bytes / 1024.0)
        else -> String.format(java.util.Locale.US, "%.1f Mio", bytes / (1024.0 * 1024.0))
    }

@Composable
internal fun PowersSection(
    agent: Agent,
    creating: Boolean,
    saving: Boolean,
    nodes: List<ExecutionNode>,
    nodesLoaded: Boolean,
    browserProfile: build.cairn.contracts.AgentBrowserProfile?,
    browserProfileLoading: Boolean,
    browserProfileError: String?,
    deletingBrowserProfile: Boolean,
    onDeleteBrowserProfile: () -> Unit,
    open: (AgentSection) -> Unit,
    change: ((AccessPolicy) -> AccessPolicy) -> Unit,
) {
    val access = agent.access
    val (container, content) = powerColors()
    Column(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(container.copy(alpha = 0.5f))
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Explained(
            "Droits élevés",
            "Seul le propriétaire peut autoriser cet agent à transmettre les droits administrateur natifs et gérer les accès des comptes.",
        ) {
            Text(
                "Droits élevés",
                Modifier.weight(1f, fill = false),
                color = content,
                style = MaterialTheme.typography.titleSmall,
            )
        }
        SwitchRow(
            "Gérer l’installation Cairn",
            "Gère tous les agents, projets, skills, MCP et conversations, et peut transmettre ses droits à d’autres agents, qui les gardent si vous le désactivez",
            access.installation,
            enabled = !saving && access.agentAdministration != true,
            power = true,
            help =
                "Gérer les projets, skills, connexions MCP et conversations de toute l’installation, même avec des accès restreints. Dans une conversation directe dont vous êtes le seul auteur, cet agent peut créer des agents et transmettre ses propres droits, y compris les identifiants de plugins, aux agents inactifs utilisés uniquement par vous et vos règles. Les droits accordés restent en place après révocation.",
        ) { on ->
            change { it.copy(installation = on) }
        }
        SwitchRow(
            "Accorder les droits administrateur natifs",
            "Peut aussi accorder sudo sans mot de passe sur les machines approuvées",
            access.agentAdministration == true,
            enabled = !saving && access.installation,
            power = true,
            help =
                "Nécessite la gestion de l’installation. Dans une conversation directe dont vous êtes le seul auteur, cet agent peut aussi accorder sudo sans mot de passe sur les machines natives approuvées. Ce mode limite toutes les modifications aux agents dont il couvre les accès. Le retrait de ce pouvoir laisse les droits déjà accordés en place.",
        ) { on ->
            change { it.copy(agentAdministration = on) }
        }
        SwitchRow(
            "Déléguer des tâches",
            "Peut lancer d’autres conversations avec ses accès",
            access.delegation == true,
            enabled = !saving,
            power = true,
            help =
                "Confier des tâches d’une conversation à de nouvelles conversations qui lui rendent compte, sur tout agent de code et modèle. Chacune s’exécute en tant que cet agent, ou qu’un agent dont il couvre les accès, dans son propre espace de travail. Les agents autorisés peuvent déléguer à leur tour. Par défaut, tout l’arbre partage une limite de 5 tâches déléguées simultanées. Arrêter une tâche arrête aussi ses sous-tâches actives.",
        ) { on ->
            change { it.copy(delegation = on) }
        }
        SwitchRow(
            "Navigateur (Patchright)",
            "Peut lire les sessions des sites où il est connecté",
            access.browser,
            enabled = !saving,
            power = true,
            help =
                "Fournit le serveur MCP géré cairn_browser (Chrome Patchright) par défaut en VM Firecracker et sur machine native, avec un profil persistant chiffré partagé entre les conversations de cet agent. L’agent peut saisir tout texte, mots de passe compris ; les identifiants rangés dans 1Password ou dans un fichier sont saisis par Cairn sans lui être montrés, et l’agent peut tenter de résoudre lui-même les CAPTCHA avec les outils du navigateur. L’agent peut exécuter du JavaScript dans les pages et donc lire les cookies et le stockage web des sites où son profil est connecté.",
        ) { on ->
            change { it.copy(browser = on) }
        }
    }
    if (!creating) {
        Panel {
            Explained(
                "Profil navigateur persistant",
                "Les cookies et données de session sont chiffrés, puis enregistrés à la fermeture de la session navigateur.",
            ) {
                Text(
                    "Profil navigateur persistant",
                    Modifier.weight(1f, fill = false),
                    style = MaterialTheme.typography.titleMedium,
                )
            }
            Text(
                when {
                    browserProfileLoading -> "Vérification du profil…"
                    browserProfileError != null -> browserProfileError
                    browserProfile?.hasProfile == true ->
                        buildList {
                                add(
                                    "Archive chiffrée : ${formatBrowserProfileBytes(browserProfile.sizeBytes)}"
                                )
                                browserProfile.updatedAt?.let { updated ->
                                    add(
                                        "mis à jour le ${java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.SHORT, java.text.DateFormat.SHORT).format(java.util.Date(updated))}"
                                    )
                                }
                                if (browserProfile.inUse) add("en cours d’utilisation")
                            }
                            .joinToString(" · ")
                    browserProfile?.inUse == true ->
                        "Première session en cours d’utilisation, enregistrée à sa fermeture."
                    else -> "Aucun profil enregistré."
                }
            )
            if (browserProfile?.hasProfile == true) {
                OutlinedButton(
                    onClick = onDeleteBrowserProfile,
                    enabled = !browserProfile.inUse && !deletingBrowserProfile,
                ) {
                    Text(if (deletingBrowserProfile) "Suppression…" else "Supprimer le profil")
                }
            }
        }
    }
    val exclusive = agent.effectiveExclusive(nodes)
    Panel {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                "Réservation exclusive",
                Modifier.weight(1f),
                style = MaterialTheme.typography.titleMedium,
            )
            if (exclusive.isNotEmpty())
                PowerChip(if (exclusive.size == 1) "1 machine" else "${exclusive.size} machines")
        }
        Text(
            when {
                !nodesLoaded -> NOT_LOADED
                exclusive.isEmpty() -> "Aucune machine"
                else -> "Accordée sur ${exclusive.joinToString(", ") { it.name }}"
            }
        )
        TextButton(onClick = { open(AgentSection.Nodes) }) { Text("Régler par machine ›") }
    }
    Panel {
        Explained(
            "Toujours disponible",
            "Publier des livrables (y compris en lien public), attendre un délai ou une condition, voir ses machines et y déplacer la conversation, rendre compte du résultat.",
        ) {
            Text(
                "Toujours disponible",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleMedium,
            )
        }
        Note("Livrables (même en lien public), attente, machines et compte rendu")
    }
}

@Composable
internal fun IdentitySection(
    vm: CairnViewModel,
    state: Workspace,
    saved: Agent,
    agent: Agent,
    creating: Boolean,
    enabled: Boolean,
    update: ((Agent) -> Agent) -> Unit,
) {
    Field("Nom", agent.name, { value -> update { it.copy(name = value) } }, enabled = enabled)
    Field(
        "Description",
        agent.description,
        { value -> update { it.copy(description = value) } },
        3,
        enabled = enabled,
    )
    Field(
        "Instructions",
        agent.instructions,
        { value -> update { it.copy(instructions = value) } },
        6,
        enabled = enabled,
    )
    if (!creating) AgentPortraitEditor(vm, state, saved) else Note("Portrait : après la création")
}

@Composable
internal fun EngineSection(
    vm: CairnViewModel,
    state: Workspace,
    agent: Agent,
    update: ((Agent) -> Agent) -> Unit,
    configurationEnabled: Boolean,
    saved: Agent?,
    startingFallback: MutableState<Boolean>,
    resources: AgentResources,
    open: (AgentSection) -> Unit,
    openConnections: () -> Unit,
    configuration: () -> Unit,
) {
    ModelPicker(
        state.modelCatalog(agent.provider),
        agent.model,
        agent.reasoning,
        defaultModel = agent.codingAgentDefaults?.get(agent.provider)?.model.orEmpty(),
        defaultReasoning = agent.codingAgentDefaults?.get(agent.provider)?.reasoning.orEmpty(),
        defaultSpeed = agent.codingAgentDefaults?.get(agent.provider)?.speed.orEmpty(),
        inherit = agent.revision.isNotEmpty(),
        enabled = !state.busy,
        refresh = { vm.refreshModels(agent.provider) },
        provider = agent.provider,
        changeProvider = { provider ->
            val previous = saved?.takeIf { it.provider == provider }
            if (provider == ACP) startingFallback.value = false
            update {
                it.copy(
                    provider = provider,
                    model = previous?.model.orEmpty(),
                    reasoning = previous?.reasoning.orEmpty(),
                    speed = previous?.speed.orEmpty(),
                )
            }
        },
        field = true,
        speed = agent.speed,
        changeSpeed = { speed -> update { it.copy(speed = speed) } },
        catalogs = state.modelCatalogs,
        searchCatalog = { vm.refreshModels(it) },
        savedProvider = saved?.provider,
        requireConnection = agent.provider != saved?.provider,
        refreshCatalog = { vm.refreshModels(it, availabilityOnly = true) },
        // Connections is pushed on the navigation stack, so Back restores the saved draft.
        openConnections = openConnections,
    ) { model, reasoning ->
        update { it.copy(model = model, reasoning = reasoning) }
    }
    if (agent.provider == ACP) {
        Note(ACP_COMPATIBILITY)
        val targets = agent.acpTargets(resources.nodes)
        Note(
            if (!resources.nodesLoaded) "Compatibilité des machines indisponible."
            else
                "Machines autorisées avec cette cible · ${targets.joinToString { it.name }.ifBlank { "aucune confirmée" }}"
        )
        if (
            agent.access.backend != VM_BACKEND &&
                !(agent.grokBuild && agent.access.backend == NATIVE_BACKEND)
        )
            TextButton(onClick = { open(AgentSection.Nodes) }) {
                Text(if (agent.grokBuild) "Choisir les machines" else "Choisir les machines VM")
            }
        if (agent.access.sandbox != "yolo")
            TextButton(onClick = { open(AgentSection.Sandbox) }) {
                Text("Vérifier le mode d’exécution")
            }
        if (agent.chosenFallback != null)
            TextButton(
                onClick = { update { withFallback(it, saved, null) } },
                enabled = !state.busy,
            ) {
                Text("Supprimer le modèle de secours")
            }
        return
    }
    FallbackChoice(vm, state, agent, saved, startingFallback, openConnections) { choose ->
        update { withFallback(it, saved, choose(it.chosenFallback)) }
    }
    Explained(
        "Configuration native",
        "Contexte, fonctionnalités natives et options avancées.",
    ) {
        OutlinedButton(
            onClick = configuration,
            enabled = configurationEnabled,
            modifier = Modifier.weight(1f, fill = false),
        ) {
            Text("Configuration native")
        }
    }
    if (!configurationEnabled) Note("Enregistrez l’agent avant d’ouvrir sa configuration native.")
}

/**
 * Gives the agent a second model once [starting]. It belongs to the page: the connections checked
 * first may answer after the reader has left the section.
 */
@Composable
internal fun StartFallback(
    vm: CairnViewModel,
    state: Workspace,
    agent: Agent,
    starting: MutableState<Boolean>,
    editable: Boolean,
    start: (AgentFallback) -> Unit,
) {
    val yolo = agent.access.sandbox == "yolo"
    val candidates = fallbackCandidates(agent.provider, yolo)
    val catalogs by rememberUpdatedState(state.modelCatalogs)
    val canStart by rememberUpdatedState(editable)
    LaunchedEffect(starting.value, candidates) {
        if (!starting.value) return@LaunchedEffect
        // An account may have been added or removed since the catalogs were read.
        val checked = candidates.map { provider ->
            async { vm.refreshModels(provider, availabilityOnly = true)?.let { provider to it } }
        }
        val connections = catalogs + checked.awaitAll().filterNotNull()
        // The draft takes no change while it is reviewed or saved.
        snapshotFlow { canStart }.first { it }
        start(AgentFallback(provider = suggestedFallback(agent.provider, connections, yolo)))
        starting.value = false
    }
}

/** The agent's second model: on or off, then which one. */
@Composable
private fun FallbackChoice(
    vm: CairnViewModel,
    state: Workspace,
    agent: Agent,
    saved: Agent?,
    starting: MutableState<Boolean>,
    openConnections: () -> Unit,
    change: ((AgentFallback?) -> AgentFallback?) -> Unit,
) {
    val fallback = agent.chosenFallback
    SwitchRow(
        "Modèle de secours",
        "Prend le relais quand aucun compte ne peut utiliser le premier.",
        fallback != null || starting.value,
        enabled = !state.busy,
        help =
            "Utilisé quand aucun compte ne peut utiliser le premier modèle : sa limite d’utilisation est atteinte, ses comptes sont déconnectés ou en pause, ou aucun ne le propose. Une tâche change de modèle avant de commencer, ou en cours de route quand son quota s’épuise.\n\nLa conversation reste ensuite sur ce modèle jusqu’à ce que vous choisissiez de revenir. Les nouvelles conversations commencent sur le premier modèle.",
    ) { on ->
        starting.value = on && saved?.chosenFallback == null
        if (!starting.value) change { if (on) saved?.chosenFallback else null }
    }
    val provider = fallback?.provider ?: return
    val defaults = agent.codingAgentDefaults?.get(provider)
    ModelPicker(
        state.modelCatalog(provider),
        fallback.model,
        fallback.reasoning,
        defaultModel = defaults?.model.orEmpty(),
        defaultReasoning = defaults?.reasoning.orEmpty(),
        defaultSpeed = defaults?.speed.orEmpty(),
        inherit = agent.revision.isNotEmpty(),
        enabled = !state.busy,
        refresh = { vm.refreshModels(provider) },
        provider = provider,
        changeProvider = { next ->
            change {
                saved?.chosenFallback?.takeIf { it.provider == next }
                    ?: AgentFallback(provider = next)
            }
        },
        field = true,
        fallback = true,
        speed = fallback.speed,
        changeSpeed = { speed -> change { it?.copy(speed = speed) } },
        catalogs = state.modelCatalogs,
        searchCatalog = { vm.refreshModels(it) },
        savedProvider = saved?.chosenFallback?.provider,
        requireConnection = provider != saved?.chosenFallback?.provider,
        refreshCatalog = { vm.refreshModels(it, availabilityOnly = true) },
        openConnections = openConnections,
    ) { model, reasoning ->
        change { it?.copy(model = model, reasoning = reasoning) }
    }
}

/**
 * The coding agents a new fallback can start on. A second one helps most: its accounts do not share
 * the first one's limits. Antigravity only runs with [yolo] access.
 */
private fun fallbackCandidates(provider: String, yolo: Boolean) =
    codingAgents
        .filter {
            it.provider != provider && !it.requiresModel && (yolo || it.provider != "antigravity")
        }
        .map { it.provider }

internal fun suggestedFallback(
    provider: String,
    catalogs: Map<String, ModelCatalog>,
    yolo: Boolean,
): String {
    val others = fallbackCandidates(provider, yolo)
    return others.find { catalogs[it]?.connected == true } ?: others.first()
}

@Composable
internal fun AdvancedSection(
    timeout: String,
    enabled: Boolean,
    mode: String = "autonomous",
    setMode: (String) -> Unit = {},
    change: (String) -> Unit,
) {
    Text("Relances dans la conversation", style = MaterialTheme.typography.titleMedium)
    Surface(
        shape = MaterialTheme.shapes.large,
        color = MaterialTheme.colorScheme.surfaceContainer,
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 6.dp)) {
            RadioRow(
                "Autonome",
                "L’agent programme les vérifications utiles. Vous pouvez les annuler.",
                mode == "autonomous",
                enabled = enabled,
            ) {
                setMode("autonomous")
            }
            RadioRow(
                "Demander",
                "Chaque proposition attend votre confirmation.",
                mode == "ask",
                enabled = enabled,
            ) {
                setMode("ask")
            }
            RadioRow(
                "Désactivé",
                "Vous seul pouvez programmer une relance.",
                mode == "disabled",
                enabled = enabled,
            ) {
                setMode("disabled")
            }
        }
    }
    Text("Durée d’exécution", style = MaterialTheme.typography.titleMedium)
    val minutes = timeout.trim().toIntOrNull()
    SwitchRow("Sans limite de temps", "", minutes == 0, enabled = enabled) {
        change(if (it) "0" else "120")
    }
    if (minutes != 0)
        Field(
            "Limite en minutes (1–720)",
            timeout,
            change,
            enabled = enabled,
            keyboardOptions = InputKeyboards.Number,
            help = "Une exécution qui dépasse cette limite est arrêtée.",
        )
}
