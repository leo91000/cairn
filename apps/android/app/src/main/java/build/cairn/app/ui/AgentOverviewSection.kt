@file:OptIn(
    androidx.compose.foundation.ExperimentalFoundationApi::class,
    ExperimentalLayoutApi::class,
    ExperimentalMaterial3Api::class,
)

package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.traversalIndex
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*

/** The page's tabs: what the agent does, what it reaches, and how it is set up. */
internal enum class AgentTab(val label: String) {
    Activity("Activité"),
    Access("Accès"),
    Settings("Réglages"),
}

internal val AgentSection.tab
    get() =
        when (this) {
            AgentSection.Identity,
            AgentSection.Engine,
            AgentSection.Sandbox,
            AgentSection.Advanced -> AgentTab.Settings
            else -> AgentTab.Access
        }

/** The way back and the page's actions, over the agent; its name comes once it scrolled away. */
@Composable
internal fun AgentHeader(
    agent: Agent,
    creating: Boolean,
    main: Boolean,
    /** The agent's own name left the screen. */
    named: Boolean,
    back: () -> Unit,
    chat: (() -> Unit)?,
    delete: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var menu by remember { mutableStateOf(false) }
    Row(
        modifier
            .fillMaxWidth()
            // Drawn over the page, yet read before it.
            .semantics {
                isTraversalGroup = true
                traversalIndex = -1f
            }
            .padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        RoundAction("Retour", CairnIcons.Back, onClick = back)
        Box(Modifier.weight(1f).heightIn(min = 48.dp), contentAlignment = Alignment.Center) {
            androidx.compose.animation.AnimatedVisibility(
                named,
                enter = androidx.compose.animation.fadeIn(),
                exit = androidx.compose.animation.fadeOut(),
            ) {
                AgentPill(agent)
            }
        }
        if (creating || (main && chat == null)) Spacer(Modifier.size(48.dp))
        else
            Box {
                RoundAction("Plus d’actions", CairnIcons.More) { menu = true }
                DropdownMenu(menu, { menu = false }) {
                    if (chat != null)
                        DropdownMenuItem(
                            text = { Text("Discuter avec cet agent") },
                            onClick = {
                                menu = false
                                chat()
                            },
                        )
                    if (!main)
                        DropdownMenuItem(
                            text = {
                                Text("Supprimer l’agent", color = MaterialTheme.colorScheme.error)
                            },
                            onClick = {
                                menu = false
                                delete()
                            },
                        )
                }
            }
    }
}

@Composable
private fun AgentPill(agent: Agent) {
    Surface(
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surface.copy(alpha = .94f),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        shadowElevation = 2.dp,
        modifier = Modifier.testTag("agent-name-pill"),
    ) {
        Row(
            Modifier.heightIn(min = 48.dp).padding(start = 12.dp, end = 18.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            AgentAvatar(agent.name.ifBlank { "?" }, agent.id, 28.dp)
            Text(
                agent.name.ifBlank { "Nouvel agent" },
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** The agent itself, in the light of its own colour. */
@Composable
internal fun AgentHero(agent: Agent, working: Boolean) {
    val halo = identityColor(agent.id)
    // A phone on its side keeps the tabs in sight.
    val short = LocalConfiguration.current.screenHeightDp < 480
    val avatar = if (short) 44.dp else 92.dp
    Column(
        Modifier.fillMaxWidth()
            .drawBehind {
                // Wider than the row: the light fades under the header and the tabs.
                val center = Offset(size.width / 2, 72.dp.toPx())
                val radius = 230.dp.toPx()
                drawCircle(
                    Brush.radialGradient(
                        listOf(halo.copy(alpha = .30f), halo.copy(alpha = .12f), Color.Transparent),
                        center,
                        radius,
                    ),
                    radius,
                    center,
                )
            }
            .padding(
                start = 64.dp,
                end = 64.dp,
                top = if (short) 6.dp else 24.dp,
                bottom = if (short) 6.dp else 16.dp,
            ),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        val name = agent.name.ifBlank { "?" }
        if (working) WorkingAvatar(name, agent.id, avatar) else AgentAvatar(name, agent.id, avatar)
        Text(
            agent.name.ifBlank { "Nouvel agent" },
            Modifier.padding(top = if (short) 4.dp else 14.dp).semantics { heading() },
            style = MaterialTheme.typography.headlineMedium,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (agent.description.isNotBlank())
            Text(
                agent.description,
                Modifier.padding(top = 2.dp),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
    }
}

@Composable
internal fun InlineError(text: String) {
    Text(
        text,
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(MaterialTheme.colorScheme.errorContainer)
            .padding(12.dp),
        color = MaterialTheme.colorScheme.onErrorContainer,
        style = MaterialTheme.typography.bodyMedium,
    )
}

/** A short line under a title or a control, with its longer explanation behind an "i". */
@Composable
internal fun Note(text: String, about: String, help: String?, modifier: Modifier = Modifier) {
    Explained(about, help, modifier) { Note(text, Modifier.weight(1f, fill = false)) }
}

@Composable
internal fun Note(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
internal fun InfoBox(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(MaterialTheme.colorScheme.secondaryContainer)
            .padding(14.dp),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSecondaryContainer,
    )
}

@Composable
internal fun PowerChip(text: String) {
    val (container, content) = powerColors()
    Pill(text, container, content)
}

@Composable
internal fun LockedChip(label: String = "🔒 Fixé") {
    Text(
        label,
        Modifier.clip(CircleShape)
            .background(MaterialTheme.colorScheme.surfaceVariant)
            .padding(horizontal = 10.dp, vertical = 4.dp),
        style = MaterialTheme.typography.labelMedium,
        fontWeight = FontWeight.SemiBold,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
    )
}

@Composable
private fun LockedNotice() {
    Explained(
        "Accès de l’agent principal",
        "L’agent principal a toujours accès à tous les projets, skills et connexions MCP, y compris futurs. Créez un autre agent pour un accès restreint.",
        Modifier.padding(top = 12.dp)
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(MaterialTheme.colorScheme.secondaryContainer)
            .padding(start = 14.dp),
    ) {
        Text(
            "L’agent principal a accès à tous les projets, skills et MCP, y compris futurs.",
            Modifier.weight(1f).padding(vertical = 14.dp),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSecondaryContainer,
        )
    }
}

@Composable
internal fun LockedSection() {
    LockedNotice()
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Tous, y compris futurs", Modifier.weight(1f))
        LockedChip()
    }
}

private fun AgentSection.icon() =
    when (this) {
        AgentSection.Projects -> CairnIcons.Folder
        AgentSection.Skills -> CairnIcons.Book
        AgentSection.Mcp -> CairnIcons.Workflow
        AgentSection.Plugins -> CairnIcons.Plug
        AgentSection.Nodes -> CairnIcons.Server
        AgentSection.Sandbox -> CairnIcons.Shield
        AgentSection.Powers -> CairnIcons.Bolt
        AgentSection.Identity -> CairnIcons.Pencil
        AgentSection.Engine -> CairnIcons.Tune
        AgentSection.Advanced -> CairnIcons.Hourglass
        AgentSection.People -> SignalIcons.Agents
    }

/** One overview row: title, effective summary with state chips, and what opens it. */
@Composable
internal fun OverviewRow(
    section: AgentSection,
    summary: String,
    locked: Boolean = false,
    error: Boolean = false,
    changed: Boolean = false,
    divider: Boolean = true,
    mark: @Composable () -> Unit = { RowMark(section.icon()) },
    chips: @Composable () -> Unit = {},
    open: () -> Unit,
) {
    val description = buildString {
        append(section.title)
        if (summary.isNotBlank()) append(", $summary")
        if (locked) append(", fixé")
        if (error) append(", à corriger")
        if (changed) append(", modifié")
    }
    if (divider) RowDivider()
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .then(
                if (locked) Modifier
                else Modifier.clickable(onClickLabel = "Ouvrir ${section.title}", onClick = open)
            )
            .semantics(mergeDescendants = true) { contentDescription = description }
            .testTag("agent-section-${section.name}")
            .heightIn(min = 64.dp)
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        mark()
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                section.title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
            )
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                chips()
                if (summary.isNotBlank())
                    Text(
                        summary,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
        }
        if (error || changed)
            Box(
                Modifier.size(8.dp)
                    .background(
                        if (error) MaterialTheme.colorScheme.error
                        else MaterialTheme.colorScheme.primary,
                        CircleShape,
                    )
            )
        if (locked) LockedChip()
        else
            Icon(
                CairnIcons.Right,
                null,
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
    }
}

/** What the page found wrong, unfolded on demand. */
@Composable
internal fun AgentIssues(issues: List<AgentIssue>, open: (AgentSection) -> Unit) {
    var showIssues by rememberSaveable { mutableStateOf(false) }
    if (issues.isNotEmpty())
        Column(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(signal.warningSoft)
                .clickable { showIssues = !showIssues }
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                "⚠ ${issuesLabel(issues.size)}",
                color = signal.warning,
                style = MaterialTheme.typography.titleSmall,
            )
            if (showIssues)
                issues.forEach { issue ->
                    Text(
                        "${issue.section.title} : ${issue.text}",
                        Modifier.fillMaxWidth()
                            .clickable(onClickLabel = "Ouvrir ${issue.section.title}") {
                                open(issue.section)
                            }
                            .padding(vertical = 4.dp),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
        }
}

/** The second model in few words; one coding agent on both sides is told by its model. */
internal fun fallbackSummary(agent: Agent): String? {
    val fallback = agent.chosenFallback ?: return null
    val provider = fallback.provider ?: return null
    val name = if (provider == agent.provider) fallback.model else providerLabel(provider)
    return name.ifBlank { null }?.let { "puis $it" }
}

@Composable
private fun AgentSettings(
    draft: AgentDraft,
    creating: Boolean,
    errors: Set<AgentSection>,
    changed: Set<AgentSection>,
    providerModels: List<CodingAgentModel>,
    open: (AgentSection) -> Unit,
) {
    val agent = draft.agent
    val access = agent.access
    Column {
        SignalSection(
            "Identité",
            help =
                "Donnez-lui un nom et un moteur, puis choisissez ses accès. Il est créé avec le bouton en bas de l’écran."
                    .takeIf { creating },
        )
        OverviewRow(
            AgentSection.Identity,
            agent.description.take(60),
            error = AgentSection.Identity in errors,
            changed = AgentSection.Identity in changed,
            divider = false,
            mark = { AgentAvatar(agent.name.ifBlank { "?" }, agent.id, 40.dp) },
        ) {
            open(AgentSection.Identity)
        }
        SignalSection("Moteur")
        OverviewRow(
            AgentSection.Engine,
            listOfNotNull(
                    providerLabel(agent.provider),
                    if (agent.provider == ACP)
                        providerModels.find { it.model == agent.model }?.displayName
                            ?: agent.model.substringAfter('/').ifBlank { "choisir une instance" }
                    else agent.model.ifBlank { "modèle par défaut" },
                    effortLabel(agent.reasoning).lowercase().takeUnless { agent.provider == ACP },
                    speedNote(agent.speed, agent.model, providerModels),
                    fallbackSummary(agent),
                )
                .joinToString(" · "),
            error = AgentSection.Engine in errors,
            changed = AgentSection.Engine in changed,
            divider = false,
            mark = { ProviderBrand(agent.provider, 40.dp) },
        ) {
            open(AgentSection.Engine)
        }
        SignalSection("Exécution")
        OverviewRow(
            AgentSection.Sandbox,
            sandboxLabel(access.sandbox),
            changed = AgentSection.Sandbox in changed,
            divider = false,
        ) {
            open(AgentSection.Sandbox)
        }
        OverviewRow(
            AgentSection.Advanced,
            listOfNotNull(
                    draft.timeout.trim().toIntOrNull()?.let(::timeoutSummary),
                    when (draft.agent.followupMode) {
                        "ask" -> "Relances à confirmer"
                        "disabled" -> "Relances désactivées"
                        else -> "Relances autonomes"
                    },
                )
                .joinToString(" · "),
            error = AgentSection.Advanced in errors,
            changed = AgentSection.Advanced in changed,
        ) {
            open(AgentSection.Advanced)
        }
    }
}

@Composable
internal fun AgentOverview(
    tab: AgentTab,
    draft: AgentDraft,
    resources: AgentResources,
    creating: Boolean,
    errors: Set<AgentSection>,
    changed: Set<AgentSection>,
    /** The selected provider's catalog, to name the ACP instance or Codex speed. */
    providerModels: List<CodingAgentModel>,
    people: AgentPeople,
    grantsLoaded: Boolean,
    grantsError: String?,
    open: (AgentSection) -> Unit,
) {
    val agent = draft.agent
    val access = agent.access
    val main = agent.id == MAIN_AGENT_ID
    if (tab == AgentTab.Settings) {
        AgentSettings(draft, creating, errors, changed, providerModels, open)
        return
    }
    if (main) LockedNotice()
    val disabledMcps =
        access.mcps.orEmpty().count { id -> resources.mcps.find { it.id == id }?.enabled == false }
    val plugins = pluginSummary(agent, resources.catalog)
    val exclusive = agent.effectiveExclusive(resources.nodes)
    Column {
        SignalSection("Ce qu’il peut utiliser")
        OverviewRow(
            AgentSection.Projects,
            selectionSummary(access.projects, resources.projects.size),
            locked = main,
            error = AgentSection.Projects in errors,
            changed = AgentSection.Projects in changed,
            divider = false,
        ) {
            open(AgentSection.Projects)
        }
        OverviewRow(
            AgentSection.Skills,
            if (main) "Toutes" else selectionSummary(access.skills, resources.skills.size, true),
            locked = main,
            error = AgentSection.Skills in errors,
            changed = AgentSection.Skills in changed,
        ) {
            open(AgentSection.Skills)
        }
        OverviewRow(
            AgentSection.Mcp,
            when {
                main || access.mcps == null -> "Toutes les connexions"
                access.mcps.isEmpty() -> "Aucune connexion"
                else -> "${access.mcps.size} connexion${if (access.mcps.size > 1) "s" else ""}"
            },
            locked = main,
            error = AgentSection.Mcp in errors,
            changed = AgentSection.Mcp in changed,
            chips = {
                if (!main && disabledMcps > 0)
                    ToneChip(
                        PluginBadge(
                            "$disabledMcps désactivée${if (disabledMcps > 1) "s" else ""}",
                            PluginTone.WARNING,
                        )
                    )
            },
        ) {
            open(AgentSection.Mcp)
        }
        OverviewRow(
            AgentSection.Plugins,
            when {
                grantsError != null -> "Indisponible"
                !grantsLoaded -> "Chargement…"
                plugins.isBlank() -> if (main) "· même pour Main" else ""
                else -> plugins
            },
            error = AgentSection.Plugins in errors || grantsError != null,
            changed = AgentSection.Plugins in changed,
            chips = {
                when {
                    grantsError != null -> ToneChip(PluginBadge("Indisponible", PluginTone.WARNING))
                    !grantsLoaded -> ToneChip(PluginBadge("Chargement…", PluginTone.MUTED))
                    plugins.isBlank() -> ToneChip(PluginBadge("Aucun accès", PluginTone.MUTED))
                }
            },
        ) {
            open(AgentSection.Plugins)
        }
        OverviewRow(
            AgentSection.Nodes,
            if (resources.nodesLoaded) nodesSummary(agent, resources.nodes) else NOT_LOADED,
            error = AgentSection.Nodes in errors,
            changed = AgentSection.Nodes in changed,
            chips = {
                if (access.backend == NATIVE_BACKEND) PowerChip(backendLabel(access.backend))
            },
        ) {
            open(AgentSection.Nodes)
        }
        SignalSection("Droits élevés")
        OverviewRow(
            AgentSection.Powers,
            when {
                !resources.nodesLoaded -> NOT_LOADED
                exclusive.isEmpty() &&
                    !access.installation &&
                    access.delegation != true &&
                    !access.browser -> "Aucun"
                exclusive.isEmpty() -> ""
                access.installation || access.delegation == true || access.browser -> ""
                else -> "· gestion désactivée"
            },
            changed = AgentSection.Powers in changed,
            divider = false,
            chips = {
                if (exclusive.isNotEmpty()) PowerChip("Exclusivité")
                if (access.agentAdministration == true)
                    PowerChip("Octroi des droits administrateur natifs")
                if (access.installation) PowerChip("Gestion de l’installation")
                if (access.delegation == true) PowerChip("Délégation de tâches")
                if (access.browser) PowerChip("Navigateur (Patchright)")
            },
        ) {
            open(AgentSection.Powers)
        }
        SignalSection("Personnes")
        val allowed = people.rows.count { it.known && it.allowed }
        OverviewRow(
            AgentSection.People,
            when {
                creating -> agentAccessOverview(emptyList())
                people.error != null -> NOT_LOADED
                !people.loaded -> "Vérification des membres qui peuvent l’utiliser…"
                else -> agentAccessOverview(people.rows)
            },
            divider = false,
            chips = {
                when {
                    people.error != null ->
                        ToneChip(PluginBadge("Indisponible", PluginTone.WARNING))
                    creating || (people.loaded && allowed == 0) ->
                        ToneChip(PluginBadge("Vous seul", PluginTone.MUTED))
                    people.loaded -> ToneChip(PluginBadge("Partagé", PluginTone.OK))
                }
            },
        ) {
            open(AgentSection.People)
        }
    }
}

@Composable
internal fun SaveBar(
    count: Int,
    creating: Boolean,
    saving: Boolean,
    errors: Map<AgentSection, String>,
    serverError: String?,
    errorSection: AgentSection?,
    conflict: Boolean,
    retryable: Boolean,
    discard: () -> Unit,
    save: () -> Unit,
    reload: () -> Unit,
    open: (AgentSection) -> Unit,
) {
    DockSurface(tag = "agent-save-bar") {
        Column(
            Modifier.padding(start = 14.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (saving) LinearProgressIndicator(Modifier.fillMaxWidth())
            serverError?.let {
                Text(it, color = MaterialTheme.colorScheme.error)
                Row {
                    if (conflict)
                        TextButton(onClick = reload, enabled = !saving) { Text("Recharger") }
                    errorSection?.let { section ->
                        TextButton(onClick = { open(section) }) { Text("Voir ${section.title}") }
                    }
                }
            }
            if (errors.isNotEmpty()) {
                val first = errors.keys.first()
                Text(
                    "À corriger : ${errors.keys.joinToString(", ") { it.title }}",
                    Modifier.clickable(onClickLabel = "Ouvrir ${first.title}") { open(first) },
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    when {
                        creating -> "● Nouvel agent"
                        count == 0 && saving -> "Enregistrement…"
                        else -> "● ${changesLabel(count)}"
                    },
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.SemiBold,
                )
                if (count > 0 || creating)
                    TextButton(onClick = discard, enabled = !saving) { Text("Annuler") }
                Button(
                    onClick = save,
                    enabled =
                        !saving &&
                            !conflict &&
                            errors.isEmpty() &&
                            (count > 0 || creating || retryable),
                ) {
                    Text(if (creating) "Créer l’agent" else "Enregistrer")
                }
            }
        }
    }
}

/** A plugin grant change: its instance, `before → after`, and details folded by default. */
@Composable
internal fun StructuredReviewLine(line: ReviewLine, index: Int) {
    var expanded by rememberSaveable(index, line.text) { mutableStateOf(false) }
    Text(
        line.title.orEmpty(),
        style = MaterialTheme.typography.titleSmall,
        fontWeight = FontWeight.SemiBold,
        color = MaterialTheme.colorScheme.onSurface,
    )
    line.change?.let {
        Text(
            it,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurface,
        )
    }
    if (line.details.isNotEmpty()) {
        Box(
            Modifier.heightIn(min = 40.dp)
                .clickable(role = Role.Button) { expanded = !expanded }
                .semantics {
                    contentDescription =
                        (if (expanded) "Masquer les détails de " else "Détails de ") +
                            line.title.orEmpty()
                },
            contentAlignment = Alignment.CenterStart,
        ) {
            Text(
                if (expanded) "Masquer les détails" else "Détails",
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.primary,
            )
        }
        if (expanded)
            line.details.forEach { detail ->
                Row {
                    Text("•  ", style = MaterialTheme.typography.bodySmall)
                    Text(
                        detail,
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
    }
}

@Composable
internal fun ReviewDialog(
    review: PendingReview,
    reapprove: Set<String>,
    saving: Boolean,
    toggle: (String, Boolean) -> Unit,
    dismiss: () -> Unit,
    confirm: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = { if (!saving) dismiss() },
        modifier = Modifier.testTag("agent-review"),
        title = { Text("Vérifier avant d’enregistrer") },
        text = {
            val audience = review.lines.filter { it.kind == ReviewKind.Audience }
            val changes = review.lines.filter { it.kind != ReviewKind.Audience }
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(
                    if (review.edited.access.installation)
                        "Vérifiez les droits que chacun peut exercer à travers cet agent. Seul le propriétaire peut lui demander d’administrer des agents."
                    else
                        "Toute personne pouvant utiliser cet agent peut exercer ses permissions à travers lui. Vérifiez ces modifications pour toutes ces personnes.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                // Who the new rights reach stays visible above the scrolling changes.
                audience.forEach { line ->
                    Column(
                        Modifier.fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(MaterialTheme.colorScheme.surface)
                            .border(
                                1.dp,
                                MaterialTheme.colorScheme.outlineVariant,
                                RoundedCornerShape(12.dp),
                            )
                            .padding(12.dp)
                            .testTag("agent-review-audience"),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        ToneChip(PluginBadge(line.kind.label, PluginTone.ATTENTION))
                        Text(line.text, style = MaterialTheme.typography.bodyMedium)
                    }
                }
                Column(
                    Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    changes.forEachIndexed { index, line ->
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            when (line.kind) {
                                ReviewKind.Power -> PowerChip(line.kind.label)
                                ReviewKind.Access ->
                                    ToneChip(PluginBadge(line.kind.label, PluginTone.OK))
                                ReviewKind.Reduction ->
                                    ToneChip(PluginBadge(line.kind.label, PluginTone.WARNING))
                                ReviewKind.Audience ->
                                    ToneChip(PluginBadge(line.kind.label, PluginTone.ATTENTION))
                            }
                            if (line.title == null)
                                Text(line.text, style = MaterialTheme.typography.bodyMedium)
                            else StructuredReviewLine(line, index)
                        }
                    }
                    review.delegations.forEach { delegation ->
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            ToneChip(PluginBadge("Effet externe", PluginTone.ATTENTION))
                            if (delegation.blocked != null) {
                                Text(
                                    "Impossible de réapprouver « ${delegation.name} » : ${delegation.blocked}",
                                    style = MaterialTheme.typography.bodyMedium,
                                )
                                Text(
                                    "Ce bot sera suspendu jusqu’à sa reconfirmation sur l’instance.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.error,
                                )
                            } else {
                                val checked = delegation.id in reapprove
                                Row(
                                    Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(
                                        value = checked,
                                        role = Role.Checkbox,
                                        enabled = !saving,
                                    ) {
                                        toggle(delegation.id, it)
                                    },
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Checkbox(checked, null)
                                    Spacer(Modifier.width(8.dp))
                                    Text(
                                        "Réapprouver les nouveaux accès pour « ${delegation.name} »",
                                        style = MaterialTheme.typography.bodyMedium,
                                    )
                                }
                                if (delegation.alreadySuspended)
                                    Text(
                                        "Déjà suspendu par une modification précédente. Ne le réapprouvez qu’après avoir vérifié ses accès actuels.",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                if (!checked)
                                    Text(
                                        "Ce bot sera suspendu jusqu’à sa reconfirmation sur l’instance.",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.error,
                                    )
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            Button(onClick = confirm, enabled = !saving) { Text("Enregistrer") }
        },
        dismissButton = {
            TextButton(onClick = dismiss, enabled = !saving) { Text("Revenir") }
        },
    )
}

/** The agent, its tabs and the chosen one, scrolling behind the way back. */
@Composable
internal fun AgentOverviewPage(
    agent: Agent,
    creating: Boolean,
    tab: AgentTab,
    choose: (AgentTab) -> Unit,
    list: LazyListState,
    working: Boolean,
    modifier: Modifier = Modifier,
    header: @Composable (named: Boolean, modifier: Modifier) -> Unit,
    issues: @Composable () -> Unit,
    /** The rows of the « Activité » tab, which shows them instead of [content]. */
    activity: AgentActivity?,
    content: @Composable () -> Unit,
) {
    var headerHeight by remember { mutableIntStateOf(0) }
    val named by remember(list) { derivedStateOf { list.firstVisibleItemIndex > 0 } }
    val unobscured = rememberUnobscured(LocalBringIntoViewSpec.current, headerHeight, headerHeight)
    Box(modifier.fillMaxWidth()) {
        CompositionLocalProvider(LocalBringIntoViewSpec provides unobscured) {
            LazyColumn(
                Modifier.fillMaxSize()
                    .testTag("agent-overview")
                    .headerBackdrop(headerHeight, MaterialTheme.colorScheme.background, list),
                state = list,
                contentPadding = PaddingValues(bottom = 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                item(key = "agent") { AgentHero(agent, working) }
                item(key = "tabs") {
                    SignalTabs(
                        AgentTab.entries
                            .filter { !creating || it != AgentTab.Activity }
                            .map { SignalTab(it, it.label) },
                        tab,
                        Modifier.widthIn(max = 560.dp).padding(horizontal = 16.dp),
                        choose,
                    )
                }
                item(key = "issues") {
                    Column(
                        Modifier.widthIn(max = 760.dp).fillMaxWidth().padding(horizontal = 20.dp)
                    ) {
                        issues()
                    }
                }
                if (activity != null) agentActivity(activity)
                else
                    item(key = "content:${tab.name}") {
                        Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) { content() }
                    }
            }
        }
        header(
            named,
            // Between the controls, a drag still scrolls the page, but a press never reaches the
            // row blurred behind them.
            Modifier.onSizeChanged { headerHeight = it.height }
                .scrollable(list, Orientation.Vertical, reverseDirection = true),
        )
    }
}
