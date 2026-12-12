@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.RunInput
import build.cairn.contracts.cancelRun

@Composable
fun RunsScreen(vm: CairnViewModel, open: (String) -> Unit) {
    var runs by remember { mutableStateOf<List<Run>>(emptyList()) }
    var status by rememberSaveable { mutableStateOf("") }
    var offset by rememberSaveable { mutableIntStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    Poll("$status/$offset", 10000) {
        try {
            runs =
                vm.api.get(
                    "/runs?limit=30&offset=$offset" +
                        (if (status.isEmpty()) "" else "&status=${segment(status)}")
                )
        } catch (e: Exception) {
            vm.report(e)
        } finally {
            loading = false
        }
    }
    LazyColumn(
        Modifier.fillMaxSize(),
        contentPadding = PaddingValues(20.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item { ScreenTitle("Journal", "Les exécutions des conversations.") }
        item {
            Row(
                Modifier.horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                listOf(
                        "" to "Toutes",
                        "running" to "En cours",
                        "queued" to "En attente",
                        "succeeded" to "Terminées",
                        "failed" to "Échecs",
                        "cancelled" to "Annulées",
                        "interrupted" to "Interrompues",
                    )
                    .forEach { (key, label) ->
                        SignalChip(label, status == key) {
                            if (status != key) {
                                status = key
                                offset = 0
                                runs = emptyList()
                                loading = true
                            }
                        }
                    }
            }
        }
        if (loading) item { LinearProgressIndicator(Modifier.fillMaxWidth()) }
        if (runs.isEmpty() && !loading)
            item {
                Empty(
                    "Aucune exécution",
                    "Les résultats correspondant à ces filtres apparaîtront ici.",
                )
            }
        items(runs, key = { it.id }) { RunCard(it, open) }
        item {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                OutlinedButton(
                    onClick = {
                        offset = (offset - 30).coerceAtLeast(0)
                        loading = true
                    },
                    enabled = offset > 0 && !loading,
                ) {
                    Text("Précédent")
                }
                OutlinedButton(
                    onClick = {
                        offset += 30
                        loading = true
                    },
                    enabled = runs.size == 30 && !loading,
                ) {
                    Text("Suivant")
                }
            }
        }
    }
}

@Composable
fun RunScreen(
    vm: CairnViewModel,
    state: Workspace,
    id: String,
    openChat: (String) -> Unit = {},
    back: () -> Unit = {},
    selected: Boolean = true,
    openRun: (String) -> Unit,
) {
    val live = rememberLive(vm, state, "/runs/${segment(id)}/stream", streaming = selected)
    val activityReader = rememberActivityReader(vm, state, "/runs/${segment(id)}/stream", live)
    val run = live.state?.run
    val waiting = run?.status == "waiting" || (run?.status == "succeeded" && run.wakeup != null)
    val pausedWait = live.state?.runConversationPaused == true
    var tab by rememberSaveable(id) { mutableIntStateOf(1) }
    // A delegated conversation can be directed through its requester, but cleanup needs
    // access to the run's own agent.
    val canCleanUpWorktree =
        run?.let { canUseAgent(state.usableAgents, it.snapshot?.agent?.id) } ?: false
    val events = live.events
    val more = live.catchingUp
    val timelineKeys = remember(id) { TimelineKeys() }
    val timeline =
        remember(events, live.entries, live.state?.artifacts, run?.wakeup) {
            deliveryTimeline(
                timelineKeys.stabilize(
                    live.history,
                    timelineEntries(events, pendingWakeup = run?.wakeup, cards = live.entries),
                ),
                live.state?.artifacts.orEmpty(),
            )
        }
    val livePlan =
        remember(timeline, run?.status) {
            if (run?.status != "running" || currentPlan(timeline) == null) null
            else timeline.lastOrNull { it.plan != null }?.key
        }
    var menu by remember { mutableStateOf(false) }
    var details by rememberSaveable(id) { mutableStateOf(false) }
    var fullscreen by rememberSaveable(id) { mutableStateOf(false) }
    BackHandler(fullscreen && selected) { fullscreen = false }
    LaunchedEffect(selected) { if (!selected) fullscreen = false }
    val focusMode = LocalFocusMode.current
    DisposableEffect(fullscreen, selected) {
        if (selected) focusMode(fullscreen)
        onDispose { if (selected) focusMode(false) }
    }
    var autoTab by rememberSaveable(id) { mutableStateOf(true) }
    var follow by rememberSaveable(id) { mutableStateOf(true) }
    var confirm by rememberSaveable(id) { mutableStateOf<String?>(null) }
    val logState = rememberLazyListState()
    val rendering = remember(id) { MarkdownRendering() }
    val positionReady =
        rememberHistoryPosition(
            vm,
            state,
            "/runs/${segment(id)}/stream",
            live,
            logState,
            tab == 1,
            follow,
            rendering,
        ) {
            follow = it
        }
    val loadOlder = rememberHistoryPaging(live, logState, selected && positionReady && tab == 1)
    LaunchedEffect(run?.id, live.synced) {
        if (autoTab && run != null && live.synced) {
            autoTab = false
            if (run.active) tab = 1
        }
    }
    val followGesture = rememberHistoryFollowGesture(logState, follow) { follow = it }
    FollowHistoryTail(
        logState,
        positionReady && follow && tab == 1 && !more,
        live.cursor,
        rendering,
        followGesture,
        lastContentIndex = timeline.lastIndex,
    )
    val tabs = listOf(1 to "Conversation", 0 to "Résultat", 2 to "Fichiers")
    ArtifactLinkHost(vm, live.state?.artifacts.orEmpty()) {
        Column(Modifier.fillMaxSize()) {
            live.error?.let { ErrorNotice(it) {} }
            run?.let { current ->
                val headerActions: @Composable RowScope.() -> Unit = {
                    if (current.stoppable || waiting)
                        ActionIcon("Arrêter", CairnIcons.Stop, !state.busy) { confirm = "cancel" }
                    Box {
                        ActionIcon("Options de l’exécution", CairnIcons.More) { menu = true }
                        DropdownMenu(menu, { menu = false }) {
                            DropdownMenuItem(
                                text = { Text("Plein écran") },
                                onClick = {
                                    menu = false
                                    fullscreen = true
                                },
                            )
                            DropdownMenuItem(
                                text = { Text("Détails de l’exécution") },
                                leadingIcon = { Icon(Icons.Default.Info, null) },
                                onClick = {
                                    menu = false
                                    autoTab = false
                                    details = true
                                },
                            )
                            DropdownMenuItem(
                                text = { Text("Ouvrir la conversation") },
                                leadingIcon = { Icon(CairnIcons.Chat, null) },
                                onClick = {
                                    menu = false
                                    openChat(current.taskId)
                                },
                            )
                        }
                    }
                }
                if (!fullscreen)
                    DetailHeader(
                        current.title,
                        "${statusLabel(runPresentationStatus(current))} · ${duration(current)}",
                        back,
                        headerActions,
                    )
                else
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            when (tab) {
                                0 -> "Résultat"
                                2 -> "Fichiers"
                                else -> "Conversation"
                            },
                            Modifier.weight(1f).padding(start = 16.dp),
                            style = MaterialTheme.typography.titleSmall,
                        )
                        ActionIcon("Quitter le plein écran", Icons.Default.Close) {
                            fullscreen = false
                        }
                    }
                val ended = current.status in listOf("failed", "interrupted", "cancelled")
                val error = current.error?.takeIf { it.isNotBlank() }
                if (error != null || ended)
                    Notice(
                        error ?: statusLabel(current.status),
                        Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                        NoticeTone.ERROR,
                        title = if (error != null && ended) statusLabel(current.status) else null,
                        maxLines = 4,
                    )
                RunWaitingReason(current, state.busy || current.cancelRequestedAt != null) {
                    vm.perform { api.cancelRun(RunInput(id)) }
                }
                if (waiting)
                    current.wakeup?.let { wakeup ->
                        Notice(
                            wakeup.reason,
                            Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                            title =
                                if (pausedWait) "Reprise programmée en pause"
                                else recordedTitle(wakeup),
                            icon = CairnIcons.Hourglass,
                            maxLines = 1,
                        )
                    }
                if (current.recoveryPending)
                    Text(
                        "Récupération en cours…",
                        Modifier.padding(horizontal = 20.dp),
                        style = MaterialTheme.typography.bodySmall,
                    )
                if (current.cancelRequestedAt != null && current.active)
                    Text(
                        "Arrêt demandé…",
                        Modifier.padding(horizontal = 20.dp),
                        style = MaterialTheme.typography.bodySmall,
                    )
                if (!fullscreen)
                    SecondaryTabRow(
                        selectedTabIndex = tabs.indexOfFirst { it.first == tab }.coerceAtLeast(0),
                        containerColor = MaterialTheme.colorScheme.background,
                    ) {
                        tabs.forEach { (index, label) ->
                            Tab(
                                selected = tab == index,
                                onClick = {
                                    autoTab = false
                                    tab = index
                                },
                                text = {
                                    Text(
                                        if (index == 2 && live.state.artifacts.isNotEmpty())
                                            "$label · ${live.state.artifacts.size}"
                                        else label,
                                        maxLines = 1,
                                    )
                                },
                            )
                        }
                    }
                when (tab) {
                    0 ->
                        Page {
                            if (current.summary.isBlank())
                                Empty(
                                    if (
                                        current.status == "running" &&
                                            current.suspendedByExclusive != null
                                    )
                                        "Exécution suspendue"
                                    else if (current.active) "Le travail est en cours"
                                    else "Aucun résumé",
                                    "Consultez l’activité pour les détails.",
                                )
                            else {
                                Markdown(current.summary)
                                ShareButton(current.summary)
                            }
                            current.outcome
                                ?.takeIf { current.status == "succeeded" }
                                ?.let {
                                    CompletionEvidence(
                                        it,
                                        current.snapshot?.agent?.name.orEmpty(),
                                    )
                                }
                            if (live.state.artifacts.isNotEmpty())
                                ArtifactStrip(vm, latestArtifacts(live.state.artifacts))
                        }
                    1 -> {
                        if (more) LinearProgressIndicator(Modifier.fillMaxWidth())
                        Box(Modifier.weight(1f).fillMaxWidth()) {
                            CompositionLocalProvider(LocalActivityReader provides activityReader) {
                                LazyColumn(
                                    Modifier.fillMaxSize()
                                        .historyVisibility(positionReady)
                                        .historyFollowGesture(followGesture),
                                    state = logState,
                                    overscrollEffect = rememberHistoryOverscroll(),
                                    contentPadding = PaddingValues(16.dp),
                                    verticalArrangement =
                                        Arrangement.spacedBy(12.dp, Alignment.Bottom),
                                ) {
                                    items(timeline, key = { it.key }) { entry ->
                                        CompositionLocalProvider(
                                            LocalLiveWait provides
                                                LiveWait(
                                                    current.wakeup,
                                                    paused = pausedWait,
                                                    settled = waiting,
                                                    canPause = false,
                                                    openRun = openRun,
                                                    openChat = openChat,
                                                )
                                        ) {
                                            TimelineRow(
                                                vm,
                                                entry,
                                                current.snapshot?.agent?.name.orEmpty().ifBlank {
                                                    "Cairn"
                                                },
                                                rendering,
                                                hideRunning = current.status == "running",
                                                active = current.active && !waiting,
                                                livePlan = livePlan,
                                            )
                                        }
                                    }
                                    if (!current.active)
                                        current.outcome
                                            ?.takeIf { current.status == "succeeded" }
                                            ?.let { outcome ->
                                                item(key = "outcome:${outcome.reportedAt}") {
                                                    CompletionEvidence(
                                                        outcome,
                                                        current.snapshot?.agent?.name.orEmpty(),
                                                    )
                                                }
                                            }
                                    if (
                                        current.status == "running" &&
                                            current.suspendedByExclusive != null
                                    )
                                        item(key = "exclusive-suspended") {
                                            Text(
                                                "Suspendue (exclusivité) · ${current.suspendedByExclusive.reason}",
                                                color = signal.warning,
                                            )
                                        }
                                    else if (waiting)
                                        item(key = "run-waiting") {
                                            Text(
                                                if (pausedWait) "Reprise programmée en pause"
                                                else
                                                    "Attente programmée · ${current.wakeup?.reason.orEmpty()}"
                                            )
                                        }
                                    else if (current.active)
                                        item(key = "agent-working") {
                                            WorkingIndicator(
                                                remember(
                                                    events,
                                                    current.status,
                                                    current.startedAt,
                                                ) {
                                                    workingStep(
                                                        events,
                                                        current.snapshot?.agent?.name.orEmpty(),
                                                        current.startedAt,
                                                        queued = current.status == "queued",
                                                    )
                                                }
                                            )
                                        }
                                    if (events.isEmpty())
                                        item { Text("L’activité apparaîtra ici.") }
                                }
                            }
                            HistoryStatus(
                                live,
                                logState,
                                loadOlder,
                                live.status.takeIf { it != "En direct" },
                            )
                            HistoryBottomButton(logState, follow, "Dernière activité") {
                                follow = true
                            }
                        }
                    }
                    2 -> Page { ArtifactsPanel(vm, live.state.artifacts) }
                }
                if (details)
                    DetailSheet("Détails de l’exécution", { details = false }) {
                        Text(
                            current.snapshot?.agent?.name.orEmpty(),
                            style = MaterialTheme.typography.titleMedium,
                        )
                        Text(
                            "${current.snapshot?.project?.name ?: current.snapshot?.projects?.joinToString { it.name }.orEmpty().ifBlank { "Projets autorisés" }} · ${current.snapshot?.agent?.model.orEmpty().ifBlank { "Modèle par défaut" }}",
                            style = MaterialTheme.typography.bodySmall,
                        )
                        current.accountName?.let {
                            Text("Compte : $it", style = MaterialTheme.typography.bodySmall)
                        }
                        Heading("Instructions d’origine")
                        Markdown(current.snapshot?.task?.prompt.orEmpty())
                        Panel {
                            Text("Espace de travail", style = MaterialTheme.typography.titleMedium)
                            current.workspaces.forEach { workspace ->
                                Text(
                                    current.snapshot
                                        ?.projects
                                        .orEmpty()
                                        .find { it.id == workspace.projectId }
                                        ?.name ?: workspace.projectId
                                )
                                Code("${workspace.kind} · ${workspace.path}")
                                workspace.revision?.let { Code("Commit de départ : $it") }
                            }
                            Code(
                                current.workspace
                                    ?: if (current.workspaceCleanedAt != null) "Worktree nettoyé"
                                    else "Pas encore préparé"
                            )
                            // Cleaning up needs access to the run's agent (ADR-0075).
                            val managedWorkspaces =
                                current.workspaces.filterNot { it.kind == "direct" }
                            if (
                                !current.active &&
                                    canCleanUpWorktree &&
                                    current.workspace != null &&
                                    !current.isolated &&
                                    !current.recoveryPending &&
                                    current.wakeup == null &&
                                    live.state?.workspaceCleanupBlockedByInput != true &&
                                    managedWorkspaces.isNotEmpty() &&
                                    managedWorkspaces.all { it.kind == "worktree" }
                            ) {
                                OutlinedButton(
                                    onClick = {
                                        vm.clearMessage()
                                        confirm = "cleanup"
                                    },
                                    enabled = !state.busy,
                                ) {
                                    Text("Nettoyer le worktree")
                                }
                            }
                            if (current.isolated)
                                Text(
                                    "Espace de travail et conversation conservés dans un disque privé. Reprenez cette exécution pour continuer."
                                )
                            Text(
                                "${statusLabel(runPresentationStatus(current))} · ${duration(current)}"
                            )
                            Text(
                                "Créée : ${date(current.createdAt)}\nDébut : ${date(current.startedAt)}\nFin : ${date(current.finishedAt)}"
                            )
                            Text(
                                "Accès : ${current.snapshot?.agent?.access?.sandbox.orEmpty()} · ${if ((current.snapshot?.agent?.timeoutMinutes ?: 0) == 0) "Sans limite de temps" else "${(current.snapshot?.agent?.timeoutMinutes ?: 0)} minutes maximum"}"
                            )
                            Text(
                                "Skills : ${current.snapshot?.skills?.joinToString { it.name }.orEmpty().ifEmpty { "Aucun" }}"
                            )
                            current.usage?.forEach { (key, value) -> Text("$key : $value") }
                            Code("Exécution : ${current.id}\nSession : ${current.sessionId ?: "—"}")
                        }
                    }
            }
                ?: Box(
                    Modifier.fillMaxSize(),
                    contentAlignment = androidx.compose.ui.Alignment.Center,
                ) {
                    CircularProgressIndicator()
                }
        }
        confirm?.let { action ->
            Confirm(
                if (action == "cancel") "Arrêter cette exécution ?" else "Nettoyer ce worktree ?",
                when {
                    action == "cancel" && waiting -> "La reprise programmée sera annulée."
                    action == "cancel" ->
                        "La conversation sera mise en pause. Les fichiers et les effets déjà produits resteront en place."
                    else ->
                        "Le répertoire sera supprimé. La branche Git et l’historique restent disponibles. Le serveur refuse de supprimer un worktree contenant des changements."
                },
                state.busy,
                state.error,
                { confirm = null },
            ) {
                vm.perform {
                    api.request("POST", "/runs/$id/$action")
                    confirm = null
                }
            }
        }
    }
}
