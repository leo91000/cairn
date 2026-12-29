package build.cairn.app.ui

import android.content.Context
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.platform.LocalContext
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import kotlinx.coroutines.delay

/** What the reader sees and does in a list of conversations, in the Fil or a chat's drawer. */
internal class FeedBrowser(
    val feed: Feed,
    val filter: FeedSectionKind?,
    val now: Long,
    val canReconnect: Boolean,
    /** Shows one section, or the whole list. */
    val choose: (FeedSectionKind?) -> Unit,
    val folded: (FeedSectionKind) -> Boolean,
    val fold: (FeedSectionKind, Boolean) -> Unit,
    val open: (FeedItem) -> Unit,
    val hold: (FeedItem) -> Unit,
    val markRead: (List<FeedItem>) -> Unit,
    val delete: (FeedItem) -> (() -> Unit)?,
    val press: (String) -> Unit,
    val sections: List<FeedSection>,
    val depths: Map<String, Int>,
) {
    val shown = if (filter == null) sections else sections.filter { it.kind == filter }
}

/** The time the lists show, moving forward while they stay open. */
@Composable
internal fun rememberFeedClock(): Long {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = System.currentTimeMillis()
        }
    }
    return now
}

@Composable
internal fun rememberFeedBrowser(
    vm: CairnViewModel,
    state: Workspace,
    /** The conversations to list, a part of [everyChat] when a project or a search narrows them. */
    chats: List<Chat>?,
    everyChat: List<Chat>?,
    deletion: ConversationDeletion,
    openChat: (String) -> Unit,
    openConnections: () -> Unit,
    /** The Fil keeps its folded sections; a drawer opens with all of them unfolded. */
    keepsFolding: Boolean = true,
    /** A search looks into every section: the chosen one comes back with the whole list. */
    searching: Boolean = false,
): FeedBrowser {
    val now = rememberFeedClock()
    // The dock moving under the list recomposes its screen, not what it lists.
    val feed by
        remember(chats, everyChat, now, state.usableAgents) {
            derivedStateOf {
                buildFeed(
                    chats.orEmpty(),
                    vm.localReads,
                    now,
                    state.usableAgents,
                    everyChat.orEmpty(),
                )
            }
        }
    var filterName by rememberSaveable { mutableStateOf<String?>(null) }
    val sections = remember(feed) { feed.sections }
    val depths = remember(feed) { threadFeed(feed.all).associate { it.item.key to it.depth } }
    // A chip leaves with its last conversation: the whole list comes back.
    val filter = sections.find { it.kind.name == filterName }?.kind?.takeUnless { searching }
    // It would otherwise narrow the list again, unasked, when such a conversation returns.
    LaunchedEffect(chats != null, searching, filter) {
        if (chats != null && !searching && filter == null) filterName = null
    }
    val context = LocalContext.current
    val preferences =
        remember(context, keepsFolding) {
            if (keepsFolding) context.getSharedPreferences("fil_sections", Context.MODE_PRIVATE)
            else null
        }
    val folded =
        remember(preferences) {
            mutableStateMapOf<FeedSectionKind, Boolean>().apply {
                FeedSectionKind.entries.forEach { kind ->
                    put(
                        kind,
                        preferences?.getBoolean(kind.key, kind.collapsedByDefault) ?: false,
                    )
                }
            }
        }

    fun deletable(item: FeedItem) =
        item.chatId?.takeIf { canUseAgent(state.usableAgents, item.agentKey) }
    fun delete(item: FeedItem): (() -> Unit)? =
        deletable(item)?.let { id -> { deletion.delete(id) } }
    fun markRead(items: List<FeedItem>) {
        val snoozed = items.singleOrNull()?.takeIf { it.kind == FeedKind.SNOOZED }
        vm.markRead(
            items.map { it.read },
            snoozedUntil = snoozed?.wakeAt,
            snoozeTrigger = snoozed?.snoozeTrigger,
        )
    }

    var snoozing by remember { mutableStateOf<FeedItem?>(null) }
    snoozing?.let { item ->
        SnoozeConversationDialog(
            item.title,
            dismiss = { snoozing = null },
            quota = everyChat?.find { it.id == item.chatId }?.awaitingQuota() == true,
        ) { until, trigger ->
            snoozing = null
            item.chatId?.let { vm.snooze(it, item.snoozeAt, until, trigger) }
        }
    }
    // A long press shows what a conversation holds and what can be done with it, unread.
    var held by remember { mutableStateOf<FeedItem?>(null) }
    held?.let { item ->
        FilActionsSheet(
            item,
            now,
            close = { held = null },
            // Unlike its button, which leads to the accounts, this names the conversation.
            open = { item.chatId?.let(openChat) },
            markRead = { markRead(listOf(item)) },
            snooze = { snoozing = item },
            restore = {
                if (item.chatId != null && item.wakeAt != null)
                    vm.restoreSnooze(item.chatId, item.snoozeAt, item.wakeAt, item.snoozeTrigger)
            },
            delete = delete(item),
        )
    }

    return FeedBrowser(
        feed = feed,
        filter = filter,
        now = now,
        canReconnect = state.isOwner,
        choose = {
            Analytics.track("fil_filtered", mapOf("section" to (it?.key ?: "all")))
            filterName = it?.name
        },
        folded = folded::getValue,
        fold = { kind, value ->
            folded[kind] = value
            preferences?.edit()?.putBoolean(kind.key, value)?.apply()
        },
        open = { item ->
            when {
                item.kind == FeedKind.RECONNECT && state.isOwner -> openConnections()
                item.chatId != null -> openChat(item.chatId)
            }
        },
        hold = { held = it },
        markRead = ::markRead,
        delete = ::delete,
        press = { vm.readAhead(it, press = true) },
        sections = sections,
        depths = depths,
    )
}

internal fun LazyListScope.feedSections(
    browser: FeedBrowser,
    current: String? = null,
    /** What a search found is always in sight. */
    searching: Boolean = false,
    /** Off in a drawer, where a swipe closes it: a long press still offers to delete. */
    swipeToDelete: Boolean = true,
) {
    browser.shown.forEach { section ->
        // A chosen chip is an explicit request: its section never stays folded.
        val foldable = browser.filter == null && !searching
        val folded = foldable && browser.folded(section.kind)
        val unread = section.items.filter { it.unread }
        item(key = "section:${section.kind.key}") {
            FilSectionHeader(
                section,
                folded,
                toggle = { browser.fold(section.kind, !folded) }.takeIf { foldable },
                readAll = { browser.markRead(unread) }.takeIf { unread.isNotEmpty() },
            )
        }
        if (folded) return@forEach
        val rows = threadFeed(section.items, browser.depths)
        itemsIndexed(rows, key = { _, row -> row.item.key }) { index, row ->
            val (item, nested, depth) = row
            FeedRow(
                item,
                { browser.open(item) },
                onDelete = browser.delete(item),
                swipeToDelete = swipeToDelete,
                now = browser.now,
                nested = nested,
                depth = depth,
                onHold = { browser.hold(item) },
                onMarkRead = { browser.markRead(listOf(item)) }.takeIf { item.readable },
                onPress = item.chatId?.let { id -> { browser.press(id) } },
                divider = index < rows.lastIndex,
                canReconnect = browser.canReconnect,
                current = item.chatId != null && item.chatId == current,
            )
        }
    }
}

/** The project chosen for the list; null for all of them. */
internal class ProjectFilter(val project: String?)

@Composable
internal fun FeedProjectSheet(
    vm: CairnViewModel,
    state: Workspace,
    everyChat: List<Chat>?,
    now: Long,
    selected: String?,
    /** Receives the project chosen, or null when the sheet is only closed. */
    close: (ProjectFilter?) -> Unit,
) {
    val counts =
        remember(everyChat, now, state.usableAgents) {
            everyChat
                .orEmpty()
                .groupBy { it.projectId.orEmpty() }
                .mapValues { (_, chats) ->
                    val feed =
                        buildFeed(
                            chats,
                            vm.localReads,
                            now,
                            state.usableAgents,
                            everyChat.orEmpty(),
                        )
                    feed.forYou.size + feed.running.size + feed.waiting.size
                }
        }
    FilProjectSheet(state.projects, selected, counts, close = { close(null) }) {
        if (it != selected)
            Analytics.track("fil_project_filtered", mapOf("filtered" to (it != null)))
        close(ProjectFilter(it))
    }
}
