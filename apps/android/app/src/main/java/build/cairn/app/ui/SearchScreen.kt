package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

internal enum class SearchKind(val label: String) {
    CHAT("Conversations"),
    AGENT("Agents"),
    RULE("Règles"),
    PROJECT("Projets"),
    SKILL("Skills"),
}

internal data class SearchHit(
    val kind: SearchKind,
    val id: String,
    val title: String,
    val detail: String,
    val key: String = id,
    /** Name shown in the identity avatar for conversations and agents. */
    val avatar: String = title,
)

private val queryParts = Regex(""""([^"]*)"|[^\s"]+""")
private val spaces = Regex("""\s+""")

/** Matches titles, agents, projects and descriptions; titles first. */
internal fun searchWorkspace(
    query: String,
    chats: List<Chat>,
    state: Workspace,
    rules: List<JsonObject> = emptyList(),
): List<SearchHit> {
    val terms =
        queryParts
            .findAll(query)
            .map { it.value.trim('"').trim().replace(spaces, " ") }
            .filter { it.isNotEmpty() }
            .toList()
    if (terms.isEmpty()) return emptyList()
    fun String.hit(): Boolean {
        val normalized = replace(spaces, " ")
        return terms.all { normalized.contains(it, ignoreCase = true) }
    }
    val hits = mutableListOf<Pair<Int, SearchHit>>()
    chats
        .filter { it.lifecycle == "active" }
        .forEach {
            val extra = "${it.agentName} ${it.projectName.orEmpty()}"
            if (it.title.hit() || extra.hit())
                hits +=
                    (if (it.title.hit()) 0 else 1) to
                        SearchHit(
                            SearchKind.CHAT,
                            it.id,
                            it.title,
                            listOfNotNull(it.agentName.ifBlank { null }, it.projectName)
                                .joinToString(" · "),
                            it.agentId,
                            it.agentName.ifBlank { it.title },
                        )
        }
    // Members start conversations only with the agents they may use.
    state.agents
        .filter { canUseAgent(state.usableAgents, it.id) }
        .forEach {
            if (it.name.hit() || it.description.hit())
                hits +=
                    (if (it.name.hit()) 0 else 1) to
                        SearchHit(
                            SearchKind.AGENT,
                            it.id,
                            it.name,
                            listOf(providerLabel(it.provider), it.description)
                                .filter { d -> d.isNotBlank() }
                                .joinToString(" · "),
                        )
        }
    rules.forEach {
        val name = it.text("name")
        val description = it.text("description")
        if (name.hit() || description.hit())
            hits +=
                (if (name.hit()) 0 else 1) to
                    SearchHit(
                        SearchKind.RULE,
                        it.text("id"),
                        name,
                        description.ifBlank { ruleSummary(it, null) },
                    )
    }
    state.projects.forEach {
        if (it.name.hit() || it.description.hit())
            hits +=
                (if (it.name.hit()) 0 else 1) to
                    SearchHit(
                        SearchKind.PROJECT,
                        it.id,
                        it.name,
                        it.description.ifBlank { it.path },
                    )
    }
    state.skills.forEach {
        if (it.name.hit() || it.description.hit())
            hits +=
                (if (it.name.hit()) 0 else 1) to
                    SearchHit(SearchKind.SKILL, "${it.scope}/${it.name}", it.name, it.description)
    }
    return hits.sortedBy { it.first }.map { it.second }
}

@Composable
fun SearchScreen(
    vm: CairnViewModel,
    state: Workspace,
    back: () -> Unit,
    openChat: (String) -> Unit,
    newChat: (String) -> Unit,
    openAgent: (String) -> Unit,
    open: (String) -> Unit,
    joinLatest: (String) -> Unit = openChat,
) {
    if (state.signingOut || !state.session.authenticated) return
    key(state.session.account?.id, vm.api.cacheScope) {
        SearchContent(vm, state, back, openChat, newChat, openAgent, open, joinLatest)
    }
}

/** Save the query and its restrictions together, never the results or any snippets. */
private class SearchDraft(
    query: String = "",
    scope: String? = null,
    filters: ConversationFilters = ConversationFilters(),
) {
    val query = mutableStateOf(query)
    val scope = mutableStateOf(scope)
    val filters = mutableStateOf(filters)
}

private fun searchDraftSaver(account: String?, installation: String) =
    listSaver<SearchDraft, String?>(
        save = {
            listOf(
                account,
                installation,
                it.query.value,
                it.scope.value,
                wireJson.encodeToString(it.filters.value),
            )
        },
        restore = { saved ->
            if (saved[0] != account || saved[1] != installation) null
            else
                runCatching {
                    SearchDraft(
                        checkNotNull(saved[2]),
                        saved[3],
                        wireJson.decodeFromString<ConversationFilters>(checkNotNull(saved[4])),
                    )
                }
                    .getOrNull()
        },
    )

@Composable
private fun SearchContent(
    vm: CairnViewModel,
    state: Workspace,
    back: () -> Unit,
    openChat: (String) -> Unit,
    newChat: (String) -> Unit,
    openAgent: (String) -> Unit,
    open: (String) -> Unit,
    joinLatest: (String) -> Unit,
) {
    val live = rememberFilConversations(vm, state)
    val chats = live.state?.chats.orEmpty().filter { it.lifecycle == "active" }
    val groups = rememberGroups(vm.api)
    val draft =
        rememberSaveable(saver = searchDraftSaver(state.session.account?.id, vm.api.cacheScope)) {
            SearchDraft()
        }
    var query by draft.query
    var scope by draft.scope
    var filters by draft.filters
    val filtered =
        remember(chats, filters, groups.list) { filters.conversations(chats, groups.list) }
    val byId = remember(filtered) { filtered.associateBy { it.id } }
    var manage by remember { mutableStateOf(false) }
    val focusManager = LocalFocusManager.current
    fun manageGroups() {
        focusManager.clearFocus()
        manage = true
    }
    if (manage)
        GroupManager(
            groups,
            chats.map { it.id }.toSet(),
            close = { manage = false },
            deleted = { id ->
                // Read the live selection when the server confirms the deletion.
                if (filters.group == id) filters = filters.copy(group = null)
            },
        ) {
            filters = filters.copy(group = it)
            manage = false
        }
    var rules by remember(vm.api.cacheScope) { mutableStateOf<List<JsonObject>?>(null) }
    var rulesUnavailable by remember(vm.api.cacheScope) { mutableStateOf(false) }
    LaunchedEffect(vm.api.cacheScope) {
        try {
            val output: JsonObject = vm.api.get("/hook-rules")
            rules = output.list("rules").map { it.jsonObject }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            rulesUnavailable = true
        }
    }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    val hits =
        remember(query, filtered, state, rules) {
            searchWorkspace(query, filtered, state, rules.orEmpty())
        }
    val missingRules = rules == null && (scope == null || scope == SearchKind.RULE.name)
    val showRulesError = missingRules && rulesUnavailable
    val showConversations = scope == null || scope == SearchKind.CHAT.name
    val shown = hits.filter {
        (scope == null || it.kind.name == scope) &&
            (it.kind != SearchKind.CHAT || filters.source == null) &&
            (it.kind == SearchKind.CHAT || filters == ConversationFilters())
    }
    val members = groups.list.find { it.id == filters.group }?.chatIds
    val missingGroup = filters.group != null && members == null
    val request =
        if (showConversations && !missingGroup && query.isNotBlank()) filters.request(query.trim())
        else null
    val results = rememberResults(vm.api, request, byId, members, joinLatest, vm)
    val topAgent = hits.firstOrNull { it.kind == SearchKind.AGENT }
    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                Modifier.weight(1f)
                    .height(52.dp)
                    .clip(CircleShape)
                    .background(MaterialTheme.colorScheme.surface)
                    .border(1.5.dp, MaterialTheme.colorScheme.primary, CircleShape)
                    .padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    CairnIcons.Search,
                    null,
                    Modifier.size(20.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
                Spacer(Modifier.width(10.dp))
                BasicTextField(
                    query,
                    {
                        query =
                            if (it.codePointCount(0, it.length) > 200)
                                it.substring(0, it.offsetByCodePoints(0, 200))
                            else it
                        if (query.isBlank()) {
                            scope = null
                            filters = filters.copy(source = null)
                        }
                    },
                    Modifier.weight(1f).focusRequester(focus).testTag("search-field"),
                    singleLine = true,
                    textStyle =
                        MaterialTheme.typography.bodyLarge.copy(
                            color = MaterialTheme.colorScheme.onSurface
                        ),
                    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                    keyboardOptions = InputKeyboards.Search,
                    decorationBox = { inner ->
                        Box {
                            if (query.isEmpty())
                                Text(
                                    "Rechercher dans Cairn",
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            inner()
                        }
                    },
                )
                if (query.isNotEmpty())
                    androidx.compose.material3.IconButton(
                        onClick = {
                            query = ""
                            scope = null
                            filters = filters.copy(source = null)
                        },
                        Modifier.offset(x = 12.dp),
                    ) {
                        Icon(
                            CairnIcons.Close,
                            "Effacer la recherche",
                            Modifier.size(18.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
            }
            TextButton(onClick = back) { Text("Annuler") }
        }
        if (missingGroup && !groups.loaded && !groups.error) {
            Text("Chargement des groupes…", Modifier.padding(12.dp))
        } else if (missingGroup) {
            // A remote deletion must never broaden a scoped search without an explicit action.
            TextButton(onClick = { filters = filters.copy(group = null) }) {
                Text("Groupe indisponible · Retirer le filtre")
            }
        }
        if (query.isBlank()) {
            ConversationControls(chats, filters, groups.list, false, ::manageGroups) {
                filters = it
            }
            ConversationQueue(
                vm,
                state,
                chats,
                filtered,
                groups,
                filters,
                { filters = filters.copy(group = it) },
                openChat,
            )
            return@Column
        }
        Row(
            Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SignalChip("Tout", scope == null) { scope = null }
            if (showConversations && filters != ConversationFilters()) {
                TextButton(onClick = { filters = ConversationFilters() }) { Text("Réinitialiser") }
            }
            SearchKind.entries.forEach { kind ->
                SignalChip(
                    kind.label,
                    scope == kind.name,
                    hits
                        .count { it.kind == kind }
                        .takeIf {
                            kind != SearchKind.CHAT && (kind != SearchKind.RULE || rules != null)
                        },
                ) {
                    scope = if (scope == kind.name) null else kind.name
                    if (kind != SearchKind.CHAT) filters = ConversationFilters()
                }
            }
        }
        LazyColumn(
            Modifier.weight(1f).imePadding().testTag("search-results"),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp),
        ) {
            if (showConversations)
                item {
                    ConversationControls(chats, filters, groups.list, true, ::manageGroups) {
                        filters = it
                    }
                }
            if (showRulesError)
                item {
                    Notice(
                        "La recherche dans les règles est indisponible.",
                        Modifier.padding(vertical = 12.dp),
                        tone = NoticeTone.WARNING,
                    )
                }
            if (scope == null && topAgent != null && filters == ConversationFilters())
                item(key = "actions") {
                    Eyebrow("Actions", Modifier.padding(start = 4.dp, top = 16.dp, bottom = 8.dp))
                    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(6.dp)) {
                        ActionRow(
                            CairnIcons.Plus,
                            MaterialTheme.colorScheme.primary,
                            MaterialTheme.colorScheme.onPrimary,
                            "Nouvelle conversation avec ${topAgent.title}",
                            "Agent",
                        ) {
                            newChat(topAgent.id)
                        }
                    }
                }
            if (!showConversations && shown.isEmpty() && !showRulesError)
                item {
                    Text(
                        if (missingRules) "Chargement des règles…"
                        else "Aucun résultat pour « ${query.trim()} ».",
                        Modifier.padding(horizontal = 4.dp, vertical = 24.dp),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            SearchKind.entries.forEach { kind ->
                val group = shown.filter { it.kind == kind }
                if (group.isNotEmpty()) {
                    item(key = "group:${kind.name}") {
                        Eyebrow(
                            kind.label,
                            Modifier.padding(start = 4.dp, top = 18.dp, bottom = 4.dp),
                        )
                    }
                    items(group, key = { "${kind.name}:${it.id}" }) { hit ->
                        ResultRow(hit, query.trim()) {
                            when (hit.kind) {
                                SearchKind.CHAT -> openChat(hit.id)
                                SearchKind.AGENT -> openAgent(hit.id)
                                SearchKind.RULE -> open("rules?rule=${segment(hit.id)}")
                                SearchKind.PROJECT -> open("projects/${segment(hit.id)}")
                                SearchKind.SKILL -> open("skills")
                            }
                        }
                    }
                }
                if (kind == SearchKind.CHAT && request != null) passageResults(results, byId)
            }
        }
    }
}

@Composable
private fun ActionRow(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    container: Color,
    content: Color,
    title: String,
    detail: String,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(17.dp),
        color = Color.Transparent,
    ) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier.size(38.dp).clip(CircleShape).background(container),
                contentAlignment = Alignment.Center,
            ) {
                Icon(icon, null, Modifier.size(17.dp), tint = content)
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    title,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    detail,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

internal fun highlight(text: String, query: String, style: SpanStyle): AnnotatedString =
    buildAnnotatedString {
        val start = if (query.isBlank()) -1 else text.indexOf(query, ignoreCase = true)
        if (start < 0) append(text)
        else {
            append(text.substring(0, start))
            withStyle(style) { append(text.substring(start, start + query.length)) }
            append(text.substring(start + query.length))
        }
    }

@Composable
private fun ResultRow(hit: SearchHit, query: String, onClick: () -> Unit) {
    val mark =
        SpanStyle(
            background = MaterialTheme.colorScheme.primaryContainer,
            color = MaterialTheme.colorScheme.onPrimaryContainer,
            fontWeight = FontWeight.Bold,
        )
    Surface(onClick = onClick, color = Color.Transparent, shape = RoundedCornerShape(14.dp)) {
        Row(
            Modifier.fillMaxWidth()
                .heightIn(min = 64.dp)
                .padding(horizontal = 4.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            when (hit.kind) {
                SearchKind.CHAT,
                SearchKind.AGENT -> AgentAvatar(hit.avatar, hit.key, 40.dp)
                else ->
                    Box(
                        Modifier.size(40.dp)
                            .clip(RoundedCornerShape(13.dp))
                            .background(MaterialTheme.colorScheme.surfaceVariant),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            when (hit.kind) {
                                SearchKind.PROJECT -> CairnIcons.Folder
                                else -> CairnIcons.Spark
                            },
                            null,
                            Modifier.size(20.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    highlight(hit.title, query, mark),
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (hit.detail.isNotBlank())
                    Text(
                        highlight(hit.detail, query, mark),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
            }
        }
    }
}
