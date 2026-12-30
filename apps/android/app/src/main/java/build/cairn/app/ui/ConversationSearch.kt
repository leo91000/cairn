package build.cairn.app.ui

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnApi
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Chat
import build.cairn.contracts.ConversationGroup
import build.cairn.contracts.SearchAnchor
import build.cairn.contracts.SearchChatsInput
import build.cairn.contracts.SearchHit as Passage
import build.cairn.contracts.SearchSource
import build.cairn.contracts.searchChats
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay

@kotlinx.serialization.Serializable
internal data class ConversationFilters(
    val project: String? = null,
    val agent: String? = null,
    val group: String? = null,
    val source: SearchSource? = null,
) {
    fun conversations(chats: List<Chat>, groups: List<ConversationGroup>): List<Chat> {
        val members = groups.find { it.id == group }?.chatIds?.toSet().orEmpty()
        return chats.filter {
            it.lifecycle == "active" &&
                (project == null || project == it.projectId) &&
                (agent == null || agent == it.agentId) &&
                (group == null || it.id in members)
        }
    }

    fun request(query: String) =
        SearchChatsInput(
            query = query,
            projectId = project,
            agentId = agent,
            groupId = group,
            source = source,
        )
}

private val SearchSource.label: String
    get() =
        when (this) {
            SearchSource.title -> "Titres"
            SearchSource.user -> "Messages"
            SearchSource.agent -> "Réponses"
            SearchSource.plan -> "Plans"
        }

@Composable
internal fun SearchChoices(
    label: String,
    selected: String?,
    choices: List<Pair<String, String>>,
    change: (String?) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        SignalChip(
            choices.find { it.first == selected }?.second?.take(36) ?: label,
            selected != null,
        ) {
            expanded = true
        }
        DropdownMenu(expanded, { expanded = false }) {
            DropdownMenuItem(
                text = { Text(label) },
                onClick = {
                    expanded = false
                    change(null)
                },
            )
            choices.forEach { (id, name) ->
                DropdownMenuItem(
                    text = { Text(name) },
                    onClick = {
                        expanded = false
                        change(id)
                    },
                )
            }
        }
    }
}

@Composable
internal fun ConversationControls(
    chats: List<Chat>,
    filters: ConversationFilters,
    groups: List<ConversationGroup>,
    searching: Boolean,
    manage: () -> Unit,
    change: (ConversationFilters) -> Unit,
) {
    Row(
        Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (!searching) TextButton(onClick = manage) { Text("Mes groupes") }
        SearchChoices(
            "Tous les projets",
            filters.project,
            chats
                .mapNotNull { chat ->
                    chat.projectId?.let { it to (chat.projectName ?: "Projet") }
                }
                .distinctBy { it.first }
                .sortedBy { it.second },
        ) {
            change(filters.copy(project = it))
        }
        SearchChoices(
            "Tous les agents",
            filters.agent,
            chats
                .filter { it.agentId.isNotBlank() }
                .distinctBy { it.agentId }
                .sortedBy { it.agentName }
                .map { it.agentId to it.agentName },
        ) {
            change(filters.copy(agent = it))
        }
        if (filters.group == null || groups.any { it.id == filters.group }) {
            SearchChoices("Tous les groupes", filters.group, groups.map { it.id to it.name }) {
                change(filters.copy(group = it))
            }
        }
        if (searching)
            SearchChoices(
                "Toutes les sources",
                filters.source?.name,
                SearchSource.entries.map { it.name to it.label },
            ) {
                change(filters.copy(source = it?.let(SearchSource::valueOf)))
            }
    }
}

internal class SearchResults(selection: MutableState<SearchAnchor?>) {
    var rows by mutableStateOf<List<Passage>>(emptyList())
    var loading by mutableStateOf(true)
    var error by mutableStateOf(false)
    var stale by mutableStateOf(false)
    var cursor by mutableStateOf<String?>(null)
    var page by mutableIntStateOf(0)
    var selected by selection
}

@Composable
internal fun rememberResults(
    api: CairnApi,
    request: SearchChatsInput?,
    chats: Map<String, Chat>,
    members: List<String>?,
    openChat: (String) -> Unit,
    vm: CairnViewModel,
): SearchResults {
    // A group refresh restarts its scan without remounting an open reader.
    val selection = remember(api, request) { mutableStateOf<SearchAnchor?>(null) }
    var refresh by remember(api, request) { mutableIntStateOf(0) }
    val results = remember(api, request, members, refresh) { SearchResults(selection) }
    if (request == null) return results
    LaunchedEffect(results, results.page) {
        results.loading = true
        results.error = false
        results.stale = false
        if (results.page == 0) delay(300)
        try {
            var emptyPages = 0
            do {
                val response = api.searchChats(request.copy(cursor = results.cursor))
                if (response.stale) {
                    results.stale = true
                    results.cursor = null
                    results.rows = emptyList()
                    return@LaunchedEffect
                }
                results.rows = (results.rows + response.hits).distinctBy { it.anchor }
                results.cursor = response.nextCursor
                if (response.hits.isNotEmpty()) break
                emptyPages++
            } while (results.cursor != null && emptyPages < 5)
            Analytics.track(
                "conversation_search_completed",
                mapOf(
                    "result_count" to results.rows.size,
                    "filtered" to (request != SearchChatsInput(query = request.query)),
                ),
            )
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            results.error = true
        } finally {
            results.loading = false
        }
    }
    // An old response must not reintroduce a deleted conversation.
    val visible = results.rows.filter { it.anchor.chatId in chats }
    results.selected?.let { anchor ->
        val index = visible.indexOfFirst { it.anchor == anchor }
        PassageDialog(
            api,
            request,
            anchor,
            chats[anchor.chatId],
            vm,
            previous = visible.getOrNull(index - 1)?.anchor,
            next = if (index >= 0) visible.getOrNull(index + 1)?.anchor else null,
            more =
                if (results.cursor != null && !results.loading)
                    ({
                        results.page++
                        Unit
                    })
                else null,
            select = { results.selected = it },
            refresh = { refresh++ },
            openChat = openChat,
        )
    }
    return results
}

@Composable
private fun Passage.highlighted() = buildAnnotatedString {
    append(before)
    withStyle(
        SpanStyle(
            background = MaterialTheme.colorScheme.primary,
            color = MaterialTheme.colorScheme.onPrimary,
            fontWeight = FontWeight.Bold,
        )
    ) {
        append(matched)
    }
    append(after)
}

internal fun LazyListScope.passageResults(results: SearchResults, chats: Map<String, Chat>) {
    item(key = "passages") {
        Eyebrow(
            "Dans les conversations",
            Modifier.padding(start = 4.dp, top = 18.dp, bottom = 4.dp),
        )
    }
    val visible = results.rows.filter { it.anchor.chatId in chats }
    itemsIndexed(visible) { index, hit ->
        Surface(
            onClick = { results.selected = hit.anchor },
            modifier = Modifier.fillMaxWidth().testTag("passage-$index"),
            color = MaterialTheme.colorScheme.background,
        ) {
            Column(Modifier.padding(vertical = 10.dp, horizontal = 4.dp)) {
                Text(
                    "${hit.anchor.source.label} · ${hit.title}",
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(hit.highlighted(), style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
    item {
        when {
            results.loading -> LinearProgressIndicator(Modifier.fillMaxWidth())
            results.stale ->
                TextButton(onClick = { results.page++ }) {
                    Text("Résultats modifiés · Relancer la recherche")
                }
            results.error ->
                TextButton(onClick = { results.page++ }) {
                    Text("Recherche indisponible · Réessayer")
                }
            results.cursor != null ->
                TextButton(onClick = { results.page++ }) { Text("Charger la suite") }
            visible.isEmpty() -> Text("Aucun passage correspondant.")
        }
    }
}

/** No chat stream, history paging or implicit read while inspecting a remote match. */
@Composable
private fun PassageDialog(
    api: CairnApi,
    request: SearchChatsInput,
    anchor: SearchAnchor,
    chat: Chat?,
    vm: CairnViewModel,
    previous: SearchAnchor?,
    next: SearchAnchor?,
    more: (() -> Unit)?,
    select: (SearchAnchor?) -> Unit,
    refresh: () -> Unit,
    openChat: (String) -> Unit,
) {
    var passage by remember(anchor) { mutableStateOf<Passage?>(null) }
    var failed by remember(anchor) { mutableStateOf(false) }
    var stale by remember(anchor) { mutableStateOf(false) }
    var revision by remember(anchor) { mutableStateOf<String?>(null) }
    var newActivity by remember(anchor) { mutableStateOf(false) }
    val observed = remember(anchor) { chat }
    LaunchedEffect(anchor, chat != null) {
        if (chat == null) {
            stale = true
            return@LaunchedEffect
        }
        try {
            val response = api.searchChats(request.copy(open = anchor))
            revision = response.latestRevision
            passage = response.hits.singleOrNull { it.anchor == anchor }
            stale = response.stale || passage == null
            if (!stale)
                Analytics.track(
                    "conversation_passage_opened",
                    mapOf("source" to anchor.source.name.lowercase()),
                )
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            failed = true
        }
    }
    val owner = LocalLifecycleOwner.current
    val running = chat?.status == "running" || chat?.status == "queued"
    LaunchedEffect(owner, anchor, running, passage) {
        if (!running || passage == null || stale) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (!newActivity) {
                delay(6000)
                try {
                    val check = api.searchChats(request.copy(open = anchor))
                    newActivity = check.stale || check.latestRevision != revision
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    // The next check can recover without displacing the reader.
                }
            }
        }
    }

    val updated =
        newActivity ||
            observed != null &&
                chat != null &&
                (chat.revision != observed.revision ||
                    chat.updatedAt != observed.updatedAt ||
                    chat.lastActivityAt != observed.lastActivityAt ||
                    chat.status != observed.status ||
                    chat.finishedAt != observed.finishedAt)
    // An invalidated excerpt stays invalid when the reader moves to another match.
    var refreshOnReturn by remember(api, request) { mutableStateOf(false) }
    if (stale || chat == null || updated) SideEffect { refreshOnReturn = true }

    fun close() {
        select(null)
        if (refreshOnReturn) refresh()
    }

    Dialog(
        onDismissRequest = ::close,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.safeDrawingPadding().padding(horizontal = 12.dp)) {
                TextButton(onClick = ::close) { Text("Retour aux résultats") }
                when {
                    chat == null || stale -> Text("Ce passage a changé ou n’est plus disponible.")
                    failed -> Text("Impossible de charger ce passage.")
                    else ->
                        passage?.let { hit ->
                            Text(
                                hit.title,
                                style = MaterialTheme.typography.titleMedium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Row(
                                Modifier.horizontalScroll(rememberScrollState()),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                TextButton(
                                    enabled = previous != null,
                                    onClick = { select(previous) },
                                ) {
                                    Text("Précédent")
                                }
                                if (next != null)
                                    TextButton(onClick = { select(next) }) { Text("Suivant") }
                                else if (more != null)
                                    TextButton(onClick = more) { Text("Charger la suite") }
                                if (observed?.unread == true && chat.unread) {
                                    TextButton(
                                        onClick = {
                                            vm.markRead(
                                                listOf(
                                                    "chat:${observed.id}" to
                                                        (observed.readAt
                                                            ?: observed.finishedAt
                                                            ?: observed.updatedAt)
                                                )
                                            )
                                        }
                                    ) {
                                        Text("Marquer comme lue")
                                    }
                                }
                            }
                            key(anchor) {
                                val scroll = rememberScrollState()
                                var target by remember { mutableIntStateOf(-1) }
                                LaunchedEffect(target) {
                                    if (target >= 0)
                                        scroll.scrollTo(
                                            (target - scroll.viewportSize / 3).coerceAtLeast(0)
                                        )
                                }
                                Box(Modifier.weight(1f).fillMaxWidth().verticalScroll(scroll)) {
                                    SelectionContainer {
                                        Text(
                                            hit.highlighted(),
                                            Modifier.testTag("passage-reader"),
                                            onTextLayout = {
                                                target =
                                                    it.getBoundingBox(hit.before.length).top.toInt()
                                            },
                                        )
                                    }
                                }
                            }
                            Button(
                                onClick = { openChat(chat.id) },
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    if (updated) "Nouvelle activité · Rejoindre la fin"
                                    else "Rejoindre la fin"
                                )
                            }
                        } ?: LinearProgressIndicator(Modifier.fillMaxWidth())
                }
            }
        }
    }
}
