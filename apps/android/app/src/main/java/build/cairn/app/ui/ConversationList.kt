@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.traversalIndex
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*

/**
 * The Fil inside a conversation: the same sections, filters and actions, with the open conversation
 * marked and the four destinations below.
 */
@Composable
internal fun ConversationList(
    vm: CairnViewModel,
    state: Workspace,
    activeChats: List<Chat>?,
    selected: String?,
    error: String?,
    open: (String) -> Unit,
    create: () -> Unit,
    navigate: (String) -> Unit,
    openConnections: () -> Unit = {},
    project: String? = null,
    chooseProject: (String?) -> Unit = {},
) {
    // A drawer covers the app's own snackbar.
    val snackbar = remember { SnackbarHostState() }
    val deletion = rememberConversationDeletion(vm, snackbar)
    val everyChat = activeChats?.filter { it.id !in deletion.hidden }
    val selectedProject = state.projects.find { it.id == project }
    var searching by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    val term = if (searching) query.trim() else ""
    val chats =
        remember(everyChat, selectedProject, term) {
            everyChat?.filter {
                (selectedProject == null || it.projectId == selectedProject.id) &&
                    "${it.title} ${it.agentName} ${it.projectName.orEmpty()}".contains(term, true)
            }
        }
    val browser =
        rememberFeedBrowser(
            vm,
            state,
            chats,
            everyChat,
            deletion,
            open,
            openConnections,
            keepsFolding = false,
            searching = term.isNotEmpty(),
        )
    val list = rememberLazyListState()
    var choosingProject by rememberSaveable { mutableStateOf(false) }
    if (choosingProject)
        FeedProjectSheet(vm, state, everyChat, browser.now, selectedProject?.id) { choice ->
            choosingProject = false
            if (choice == null) return@FeedProjectSheet
            list.requestScrollToItem(0)
            chooseProject(choice.project)
        }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        // In a short landscape window the destinations scroll with the list instead of covering it.
        val compact = maxHeight < 320.dp
        var headerHeight by remember { mutableIntStateOf(0) }
        var dockHeight by remember { mutableIntStateOf(0) }
        val density = LocalDensity.current
        val top = with(density) { headerHeight.toDp() }
        val bottom = with(density) { dockHeight.toDp() }
        val dock: @Composable (Modifier) -> Unit = { modifier ->
            CairnDock(
                selected = "",
                navigate = navigate,
                create = create,
                modifier = modifier,
                attention = LocalFilAttention.current,
                showField = false,
            )
        }
        val pinned = !compact && !WindowInsets.isImeVisible
        val original = LocalBringIntoViewSpec.current
        val hidden = headerHeight + if (pinned) dockHeight else 0
        CompositionLocalProvider(
            LocalBringIntoViewSpec provides rememberUnobscured(original, hidden, headerHeight)
        ) {
            LazyColumn(
                Modifier.fillMaxSize()
                    .testTag("conversation-list")
                    .headerBackdrop(headerHeight, MaterialTheme.colorScheme.background, list),
                state = list,
                contentPadding =
                    PaddingValues(top = top, bottom = (if (pinned) bottom else 0.dp) + 12.dp),
            ) {
                item(key = "header") {
                    Column {
                        if (browser.sections.size > 1 && term.isEmpty())
                            CompositionLocalProvider(LocalBringIntoViewSpec provides original) {
                                FilFilters(browser.sections, browser.filter, browser.choose)
                            }
                        if (activeChats == null)
                            LinearProgressIndicator(Modifier.fillMaxWidth().padding(16.dp))
                        error?.let {
                            Text(
                                it,
                                Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                        if (chats != null && chats.isEmpty())
                            Column(Modifier.padding(horizontal = 20.dp)) {
                                Empty(
                                    if (term.isEmpty()) "Aucune conversation" else "Aucun résultat",
                                    when {
                                        selectedProject != null ->
                                            "Seul le projet ${selectedProject.name} est affiché."
                                        term.isEmpty() ->
                                            "Démarrez une conversation avec votre agent."
                                        else -> "Essayez un autre titre, agent ou projet."
                                    },
                                )
                                if (selectedProject != null)
                                    TextButton({ chooseProject(null) }) {
                                        Text("Voir tous les projets")
                                    }
                            }
                    }
                }
                feedSections(
                    browser,
                    current = selected,
                    searching = term.isNotEmpty(),
                    swipeToDelete = false,
                )
                if (compact) item(key = "dock") { dock(Modifier) }
            }
        }
        Column(
            Modifier.onSizeChanged { headerHeight = it.height }
                // A press between the controls never reaches the row blurred behind them.
                .scrollable(list, Orientation.Vertical, reverseDirection = true)
                .semantics {
                    isTraversalGroup = true
                    traversalIndex = -1f
                }
        ) {
            // Above a landscape keyboard, only the field stays over the results.
            if (!compact || !searching)
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Box(Modifier.weight(1f)) {
                        ProjectPill(selectedProject) { choosingProject = true }
                    }
                    RoundAction(
                        if (searching) "Fermer la recherche" else "Rechercher une conversation",
                        if (searching) CairnIcons.Close else CairnIcons.Search,
                        outlined = true,
                    ) {
                        searching = !searching
                        query = ""
                    }
                    RoundAction(
                        "Nouvelle conversation",
                        CairnIcons.Plus,
                        container = MaterialTheme.colorScheme.primary,
                        content = MaterialTheme.colorScheme.onPrimary,
                        onClick = create,
                    )
                }
            if (searching) {
                val focus = remember { FocusRequester() }
                LaunchedEffect(Unit) { focus.requestFocus() }
                Row(
                    Modifier.padding(
                        start = 12.dp,
                        end = 12.dp,
                        top = if (compact) 4.dp else 0.dp,
                        bottom = if (compact) 4.dp else 8.dp,
                    ),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Box(Modifier.weight(1f).focusRequester(focus)) {
                        SearchField("Titre, agent ou projet", query) {
                            query = it
                            list.requestScrollToItem(0)
                        }
                    }
                    if (compact)
                        RoundAction("Fermer la recherche", CairnIcons.Close, outlined = true) {
                            searching = false
                            query = ""
                        }
                }
            }
        }
        if (pinned)
            dock(Modifier.align(Alignment.BottomCenter).onSizeChanged { dockHeight = it.height })
        SnackbarHost(
            snackbar,
            Modifier.align(Alignment.BottomCenter).padding(bottom = if (pinned) bottom else 0.dp),
        )
    }
}

@Composable
internal fun AgentTile(agent: Agent, selected: Boolean, enabled: Boolean, choose: () -> Unit) {
    val shape = RoundedCornerShape(22.dp)
    Surface(
        onClick = choose,
        enabled = enabled,
        shape = shape,
        color =
            if (selected) MaterialTheme.colorScheme.surface
            else MaterialTheme.colorScheme.background,
        border =
            androidx.compose.foundation.BorderStroke(
                if (selected) 2.dp else 1.dp,
                if (selected) MaterialTheme.colorScheme.primary
                else MaterialTheme.colorScheme.outlineVariant,
            ),
        modifier =
            Modifier.width(104.dp).semantics {
                this.selected = selected
                role = androidx.compose.ui.semantics.Role.RadioButton
            },
    ) {
        Column(
            Modifier.padding(vertical = 14.dp, horizontal = 8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Box {
                AgentAvatar(agent.name, agent.id, 48.dp)
                if (selected)
                    Box(
                        Modifier.align(Alignment.BottomEnd)
                            .offset(6.dp, 6.dp)
                            .size(20.dp)
                            .clip(androidx.compose.foundation.shape.CircleShape)
                            .background(MaterialTheme.colorScheme.surface)
                            .padding(2.dp)
                            .clip(androidx.compose.foundation.shape.CircleShape)
                            .background(MaterialTheme.colorScheme.primary),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            CairnIcons.Check,
                            null,
                            Modifier.size(11.dp),
                            tint = MaterialTheme.colorScheme.onPrimary,
                        )
                    }
            }
            Text(
                agent.name,
                Modifier.padding(top = 10.dp),
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                providerLabel(agent.provider),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
            )
        }
    }
}
