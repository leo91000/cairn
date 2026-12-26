package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

/** Recent conversations shown before the reader asks for all of them. */
private const val RECENT_CONVERSATIONS = 5

/** The agent's side of the Fil: its conversations, and the rules that use it. */
internal class AgentActivity(
    val browser: FeedBrowser,
    val loading: Boolean,
    val error: String?,
    /** Every recent conversation is listed, not only the latest. */
    val everything: Boolean,
    val showEverything: () -> Unit,
    val rules: UsedRules,
)

@Composable
internal fun rememberAgentActivity(
    vm: CairnViewModel,
    state: Workspace,
    agentId: String,
    openChat: (String) -> Unit,
    navigate: (String) -> Unit,
    everything: Boolean,
    showEverything: () -> Unit,
): AgentActivity {
    val live = rememberFilConversations(vm, state)
    val deletion = rememberConversationDeletion(vm)
    val everyChat = live.state?.chats?.filter { it.id !in deletion.hidden }
    val browser =
        rememberFeedBrowser(
            vm,
            state,
            everyChat?.filter { it.agentId == agentId },
            everyChat,
            deletion,
            openChat,
            openConnections = { navigate("connections") },
        )
    return AgentActivity(
        browser,
        loading = everyChat == null,
        error = live.error,
        everything = everything,
        showEverything = showEverything,
        rules =
            rememberUsedRules(
                vm,
                "agent:$agentId",
                "/hook-rules?agentId=${segment(agentId)}",
                "rules?agent=${segment(agentId)}",
                navigate,
            ),
    )
}

private val SectionInset = Modifier.widthIn(max = 760.dp).padding(start = 20.dp, end = 8.dp)

internal fun LazyListScope.agentActivity(activity: AgentActivity) {
    val feed = activity.browser.feed
    val current = feed.forYou + feed.running + feed.waiting
    item(key = "activity:now") {
        Column(Modifier.widthIn(max = 760.dp).fillMaxWidth().testTag("agent-activity")) {
            if (activity.loading && activity.error == null)
                LinearProgressIndicator(
                    Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 16.dp)
                )
            activity.error?.let {
                Text(
                    it,
                    Modifier.padding(horizontal = 20.dp, vertical = 12.dp),
                    color = MaterialTheme.colorScheme.error,
                )
            }
            if (!activity.loading) {
                SignalSection("Maintenant", current.size, SectionInset)
                if (current.isEmpty())
                    Note("Aucune conversation en cours.", Modifier.padding(horizontal = 20.dp))
            }
        }
    }
    conversations(activity.browser, current)
    usedRules(
        activity.rules,
        "Règles utilisant cet agent",
        "Aucune règle n’utilise cet agent.",
    )
    if (feed.recent.isEmpty()) return
    val more = !activity.everything && feed.recent.size > RECENT_CONVERSATIONS
    // Finished, but also paused or not started: nothing runs, as in the Fil's own section.
    item(key = "activity:recent") {
        SignalSection(
            "Récentes",
            feed.recent.size,
            SectionInset,
            action = "Tout voir".takeIf { more },
            onAction = activity.showEverything,
        )
    }
    conversations(
        activity.browser,
        if (more) feed.recent.take(RECENT_CONVERSATIONS) else feed.recent,
    )
}

internal fun LazyListScope.conversations(browser: FeedBrowser, items: List<FeedItem>) {
    itemsIndexed(items, key = { _, item -> item.key }) { index, item ->
        FeedRow(
            item,
            { browser.open(item) },
            onDelete = browser.delete(item),
            now = browser.now,
            onHold = { browser.hold(item) },
            onMarkRead = { browser.markRead(listOf(item)) }.takeIf { item.readable },
            onPress = item.chatId?.let { id -> { browser.press(id) } },
            divider = index < items.lastIndex,
            canReconnect = browser.canReconnect,
        )
    }
}

/** The rules that use an agent or a project. The page holds them, so they survive their rows. */
internal class UsedRules(
    val listed: List<JsonObject>?,
    val catalog: HookRuleCatalog?,
    val error: String?,
    /** Whether a switch is being saved. */
    val toggling: Boolean,
    val toggle: (JsonObject) -> Unit,
    val openAll: () -> Unit,
    val open: (String) -> Unit,
)

/**
 * Reads the rules at [path] while the page shows them, [subject] naming whose they are. [all] is
 * the route, with its query, of the page that lists them.
 */
@Composable
internal fun rememberUsedRules(
    vm: CairnViewModel,
    subject: String,
    path: String,
    all: String,
    navigate: (String) -> Unit,
): UsedRules {
    val scope = rememberCoroutineScope()
    var rules by remember(subject) { mutableStateOf<List<JsonObject>?>(null) }
    var catalog by remember { mutableStateOf<HookRuleCatalog?>(null) }
    var error by remember(subject) { mutableStateOf<String?>(null) }
    // Kept apart: the next read succeeds without the switch having changed.
    var toggleError by remember(subject) { mutableStateOf<String?>(null) }
    var toggling by remember { mutableStateOf(false) }
    // A new round drops the answer of the read under way, older than the change just made.
    var round by remember { mutableIntStateOf(0) }
    LaunchedEffect(Unit) {
        try {
            catalog = vm.api.get("/hook-rules/catalog")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // Rules then name their event without its title.
        }
    }
    Poll("used-rules:$subject:$round", 10_000) {
        try {
            val output: JsonObject = vm.api.get(path)
            rules = output.list("rules").map { it.jsonObject }
            error = null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = e.message ?: "Impossible de charger les règles."
        }
    }
    fun toggle(rule: JsonObject) {
        if (toggling) return
        toggling = true
        toggleError = null
        scope.launch {
            try {
                val saved = toggleRule(vm, rule)
                rules = rules?.map {
                    if (it.text("id") == saved.text("id")) it.toggled(saved) else it
                }
                round++
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                toggleError = e.message ?: "Impossible de modifier la règle."
            } finally {
                toggling = false
            }
        }
    }
    return UsedRules(
        rules,
        catalog,
        toggleError ?: error,
        toggling,
        ::toggle,
        openAll = { navigate(all) },
        open = { navigate("$all&rule=${segment(it)}") },
    )
}

/**
 * [listed] keeps those of [rules] that belong here, [none] says there is none, and [unknown] why
 * they cannot be told.
 */
internal fun LazyListScope.usedRules(
    rules: UsedRules,
    title: String,
    none: String,
    listed: List<JsonObject>? = rules.listed,
    unknown: String? = null,
) {
    item(key = "activity:rules") {
        Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
            SignalSection(
                title,
                listed?.size,
                SectionInset,
                action = if (listed?.isEmpty() == true) "Ajouter" else "Gérer",
                onAction = rules.openAll,
            )
            Column(Modifier.padding(horizontal = 20.dp)) {
                rules.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                (unknown ?: none.takeIf { listed?.isEmpty() == true })?.let { Note(it) }
            }
        }
    }
    itemsIndexed(listed.orEmpty(), key = { _, rule -> "rule:${rule.text("id")}" }) { index, rule ->
        Column(Modifier.widthIn(max = 760.dp).fillMaxWidth().padding(horizontal = 20.dp)) {
            if (index > 0) RowDivider()
            UsedRuleRow(rule, rules)
        }
    }
}

@Composable
private fun UsedRuleRow(rule: JsonObject, rules: UsedRules) {
    val blocks = rule.list("blocks")
    SignalRow(
        rule.text("name"),
        ruleSummary(rule, rules.catalog),
        leading = { RowMark(ruleIcon(rule)) },
        subtitleColor =
            if (blocks.isNotEmpty() && blocks.first().text("kind") != "disabled")
                MaterialTheme.colorScheme.error
            else MaterialTheme.colorScheme.onSurfaceVariant,
        trailing =
            if (canToggleRule(rule)) {
                {
                    Switch(
                        checked = blocks.isEmpty(),
                        onCheckedChange = { rules.toggle(rule) },
                        enabled = !rules.toggling,
                        modifier =
                            Modifier.semantics {
                                contentDescription = "Activer ${rule.text("name")}"
                            },
                    )
                }
            } else null,
    ) {
        rules.open(rule.text("id"))
    }
}

/** The listed rule with what starting or stopping it changed. */
private fun JsonObject.toggled(saved: JsonObject) =
    JsonObject(this + saved.filterKeys { it in setOf("blocks", "allowed", "nextRun", "revision") })

/** Whether one of the agent's conversations is running, as its row in the list shows it. */
@Composable
internal fun agentWorks(vm: CairnViewModel, state: Workspace, agentId: String): Boolean {
    val chats = rememberFilConversations(vm, state).state?.chats
    return remember(chats, agentId) {
        buildFeed(chats.orEmpty().filter { it.agentId == agentId }).running.any { it.working }
    }
}
