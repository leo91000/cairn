@file:OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)

package build.cairn.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException

/** What an agent is doing, as its conversations tell it. */
internal class AgentStatus(
    val kind: AgentStatusKind,
    val text: String,
    /** It holds a turn, whatever the text says first: it works, or waits for an answer. */
    val busy: Boolean,
    /** It works now, so its avatar moves. */
    val working: Boolean,
)

internal enum class AgentStatusKind {
    QUESTION,
    BLOCKED,
    FAILED,
    WORKING,
    WAITING,
    UNREAD,
    IDLE,
}

/** What needs the reader comes before what the agent does, then what it did. */
internal fun agentStatus(feed: Feed, now: Long): AgentStatus? {
    val running = feed.running
    fun asked(kind: FeedKind) = feed.forYou.any { it.kind == kind }
    val busy = running.isNotEmpty() || asked(FeedKind.QUESTION)
    val working = running.any { it.working }
    fun status(kind: AgentStatusKind, text: String) = AgentStatus(kind, text, busy, working)
    return when {
        asked(FeedKind.QUESTION) -> status(AgentStatusKind.QUESTION, "Vous pose une question")
        asked(FeedKind.RECONNECT) -> status(AgentStatusKind.BLOCKED, "Compte à reconnecter")
        running.isNotEmpty() -> {
            val title = (running.find { it.working } ?: running.first()).title
            status(
                AgentStatusKind.WORKING,
                if (running.size == 1) title else "$title · ${running.size} en cours",
            )
        }
        asked(FeedKind.FAILED_CHAT) -> status(AgentStatusKind.FAILED, "Conversation en échec")
        asked(FeedKind.REVIEW) -> status(AgentStatusKind.BLOCKED, "Conversation bloquée")
        feed.unread.isNotEmpty() ->
            status(
                AgentStatusKind.UNREAD,
                if (feed.unread.size == 1) "1 résultat à lire"
                else "${feed.unread.size} résultats à lire",
            )
        feed.waiting.isNotEmpty() ->
            status(AgentStatusKind.WAITING, feed.waiting.first().waitLabel())
        feed.recent.isNotEmpty() ->
            status(
                AgentStatusKind.IDLE,
                "Dernière activité : ${shortStamp(feed.recent.first().stamp, now)}",
            )
        else -> null
    }
}

private fun FeedItem.waitLabel() =
    when {
        kind == FeedKind.SNOOZED -> "Conversation reportée"
        wakeAt != null || condition -> "Reprise prévue"
        else -> subtitle
    }

@Composable
private fun AgentStatusKind.color(): Color =
    when (this) {
        AgentStatusKind.QUESTION -> signal.answer
        AgentStatusKind.BLOCKED -> signal.warning
        AgentStatusKind.FAILED -> signal.attention
        AgentStatusKind.WORKING,
        AgentStatusKind.UNREAD -> MaterialTheme.colorScheme.primary
        AgentStatusKind.WAITING,
        AgentStatusKind.IDLE -> MaterialTheme.colorScheme.onSurfaceVariant
    }

private class AgentEntry(val agent: Agent, val status: AgentStatus?)

/** The agents, those at work first, with the same header and project as the Fil. */
@Composable
internal fun AgentsScreen(
    vm: CairnViewModel,
    state: Workspace,
    /** Opens an agent's page; "new" creates one. */
    openAgent: (String) -> Unit,
    chat: (String) -> Unit,
    search: () -> Unit,
    openAccount: () -> Unit,
    openSettings: () -> Unit,
    project: String?,
    chooseProject: (String?) -> Unit,
) {
    // Agents may have been added elsewhere since the workspace loaded.
    LaunchedEffect(Unit) {
        try {
            vm.refreshAgentList()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // The last known list stays.
        }
    }
    val live = rememberFilConversations(vm, state)
    val now = rememberFeedClock()
    val selectedProject = state.projects.find { it.id == project }
    val everyChat = live.state?.chats
    val entries by
        remember(state.agents, state.usableAgents, everyChat, selectedProject, now) {
            derivedStateOf {
                val chats =
                    everyChat
                        .orEmpty()
                        .filter { selectedProject == null || it.projectId == selectedProject.id }
                        .groupBy { it.agentId }
                state.agents
                    .filter { agent ->
                        val allowed = agent.access?.projects
                        selectedProject == null || allowed == null || selectedProject.id in allowed
                    }
                    .map { agent ->
                        val feed =
                            buildFeed(
                                chats[agent.id].orEmpty(),
                                vm.localReads,
                                now,
                                state.usableAgents,
                                everyChat.orEmpty(),
                            )
                        AgentEntry(agent, agentStatus(feed, now))
                    }
            }
        }
    val (busy, free) = entries.partition { it.status?.busy == true }

    var connection by rememberSaveable { mutableStateOf(false) }
    if (connection)
        ConnectionSheet(
            vm,
            state,
            close = { connection = false },
            openSettings = openSettings,
            openAccount = openAccount,
        )
    var choosingProject by rememberSaveable { mutableStateOf(false) }
    if (choosingProject)
        FeedProjectSheet(vm, state, everyChat, now, selectedProject?.id) { choice ->
            choosingProject = false
            if (choice != null) chooseProject(choice.project)
        }

    val open: ((String) -> Unit)? =
        if (state.isOwner) {
            { id ->
                vm.clearMessage()
                openAgent(id)
            }
        } else null
    val create = open?.let { { it("new") } }
    // Members start conversations only with agents they may use.
    val talk: (Agent) -> (() -> Unit)? = { agent ->
        if (canUseAgent(state.usableAgents, agent.id)) {
            { chat(agent.id) }
        } else null
    }
    val list = rememberLazyListState()
    var listedProject by rememberSaveable { mutableStateOf(selectedProject?.id) }
    LaunchedEffect(selectedProject?.id) {
        if (listedProject != selectedProject?.id) {
            listedProject = selectedProject?.id
            list.requestScrollToItem(0)
        }
    }
    var headerHeight by remember { mutableIntStateOf(0) }
    val density = LocalDensity.current
    val bottom = LocalChatBottomInset.current
    // The header and the dock float over the list: a focused row must stay between them.
    val unobscured =
        rememberUnobscured(
            LocalBringIntoViewSpec.current,
            headerHeight + with(density) { bottom.roundToPx() },
            headerHeight,
        )
    Box(Modifier.fillMaxSize()) {
        CompositionLocalProvider(LocalBringIntoViewSpec provides unobscured) {
            LazyColumn(
                Modifier.fillMaxSize()
                    .testTag("agents")
                    .headerBackdrop(headerHeight, MaterialTheme.colorScheme.background, list),
                state = list,
                contentPadding =
                    PaddingValues(
                        top = with(density) { headerHeight.toDp() },
                        bottom = bottom + 24.dp,
                    ),
            ) {
                // Always there: the list keeps its place on its first row, so at the top an agent
                // that starts working appears below this one instead of above the screen.
                item(key = "top") {
                    Column(Modifier.widthIn(max = 760.dp).fillMaxWidth().heightIn(min = 1.dp)) {
                        live.error?.let {
                            Text(
                                it,
                                Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                    }
                }
                agentSection("Au travail", busy, create.takeIf { free.isEmpty() }, open, talk)
                agentSection(
                    // Until their conversations are read, nothing tells who is available.
                    if (everyChat == null) "Tous" else "Disponibles",
                    free,
                    create,
                    open,
                    talk,
                )
                if (entries.isEmpty())
                    item(key = "none") {
                        NoAgent(
                            // Without the list, nothing tells that there is no agent.
                            loading = state.agents.isEmpty() && state.knownProjects == null,
                            filtered = selectedProject != null,
                            create,
                        )
                    }
            }
        }
        FilHeader(
            state,
            selectedProject,
            openConnection = { connection = true },
            chooseProject = { choosingProject = true },
            search = search,
            Modifier.onSizeChanged { headerHeight = it.height }
                .scrollable(list, Orientation.Vertical, reverseDirection = true),
            page = "Agents",
        )
    }
}

private fun LazyListScope.agentSection(
    title: String,
    entries: List<AgentEntry>,
    create: (() -> Unit)?,
    open: ((String) -> Unit)?,
    talk: (Agent) -> (() -> Unit)?,
) {
    if (entries.isEmpty()) return
    item(key = "section:$title") {
        SignalSection(
            title,
            entries.size,
            Modifier.widthIn(max = 760.dp).padding(start = 20.dp, end = 8.dp),
            action = "Créer un agent".takeIf { create != null },
            onAction = { create?.invoke() },
        )
    }
    itemsIndexed(entries, key = { _, entry -> entry.agent.id }) { index, entry ->
        AgentRow(entry, open, talk(entry.agent))
        if (index < entries.lastIndex)
            Box(Modifier.widthIn(max = 760.dp).padding(end = 16.dp)) { RowDivider(82.dp) }
    }
}

@Composable
private fun AgentRow(entry: AgentEntry, open: ((String) -> Unit)?, chat: (() -> Unit)?) {
    val agent = entry.agent
    val status = entry.status
    Row(
        Modifier.widthIn(max = 760.dp)
            .fillMaxWidth()
            .then(
                if (open != null) Modifier.clickable(role = Role.Button) { open(agent.id) }
                else Modifier
            )
            .testTag("agent-row")
            .heightIn(min = 76.dp)
            .padding(start = 20.dp, end = 12.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (status?.working == true) WorkingAvatar(agent.name, agent.id, 48.dp)
        else AgentAvatar(agent.name, agent.id, 48.dp)
        Column(Modifier.weight(1f).padding(start = 14.dp, end = 8.dp)) {
            Text(
                agent.name,
                style = MaterialTheme.typography.titleMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                listOf(agent.description.trim(), providerLabel(agent.provider))
                    .filter { it.isNotBlank() }
                    .joinToString(" · "),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                // The coding agent stays in sight after a long description.
                overflow = TextOverflow.MiddleEllipsis,
            )
            if (status != null)
                Text(
                    status.text,
                    Modifier.testTag("agent-status"),
                    style = MaterialTheme.typography.bodySmall,
                    fontWeight =
                        if (status.kind == AgentStatusKind.IDLE) null else FontWeight.Medium,
                    color = status.kind.color(),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
        }
        if (chat != null)
            RoundAction(
                "Discuter avec ${agent.name}",
                CairnIcons.Chat,
                size = 40.dp,
                onClick = chat,
            )
    }
}

@Composable
private fun NoAgent(loading: Boolean, filtered: Boolean, create: (() -> Unit)?) {
    if (loading) {
        LinearProgressIndicator(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 12.dp)
        )
        return
    }
    Column(
        Modifier.widthIn(max = 760.dp).padding(horizontal = 20.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            if (filtered) "Aucun agent n’a accès à ce projet." else "Aucun agent pour l’instant.",
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (create != null) SignalButton("Créer un agent", onClick = create)
    }
}
