@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

internal fun ruleObject(vararg fields: Pair<String, JsonElement?>) =
    JsonObject(fields.mapNotNull { (k, v) -> v?.let { k to it } }.toMap())

internal fun JsonObject.patch(vararg fields: Pair<String, JsonElement?>) =
    JsonObject(
        toMutableMap().apply {
            fields.forEach { (key, value) -> if (value == null) remove(key) else put(key, value) }
        }
    )

internal fun JsonElement?.allowed(action: String) = obj("allowed")?.get(action).flag() == true

internal fun ruleAgentName(state: Workspace, id: String) =
    state.agents.find { it.id == id }?.name ?: "Agent"

@Composable
fun RulesScreen(
    vm: CairnViewModel,
    state: Workspace,
    initialRule: String = "",
    agentFilter: String = "",
    instanceFilter: String = "",
    scheduledChats: List<Chat> = emptyList(),
    openConversation: (String) -> Unit = {},
    search: () -> Unit = {},
    openAccount: () -> Unit = {},
    openSettings: () -> Unit = {},
    /** Returns to the page that opened [initialRule]. */
    leave: () -> Unit = {},
    /** The rule the editor just saved, to open; blank when there is none. */
    savedRule: String = "",
    savedRuleShown: () -> Unit = {},
    /** Opens a conversation with the main agent on these words; absent without access to it. */
    ask: ((String) -> Unit)? = null,
    edit: (String) -> Unit,
) {
    var catalog by remember(vm.api.cacheScope) { mutableStateOf<HookRuleCatalog?>(null) }
    var catalogError by remember(vm.api.cacheScope) { mutableStateOf("") }
    var catalogAttempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(vm.api.cacheScope, catalogAttempt) {
        try {
            catalog = vm.api.get("/hook-rules/catalog")
            catalogError = ""
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            catalogError = e.message.orEmpty()
        }
    }
    var selected by rememberSaveable(vm.api.cacheScope, initialRule) { mutableStateOf(initialRule) }
    // Back leaves the page while it still shows the rule it was opened for, and no longer once the
    // reader went through the list or to another rule.
    var linked by
        rememberSaveable(vm.api.cacheScope, initialRule) {
            mutableStateOf(initialRule.isNotBlank())
        }
    var detail by remember(vm.api.cacheScope) { mutableStateOf<JsonObject?>(null) }
    var detailError by remember(vm.api.cacheScope, selected) { mutableStateOf("") }

    fun select(id: String) {
        if (id != selected) linked = false
        if (detail.text("id") != id) detail = null
        selected = id
    }

    var mine by rememberSaveable { mutableStateOf(false) }
    var tab by rememberSaveable { mutableStateOf(RuleTab.Week) }
    var refresh by remember { mutableIntStateOf(0) }
    var scopeCleared by
        rememberSaveable(vm.api.cacheScope, agentFilter, instanceFilter) { mutableStateOf(false) }
    val listPath = buildString {
        append("/hook-rules")
        if (!scopeCleared) {
            val parameters = buildList {
                if (agentFilter.isNotBlank()) add("agentId=${segment(agentFilter)}")
                if (instanceFilter.isNotBlank()) add("instanceId=${segment(instanceFilter)}")
            }
            if (parameters.isNotEmpty()) append("?${parameters.joinToString("&")}")
        }
    }
    var rules by
        remember(vm.api.cacheScope, listPath) {
            mutableStateOf<List<JsonObject>>(emptyList())
        }
    var loading by remember(vm.api.cacheScope, listPath) { mutableStateOf(true) }
    var listError by remember(vm.api.cacheScope, listPath) { mutableStateOf("") }
    var creatorNames by
        remember(vm.api.cacheScope) { mutableStateOf<Map<String, String>>(emptyMap()) }
    LaunchedEffect(vm.api.cacheScope, state.isOwner) {
        if (state.isOwner)
            try {
                creatorNames = vm.installationSharing().members.associate { it.id to it.email }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
            }
    }
    val creatorName: (String) -> String = {
        if (it == state.session.account?.id) "vous" else creatorNames[it] ?: "une autre personne"
    }
    Poll("rules:${vm.api.cacheScope}:$listPath:$refresh", 10000) {
        val requestedRefresh = refresh
        try {
            val output: JsonObject = vm.api.get(listPath)
            if (refresh != requestedRefresh) return@Poll
            rules = output.list("rules").map { it.jsonObject }
            listError = ""
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (refresh == requestedRefresh)
                listError = e.message.orEmpty().ifBlank { "Impossible de charger les règles." }
        } finally {
            if (refresh == requestedRefresh) loading = false
        }
    }

    if (selected.isNotBlank()) {
        val requested = selected
        val requestedRefresh = refresh
        Poll("rule:${vm.api.cacheScope}:$requested:$requestedRefresh", 10000) {
            try {
                val loaded: JsonObject = vm.api.get("/hook-rules/${segment(requested)}")
                if (selected != requested || refresh != requestedRefresh) return@Poll
                detail = loaded
                detailError = ""
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (selected == requested && refresh == requestedRefresh)
                    detailError = e.message.orEmpty().ifBlank { "Impossible de charger la règle." }
            }
        }
    }

    fun applyChange(saved: JsonObject?, open: Boolean) {
        refresh++
        rules =
            if (saved == null) rules.filter { it.text("id") != selected }
            else
                rules.map { entry ->
                    if (entry.text("id") != saved.text("id")) entry
                    else
                        entry.patch(
                            *listOf(
                                    "revision",
                                    "version",
                                    "blocks",
                                    "repeatedOverlap",
                                    "allowed",
                                    "updatedAt",
                                    "nextRun",
                                )
                                .map { it to saved[it] }
                                .toTypedArray()
                        )
                }
        if (open || selected == saved.text("id")) {
            detail = saved
            select(saved.text("id"))
        }
    }
    fun changed(saved: JsonObject?) = applyChange(saved, true)
    LaunchedEffect(savedRule) {
        if (savedRule.isBlank()) return@LaunchedEffect
        select(savedRule)
        refresh++
        savedRuleShown()
    }

    var toggling by remember { mutableStateOf(false) }
    val coroutines = rememberCoroutineScope()
    val account = vm.api.cacheScope
    fun toggle(rule: JsonObject) {
        if (toggling) return
        toggling = true
        coroutines.launch {
            try {
                val saved = toggleRule(vm, rule)
                if (account == vm.api.cacheScope) applyChange(saved, false)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // The list may be scrolled far from its top.
                vm.notify(e.message.orEmpty().ifBlank { "Impossible de modifier la règle." })
            } finally {
                toggling = false
            }
        }
    }
    var creating by rememberSaveable { mutableStateOf(false) }
    var scheduling by rememberSaveable { mutableStateOf(false) }
    val scheduleCatalog = catalog
    if (creating)
        RuleCreationSheet(
            close = { creating = false },
            schedule = {
                creating = false
                scheduling = true
            },
            write = {
                creating = false
                edit("")
            },
            describe =
                ask?.let {
                    {
                        creating = false
                        it("Crée une règle : ")
                    }
                },
        )
    // A schedule starts an agent: it never belongs to the instance shown.
    val canSchedule = instanceFilter.isBlank() || scopeCleared
    val create: (() -> Unit)? =
        if (catalog?.agents?.isNotEmpty() == true) {
            { if (canSchedule) creating = true else edit("") }
        } else null

    // The agent or instance the page was opened for.
    val origin =
        when {
            agentFilter.isNotBlank() -> ruleAgentName(state, agentFilter)
            instanceFilter.isNotBlank() ->
                catalog
                    ?.hooks
                    ?.firstOrNull {
                        wireJson.encodeToJsonElement(it.trigger).text("instanceId") ==
                            instanceFilter
                    }
                    ?.instanceName ?: "Instance sélectionnée"
            else -> null
        }
    val scope = origin.takeUnless { scopeCleared }
    var choosing by rememberSaveable { mutableStateOf(false) }
    if (choosing)
        RuleScopeSheet(
            origin,
            scope != null,
            mine,
            close = { choosing = false },
            all = {
                choosing = false
                scopeCleared = true
                mine = false
            },
            scoped = {
                choosing = false
                scopeCleared = false
                mine = false
            },
            own = {
                choosing = false
                scopeCleared = true
                mine = true
            },
        )
    var connection by rememberSaveable { mutableStateOf(false) }
    if (connection)
        ConnectionSheet(
            vm,
            state,
            close = { connection = false },
            openSettings = openSettings,
            openAccount = openAccount,
        )

    val visible = rules.filter {
        !mine || it.text("creatorAccountId") == state.session.account?.id
    }
    val pages = rememberSaveableStateHolder()
    val lists = RuleTab.entries.associateWith { rememberLazyListState() }
    @Composable
    fun DetailPanel(back: (() -> Unit)?) {
        val rule = detail?.takeIf { it.text("id") == selected }
        if (rule == null) {
            Column(Modifier.fillMaxSize()) {
                val name = rules.find { it.text("id") == selected }.text("name")
                SignalPageHeader(name.ifBlank { "Règle" }, back = back)
                RuleBody {
                    if (detailError.isEmpty()) LinearProgressIndicator(Modifier.fillMaxWidth())
                    else Text(detailError, color = MaterialTheme.colorScheme.error)
                }
            }
            return
        }

        // Each rule has its own scroll position, drafts of the panel and busy state.
        key(rule.text("id")) {
            RuleDetailPanel(
                vm,
                state,
                rule,
                catalog,
                ::changed,
                edit,
                openConversation,
                creatorName(rule.text("creatorAccountId")),
                detailError,
                back,
            )
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize().testTag("rules-screen")) {
        val scheduled = scheduling && scheduleCatalog?.agents?.isNotEmpty() == true
        val wide = maxWidth >= 840.dp
        // A rule and its creation take the whole page of a phone: no dock below them.
        if (scheduled || (!wide && selected.isNotBlank())) {
            val pageOpen = LocalPageOpen.current
            DisposableEffect(pageOpen) {
                pageOpen(true)
                onDispose { pageOpen(false) }
            }
        }
        if (scheduled && scheduleCatalog != null) {
            ScheduleAgentPage(vm, state, scheduleCatalog, agentFilter, { scheduling = false }) {
                scheduling = false
                changed(it)
            }
            return@BoxWithConstraints
        }
        if (!wide && selected.isNotBlank()) {
            val back = { if (linked) leave() else select("") }
            BackHandler(!linked) { select("") }
            DetailPanel(back)
            return@BoxWithConstraints
        }
        Row(Modifier.fillMaxSize()) {
            RuleList(
                state,
                if (wide) Modifier.width(390.dp).fillMaxHeight() else Modifier.fillMaxSize(),
                scope = scope ?: "Les miennes".takeIf { mine },
                openConnection = { connection = true },
                choose = { choosing = true },
                search = search,
                list = lists.getValue(tab),
            ) { padding ->
                // The chosen week survives a rule opened over the list.
                pages.SaveableStateProvider("list") {
                    val datedChats = scheduledChats.filter {
                        !mine &&
                            (scopeCleared ||
                                (instanceFilter.isBlank() &&
                                    (agentFilter.isBlank() || it.agentId == agentFilter))) &&
                            !it.scheduledTimes.isNullOrEmpty()
                    }
                    RuleAgenda(
                        tab,
                        visible,
                        catalog,
                        { ruleAgentName(state, it) },
                        if (wide) selected else "",
                        toggling,
                        ::select,
                        ::toggle,
                        create,
                        padding.modifier,
                        lists.getValue(tab),
                        padding.content,
                        datedChats,
                        openConversation,
                    ) {
                        item(key = "top") {
                            Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
                                SignalTabs(
                                    RuleTab.entries.map {
                                        SignalTab(
                                            it,
                                            it.label,
                                            visible.size.toString().takeIf { _ ->
                                                it == RuleTab.All && !loading
                                            },
                                        )
                                    },
                                    tab,
                                    Modifier.widthIn(max = 560.dp)
                                        .padding(horizontal = 16.dp, vertical = 4.dp),
                                ) {
                                    tab = it
                                }
                                if (catalogError.isNotEmpty()) {
                                    Text(
                                        catalogError,
                                        Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                    TextButton(
                                        onClick = { catalogAttempt++ },
                                        Modifier.padding(horizontal = 8.dp),
                                    ) {
                                        Text("Recharger le catalogue")
                                    }
                                }
                                if (listError.isNotEmpty())
                                    Text(
                                        listError,
                                        Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                if (loading)
                                    LinearProgressIndicator(
                                        Modifier.fillMaxWidth()
                                            .padding(horizontal = 20.dp, vertical = 8.dp)
                                    )
                            }
                        }
                        if (
                            visible.isEmpty() &&
                                (tab != RuleTab.Week || datedChats.isEmpty()) &&
                                !loading &&
                                listError.isEmpty()
                        )
                            item(key = "none") { NoRule(rules.isEmpty(), create) }
                    }
                }
            }
            if (wide) {
                VerticalDivider()
                Box(Modifier.weight(1f).fillMaxHeight()) {
                    if (selected.isNotBlank()) DetailPanel(null)
                    else
                        Text(
                            "Sélectionnez une règle pour voir son fonctionnement.",
                            Modifier.padding(24.dp),
                        )
                }
            }
        }
    }
}

/** What a list drawn behind the floating header and dock needs. */
private class RuleListPadding(val modifier: Modifier, val content: PaddingValues)

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun RuleList(
    state: Workspace,
    modifier: Modifier,
    scope: String?,
    openConnection: () -> Unit,
    choose: () -> Unit,
    search: () -> Unit,
    list: LazyListState,
    content: @Composable (RuleListPadding) -> Unit,
) {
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
    Box(modifier) {
        CompositionLocalProvider(LocalBringIntoViewSpec provides unobscured) {
            content(
                RuleListPadding(
                    Modifier.fillMaxSize()
                        .headerBackdrop(headerHeight, MaterialTheme.colorScheme.background, list),
                    PaddingValues(
                        top = with(density) { headerHeight.toDp() },
                        bottom = bottom + 24.dp,
                    ),
                )
            )
        }
        SignalTopHeader(
            state,
            "Règles",
            openConnection,
            search,
            Modifier.onSizeChanged { headerHeight = it.height }
                .scrollable(list, Orientation.Vertical, reverseDirection = true),
        ) {
            PagePill(
                "Règles",
                scope ?: "Toutes",
                "rules-scope",
                narrowed = scope != null,
                dot = null,
                choose,
            )
        }
    }
}

@Composable
private fun NoRule(first: Boolean, create: (() -> Unit)?) {
    Column(
        Modifier.widthIn(max = 760.dp).fillMaxWidth().padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            if (first) "Votre première règle" else "Aucune règle ici",
            style = MaterialTheme.typography.titleMedium,
        )
        Text(
            "Une règle lance un agent à une heure choisie ou quand un événement arrive.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        if (create != null) Button(onClick = create) { Text("Créer une règle") }
    }
}

@Composable
private fun RuleCreationSheet(
    close: () -> Unit,
    schedule: () -> Unit,
    write: () -> Unit,
    describe: (() -> Unit)?,
) {
    ModalBottomSheet(onDismissRequest = close) {
        Column(Modifier.padding(horizontal = 20.dp).padding(bottom = 24.dp)) {
            SignalRow(
                "Programmer un agent",
                "À une date, ou à heures fixes",
                leading = { RowMark(CairnIcons.Clock) },
                onClick = schedule,
            )
            RowDivider()
            SignalRow(
                "Écrire une règle",
                "En JavaScript, pour réagir à un événement",
                leading = { RowMark(CairnIcons.Bolt) },
                onClick = write,
            )
            if (describe != null) {
                RowDivider()
                SignalRow(
                    "La décrire à l’agent principal",
                    "Il l’écrit avec vous, dans une conversation",
                    leading = { RowMark(CairnIcons.Chat) },
                    onClick = describe,
                )
            }
        }
    }
}

/** Which rules the page shows. */
@Composable
private fun RuleScopeSheet(
    /** The agent or instance the page was opened for. */
    origin: String?,
    narrowed: Boolean,
    mine: Boolean,
    close: () -> Unit,
    all: () -> Unit,
    scoped: () -> Unit,
    own: () -> Unit,
) {
    @Composable
    fun choice(title: String, detail: String, chosen: Boolean, choose: () -> Unit) =
        SignalRow(
            title,
            detail,
            Modifier.semantics { selected = chosen },
            trailing = {
                if (chosen) Icon(CairnIcons.Check, null, tint = MaterialTheme.colorScheme.primary)
            },
            onClick = choose,
        )
    ModalBottomSheet(onDismissRequest = close) {
        Column(Modifier.padding(horizontal = 20.dp).padding(bottom = 24.dp)) {
            choice(
                "Toutes les règles",
                "Celles de toute l’installation",
                !narrowed && !mine,
                all,
            )
            RowDivider(0.dp)
            choice("Les miennes", "Celles que vous avez créées", mine, own)
            if (origin != null) {
                RowDivider(0.dp)
                choice(
                    origin,
                    "Celles liées à la page d’où vous venez",
                    narrowed,
                    scoped,
                )
            }
        }
    }
}
