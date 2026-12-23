@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package build.cairn.app.ui

import android.content.Context
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import build.cairn.app.R
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import kotlinx.coroutines.delay

internal enum class FeedKind {
    QUESTION,
    FAILED_CHAT,
    RECONNECT,
    REVIEW,
    UNREAD_CHAT,
    RUNNING_CHAT,
    WAITING_CHAT,
    SNOOZED,
    CHAT,
}

internal data class FeedRequester(val title: String, val chatId: String)

internal data class FeedItem(
    val key: String,
    val kind: FeedKind,
    val title: String,
    val subtitle: String,
    val agent: String,
    val agentKey: String,
    val stamp: Long = 0,
    val startedAt: Long? = null,
    val chatId: String? = null,
    /** The agent is running now (not queued): the row animates. */
    val working: Boolean = false,
    /** A waiting conversation's deadline: when it resumes, or at the latest for a condition. */
    val wakeAt: Long? = null,
    /** It waits for a condition, so it may resume before [wakeAt]. */
    val condition: Boolean = false,
    /** Its result already arrived: it resumes as soon as capacity allows. */
    val resolved: Boolean = false,
    /** The opening of the agent's final message, for finished work not read yet. */
    val preview: String? = null,
    val requester: FeedRequester? = null,
    val originRule: build.cairn.contracts.ChatRuleOrigin? = null,
    /** The coding agent of its latest turn. */
    val harness: String? = null,
    val statusLabel: String = subtitle,
    val project: String? = null,
    val unread: Boolean = kind == FeedKind.UNREAD_CHAT,
    val readAt: Long = stamp,
    val snoozeAt: Long = readAt,
    /** It finished as expected: its row shows no status label, only a quiet mark. */
    val finished: Boolean = false,
) {
    /** Reading it changes something: it is unread, or a reminder still holds it. */
    val readable
        get() = (unread || kind == FeedKind.SNOOZED) && readAt > 0

    /** What reading this item marks, with the end of the work it reads. */
    val read
        get() = key to readAt
}

internal data class Feed(
    val forYou: List<FeedItem>,
    val running: List<FeedItem>,
    val recent: List<FeedItem>,
    /** Conversations that resume on their own, soonest first. */
    val waiting: List<FeedItem> = emptyList(),
) {
    val empty
        get() = forYou.isEmpty() && running.isEmpty() && waiting.isEmpty() && recent.isEmpty()

    /** Finished work waiting to be read, below what needs an answer or a decision. */
    val all
        get() = (forYou + running + waiting + recent).sortedByDescending { it.stamp }

    val unread
        get() = all.filter { it.unread }

    val sections: List<FeedSection>
        get() {
            val (unreadResults, needsYou) = forYou.partition { it.kind == FeedKind.UNREAD_CHAT }
            return listOf(
                    FeedSection(FeedSectionKind.NEEDS_YOU, needsYou),
                    FeedSection(FeedSectionKind.UNREAD, unreadResults),
                    FeedSection(FeedSectionKind.LIVE, running),
                    FeedSection(FeedSectionKind.WAITING, waiting),
                    FeedSection(FeedSectionKind.RECENT, recent),
                )
                .filter { it.items.isNotEmpty() }
        }
}

internal enum class FeedSectionKind(val label: String, val collapsedByDefault: Boolean = false) {
    NEEDS_YOU("À traiter"),
    UNREAD("À lire"),
    LIVE("En cours"),
    WAITING("Prévues"),
    RECENT("Récentes", collapsedByDefault = true);

    val key
        get() = name.lowercase()
}

internal data class FeedSection(val kind: FeedSectionKind, val items: List<FeedItem>)

private fun context(agent: String, project: String?) =
    listOfNotNull(agent.ifBlank { null }, project?.ifBlank { null }).joinToString(" · ")

/** 9:00 tomorrow, local time: when a snoozed conversation asks again. */
internal fun tomorrowMorning(
    now: Long = System.currentTimeMillis(),
    zone: java.time.ZoneId = java.time.ZoneId.systemDefault(),
): Long =
    java.time.Instant.ofEpochMilli(now)
        .atZone(zone)
        .toLocalDate()
        .plusDays(1)
        .atTime(9, 0)
        .atZone(zone)
        .toInstant()
        .toEpochMilli()

internal fun buildFeed(
    chats: List<Chat>,
    read: Map<String, Long> = emptyMap(),
    now: Long = System.currentTimeMillis(),
    usable: List<String>? = null,
    /** Every conversation, when [chats] is a part of them: access may come from a requester. */
    everyChat: List<Chat> = chats,
): Feed {
    fun unreadNow(key: String, finishedAt: Long?) =
        (read[key] ?: Long.MIN_VALUE) < (finishedAt ?: 0)
    val forYou = mutableListOf<FeedItem>()
    val toRead = mutableListOf<FeedItem>()
    val running = mutableListOf<FeedItem>()
    val waiting = mutableListOf<FeedItem>()
    val recent = mutableListOf<FeedItem>()
    chats
        .filter { it.lifecycle == "active" }
        .sortedByDescending { it.updatedAt }
        .forEach { chat ->
            val agent = chat.agentName.ifBlank { "Agent" }
            val activityAt = chat.readAt ?: chat.finishedAt ?: chat.updatedAt
            val until = chat.snoozedUntil
            val reminderDue = until != null && chat.unread && activityAt >= until
            val snoozed = until != null && until > now && !reminderDue
            val unread =
                !snoozed &&
                    chat.unread &&
                    unreadNow("chat:${chat.id}", activityAt) &&
                    (reminderDue ||
                        chat.requestedBy == null ||
                        chat.pendingQuestions > 0 ||
                        chat.outcome?.status == "blocked")
            fun item(kind: FeedKind, subtitle: String) =
                FeedItem(
                    "chat:${chat.id}",
                    kind,
                    chat.title,
                    subtitle,
                    agent,
                    chat.agentId,
                    chat.updatedAt,
                    chat.execution?.startedAt,
                    chatId = chat.id,
                    // A delegated conversation names the conversation that delegated it.
                    requester =
                        chat.requester?.let {
                            FeedRequester(
                                it.title.ifBlank { "Nouvelle conversation" },
                                it.chatId,
                            )
                        },
                    harness = chat.provider,
                    originRule = chat.originRule,
                    project = chat.projectName,
                    statusLabel =
                        when (kind) {
                            FeedKind.QUESTION -> "Répondre"
                            FeedKind.RECONNECT -> "Connexion requise"
                            FeedKind.REVIEW -> "Bloquée"
                            FeedKind.FAILED_CHAT -> "Échec"
                            FeedKind.SNOOZED -> "Reportée"
                            FeedKind.RUNNING_CHAT ->
                                if (chat.exclusiveSuspended) "Suspendue"
                                else if (chat.status == "queued") "En attente" else "En cours"
                            FeedKind.WAITING_CHAT -> "Reprise prévue"
                            else -> if (chat.paused) "En pause" else statusLabel(chat.status)
                        },
                    readAt = activityAt,
                    snoozeAt = maxOf(activityAt, chat.lastActivityAt ?: 0),
                    unread = unread,
                )
            val wait = chatWaitNotice(chat.execution)
            val requiredAccount =
                if (chat.status in setOf("running", "queued")) {
                    wait?.account
                        ?: (chat.accountRequired ?: chat.execution?.accountRequired)
                            ?.ifBlank { null }
                            ?.let(::providerLabel)
                } else null
            when {
                snoozed -> waiting += item(FeedKind.SNOOZED, "Reportée").copy(wakeAt = until)
                chat.pendingQuestions > 0 && !canDirectChat(usable, chat, everyChat) ->
                    waiting +=
                        item(
                            FeedKind.WAITING_CHAT,
                            "En attente d’une personne ayant accès à l’agent",
                        )
                chat.pendingQuestions > 0 ->
                    forYou +=
                        item(
                            FeedKind.QUESTION,
                            if (chat.pendingQuestions == 1L) "Une question vous attend"
                            else "${chat.pendingQuestions} questions vous attendent",
                        )
                requiredAccount != null ->
                    forYou +=
                        item(FeedKind.RECONNECT, "Compte $requiredAccount requis pour continuer")
                chat.status in setOf("failed", "interrupted") ||
                    (chat.paused && chat.error != null) ->
                    forYou +=
                        item(
                            FeedKind.FAILED_CHAT,
                            chat.error?.lineSequence()?.firstOrNull()?.ifBlank { null }
                                ?: statusLabel(chat.status),
                        )
                chat.status == "succeeded" &&
                    chat.outcome?.status == "blocked" &&
                    (unread || chat.wakeup == null || chat.paused) -> {
                    val outcome = chat.outcome
                    val label = "Bloquée · ${outcome.reason}"
                    if (unread) forYou += item(FeedKind.REVIEW, label)
                    else
                        recent +=
                            item(FeedKind.CHAT, label).copy(unread = false, statusLabel = "Bloquée")
                }
                reminderDue && unread ->
                    toRead +=
                        item(FeedKind.UNREAD_CHAT, "Report terminé")
                            .copy(stamp = activityAt, statusLabel = "Report terminé")
                !chat.paused &&
                    !chat.exclusiveSuspended &&
                    isQuotaWait(
                        chat.status,
                        chat.accountWaitReason ?: chat.execution?.accountWaitReason,
                        chat.accountRequired ?: chat.execution?.accountRequired,
                    ) -> waiting += item(FeedKind.WAITING_CHAT, "En attente de quota")
                !chat.paused && chat.status in setOf("running", "queued") ->
                    running +=
                        item(
                                FeedKind.RUNNING_CHAT,
                                if (chat.exclusiveSuspended)
                                    "Suspendue (exclusivité) · ${context(agent, chat.projectName)}"
                                else if (chat.status == "queued")
                                    "En attente · ${context(agent, chat.projectName)}"
                                else context(agent, chat.projectName),
                            )
                            .copy(working = chat.status == "running" && !chat.exclusiveSuspended)
                !chat.paused && chat.wakeup != null && chat.status == "succeeded" ->
                    waiting +=
                        item(
                                FeedKind.WAITING_CHAT,
                                listOfNotNull(
                                        waitTarget(chat.wakeup).short,
                                        chat.projectName?.ifBlank { null },
                                    )
                                    .joinToString(" · "),
                            )
                            .copy(
                                wakeAt = chat.wakeup.wakeAt,
                                condition = chat.wakeup.condition != null,
                                // Recorded by plugin condition polling; another run's result is
                                // only computed
                                // at resumption.
                                resolved = chat.wakeup.observation != null,
                            )
                unread && !chat.paused ->
                    toRead +=
                        item(FeedKind.UNREAD_CHAT, context(agent, chat.projectName))
                            .copy(
                                stamp = chat.finishedAt ?: chat.updatedAt,
                                preview = chat.preview,
                                finished = chat.status == "succeeded",
                            )
                else ->
                    recent +=
                        item(
                                FeedKind.CHAT,
                                if (chat.paused) "En pause · ${context(agent, chat.projectName)}"
                                else if (chat.status == "succeeded")
                                    "Terminée · ${context(agent, chat.projectName)}"
                                else context(agent, chat.projectName),
                            )
                            .copy(finished = !chat.paused && chat.status == "succeeded")
            }
        }
    return Feed(
        forYou + toRead.sortedByDescending { it.stamp },
        running.sortedBy { it.startedAt ?: Long.MAX_VALUE },
        recent.sortedByDescending { it.stamp },
        // A wait whose result arrived resumes first, before any deadline.
        waiting.sortedWith(compareBy({ !it.resolved }, { it.wakeAt ?: Long.MAX_VALUE })),
    )
}

/**
 * Rows in reading order, each delegated conversation right below the work that started it when both
 * are listed. One that started without its requester in the list stays in place and names it
 * instead. The second value tells whether the row is nested.
 */
internal data class ThreadRow(val item: FeedItem, val nested: Boolean, val depth: Int)

internal fun threadFeed(
    items: List<FeedItem>,
    depths: Map<String, Int> = emptyMap(),
): List<ThreadRow> {
    val byChat = items.filter { it.chatId != null }.associateBy { it.chatId }
    val childrenOf = mutableMapOf<String, MutableList<FeedItem>>()
    val roots = mutableListOf<FeedItem>()
    items.forEach { item ->
        val parent = item.requester?.let { byChat[it.chatId] }
        if (parent != null && parent.key != item.key)
            childrenOf.getOrPut(parent.key) { mutableListOf() } += item
        else roots += item
    }

    val rows = mutableListOf<ThreadRow>()
    val placed = mutableSetOf<String>()
    // Include rows without roots (a corrupt cycle) once, after the rooted trees.
    for (root in roots + items) {
        if (root.key in placed) continue
        val stack = ArrayDeque<Pair<FeedItem, Int>>()
        stack.addLast(root to 0)
        while (stack.isNotEmpty()) {
            val (item, depth) = stack.removeLast()
            if (!placed.add(item.key)) continue
            rows += ThreadRow(item, depth > 0, depths[item.key] ?: depth)
            for (child in childrenOf[item.key].orEmpty().asReversed()) {
                stack.addLast(child to depth + 1)
            }
        }
    }
    return rows
}

/** Conversation swipe order, following the Fil's sections and requester nesting. */
internal fun Feed.keys() = sections.flatMap { threadFeed(it.items) }.map { (item, _) -> item.key }

/** The shell and its pages share one conversation stream . */
internal data class FilSnapshot(val conversations: LiveSnapshot)

internal val LocalFilSnapshot = compositionLocalOf<FilSnapshot?> { null }

@Composable
internal fun rememberFilConversations(vm: CairnViewModel, state: Workspace): LiveSnapshot =
    LocalFilSnapshot.current?.conversations ?: rememberLive(vm, state, "/chats/stream")

internal fun feedSummary(feed: Feed): String {
    val parts = mutableListOf<String>()
    if (feed.running.isNotEmpty())
        parts +=
            if (feed.running.size == 1) "1 agent au travail"
            else "${feed.running.size} agents au travail"
    val need = feed.forYou.count { !it.unread }
    if (need > 0) parts += if (need == 1) "1 élément pour vous" else "$need éléments pour vous"
    if (feed.unread.isNotEmpty())
        parts +=
            if (feed.unread.size == 1) "1 résultat à lire"
            else "${feed.unread.size} résultats à lire"
    if (feed.waiting.isNotEmpty())
        parts +=
            if (feed.waiting.size == 1) "1 reprise prévue"
            else "${feed.waiting.size} reprises prévues"
    return parts.joinToString(" · ").ifBlank { "Tout est calme." }
}

internal fun greeting(hour: Int = java.time.LocalTime.now().hour) =
    if (hour in 5..17) "Bonjour." else "Bonsoir."

@Composable
fun FilScreen(
    vm: CairnViewModel,
    state: Workspace,
    openChat: (String) -> Unit,
    openConnections: () -> Unit,
    search: () -> Unit,
    openAccount: () -> Unit = {},
    openSettings: () -> Unit = openAccount,
    /** Shows only this project's conversations. */
    project: String? = null,
    chooseProject: (String?) -> Unit = {},
    /** Another part of the list is shown. */
    filtered: () -> Unit = {},
) {
    val live = rememberFilConversations(vm, state)
    var connection by rememberSaveable { mutableStateOf(false) }
    if (connection)
        ConnectionSheet(
            vm,
            state,
            close = { connection = false },
            openSettings = openSettings,
            openAccount = openAccount,
        )
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = System.currentTimeMillis()
        }
    }
    val deletion = rememberConversationDeletion(vm)
    val everyChat = live.state?.chats?.filter { it.id !in deletion.hidden }
    val selectedProject = state.projects.find { it.id == project }
    val chats =
        if (selectedProject == null) everyChat
        else everyChat?.filter { it.projectId == selectedProject.id }
    // The dock moving under the list recomposes this screen, not what it lists.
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
    val depths = remember(feed) { threadFeed(feed.all).associate { it.item.key to it.depth } }
    val sections = feed.sections
    var filterName by rememberSaveable { mutableStateOf<String?>(null) }
    // A chip leaves with its last conversation: the whole list comes back.
    val filter = sections.find { it.kind.name == filterName }?.kind
    // It would otherwise narrow the list again, unasked, when such a conversation returns.
    LaunchedEffect(chats != null, filter) {
        if (chats != null && filter == null) filterName = null
    }
    val shownSections = if (filter == null) sections else sections.filter { it.kind == filter }
    val context = LocalContext.current
    val sectionPreferences =
        remember(context) {
            context.getSharedPreferences("fil_sections", Context.MODE_PRIVATE)
        }
    val collapsed =
        remember(sectionPreferences) {
            mutableStateMapOf<FeedSectionKind, Boolean>().apply {
                FeedSectionKind.entries.forEach { kind ->
                    put(kind, sectionPreferences.getBoolean(kind.key, kind.collapsedByDefault))
                }
            }
        }
    fun setCollapsed(kind: FeedSectionKind, value: Boolean) {
        collapsed[kind] = value
        sectionPreferences.edit().putBoolean(kind.key, value).apply()
    }
    val listState = rememberLazyListState()
    fun open(item: FeedItem) {
        when {
            item.kind == FeedKind.RECONNECT && state.isOwner -> openConnections()
            item.chatId != null -> openChat(item.chatId)
        }
    }
    fun markRead(item: FeedItem) {
        val deadline = item.wakeAt.takeIf { item.kind == FeedKind.SNOOZED }
        vm.markRead(listOf(item.read), snoozedUntil = deadline)
    }
    fun deletable(item: FeedItem) =
        item.chatId?.takeIf { canUseAgent(state.usableAgents, item.agentKey) }

    var choosingProject by rememberSaveable { mutableStateOf(false) }
    if (choosingProject) {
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
        FilProjectSheet(
            state.projects,
            selectedProject?.id,
            counts,
            close = { choosingProject = false },
        ) {
            choosingProject = false
            if (it != selectedProject?.id)
                Analytics.track("fil_project_filtered", mapOf("filtered" to (it != null)))
            listState.requestScrollToItem(0)
            chooseProject(it)
        }
    }
    var snoozing by remember { mutableStateOf<FeedItem?>(null) }
    snoozing?.let { item ->
        SnoozeConversationDialog(item.title, dismiss = { snoozing = null }) { until ->
            snoozing = null
            item.chatId?.let { vm.snooze(it, item.snoozeAt, until) }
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
            markRead = { markRead(item) },
            snooze = { snoozing = item },
            restore = { item.chatId?.let(vm::restoreSnooze) },
            delete = deletable(item)?.let { id -> { deletion.delete(id) } },
        )
    }

    var headerHeight by remember { mutableIntStateOf(0) }
    val top = with(LocalDensity.current) { headerHeight.toDp() }
    val bottom = LocalChatBottomInset.current
    val background = MaterialTheme.colorScheme.background
    // The header and the dock float over the list: a focused row must stay between them.
    val original = LocalBringIntoViewSpec.current
    val hidden = headerHeight + with(LocalDensity.current) { bottom.roundToPx() }
    val unobscured = rememberUnobscured(original, hidden, headerHeight)
    Box(Modifier.fillMaxSize()) {
        CompositionLocalProvider(LocalBringIntoViewSpec provides unobscured) {
            LazyColumn(
                Modifier.fillMaxSize()
                    .testTag("fil")
                    .headerBackdrop(headerHeight, background, listState),
                state = listState,
                contentPadding = PaddingValues(top = top, bottom = bottom + 24.dp),
            ) {
                item(key = "header") {
                    Column(Modifier.widthIn(max = 760.dp)) {
                        val calm =
                            feed.forYou.isEmpty() && feed.unread.isEmpty() && feed.running.isEmpty()
                        if (chats != null && calm)
                            FilCalm(
                                feed.empty,
                                state.agents
                                    .find {
                                        it.id == defaultAgent(state.usableAgents, state.agents)
                                    }
                                    ?.takeIf { canUseAgent(state.usableAgents, it.id) }
                                    ?.name,
                                oneProject = selectedProject != null,
                            )
                        if (sections.size > 1)
                            CompositionLocalProvider(LocalBringIntoViewSpec provides original) {
                                FilFilters(sections, filter) {
                                    Analytics.track(
                                        "fil_filtered",
                                        mapOf("section" to (it?.key ?: "all")),
                                    )
                                    filterName = it?.name
                                    filtered()
                                }
                            }
                        if (chats == null)
                            LinearProgressIndicator(
                                Modifier.fillMaxWidth()
                                    .padding(horizontal = 20.dp, vertical = 12.dp)
                            )
                        live.error?.let {
                            Text(
                                it,
                                Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                    }
                }
                shownSections.forEach { section ->
                    // A chosen chip is an explicit request: its section never stays folded.
                    val isCollapsed = filter == null && collapsed.getValue(section.kind)
                    val unread = section.items.filter { it.unread }
                    item(key = "section:${section.kind.key}") {
                        FilSectionHeader(
                            section,
                            isCollapsed,
                            toggle =
                                { setCollapsed(section.kind, !isCollapsed) }.takeIf {
                                    filter == null
                                },
                            readAll =
                                if (unread.isNotEmpty()) {
                                    { vm.markRead(unread.map { it.read }) }
                                } else null,
                        )
                    }
                    if (!isCollapsed) {
                        val rows = threadFeed(section.items, depths)
                        itemsIndexed(rows, key = { _, row -> row.item.key }) { index, row ->
                            val (item, nested, depth) = row
                            FeedRow(
                                item,
                                { open(item) },
                                onDelete = deletable(item)?.let { id -> { deletion.delete(id) } },
                                now = now,
                                nested = nested,
                                depth = depth,
                                onHold = { held = item },
                                onMarkRead = { markRead(item) }.takeIf { item.readable },
                                onPress = item.chatId?.let { id -> { vm.readAheadOnPress(id) } },
                                divider = index < rows.lastIndex,
                                canReconnect = state.isOwner,
                            )
                        }
                    }
                }
            }
        }
        FilHeader(
            state,
            selectedProject,
            openConnection = { connection = true },
            chooseProject = { choosingProject = true },
            search = search,
            // Between the controls, a drag still scrolls the list, but a press never reaches the
            // row blurred behind them.
            Modifier.onSizeChanged { headerHeight = it.height }
                .scrollable(listState, Orientation.Vertical, reverseDirection = true),
        )
    }
}

/** The conversation's latest words and every action on it, without opening or reading it. */
@Composable
internal fun FilActionsSheet(
    item: FeedItem,
    now: Long,
    close: () -> Unit,
    open: () -> Unit,
    markRead: () -> Unit,
    snooze: () -> Unit,
    restore: () -> Unit,
    delete: (() -> Unit)?,
) {
    fun leave(action: () -> Unit) {
        close()
        action()
    }
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        modifier = Modifier.testTag("fil-actions"),
    ) {
        Column(
            Modifier.verticalScroll(rememberScrollState())
                .padding(start = 20.dp, end = 20.dp, bottom = 20.dp)
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                AgentAvatar(item.agent, item.agentKey.ifBlank { item.agent }, 44.dp)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        item.title,
                        Modifier.semantics { heading() },
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 3,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        listOf(context(item.agent, item.project), shortStamp(item.stamp, now))
                            .filter { it.isNotBlank() }
                            .joinToString(" · "),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            item.preview
                ?.ifBlank { null }
                ?.let {
                    Text(
                        it,
                        Modifier.padding(top = 12.dp).testTag("fil-preview"),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 12,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            androidx.compose.material3.Button(
                onClick = { leave(open) },
                modifier = Modifier.fillMaxWidth().padding(vertical = 14.dp).heightIn(min = 48.dp),
            ) {
                Text("Ouvrir la conversation")
            }
            if (item.readable) {
                SheetAction("Marquer comme lue", CairnIcons.Check) { leave(markRead) }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            }
            if (item.kind == FeedKind.SNOOZED)
                SheetAction("Rétablir", CairnIcons.Undo) { leave(restore) }
            else SheetAction("Reporter jusqu’à…", CairnIcons.Clock) { leave(snooze) }
            if (delete != null) {
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                SheetAction("Supprimer", CairnIcons.Trash, MaterialTheme.colorScheme.error) {
                    leave(delete)
                }
            }
        }
    }
}

@Composable
private fun SheetAction(
    label: String,
    icon: ImageVector,
    color: Color = MaterialTheme.colorScheme.onSurface,
    action: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .clickable(role = Role.Button, onClick = action)
            .padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Icon(icon, null, Modifier.size(20.dp), tint = color)
        Text(label, style = MaterialTheme.typography.titleSmall, color = color)
    }
}

@Composable
private fun FilSectionHeader(
    section: FeedSection,
    collapsed: Boolean,
    /** Null while a chip shows this section alone. */
    toggle: (() -> Unit)?,
    readAll: (() -> Unit)?,
) {
    Row(
        Modifier.widthIn(max = 760.dp)
            .fillMaxWidth()
            .padding(start = 12.dp, end = 8.dp, top = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            Modifier.weight(1f)
                .clip(RoundedCornerShape(12.dp))
                .then(
                    if (toggle != null) Modifier.clickable(role = Role.Button, onClick = toggle)
                    else Modifier
                )
                .testTag("fil-section-${section.kind.key}")
                .semantics(mergeDescendants = true) {
                    heading()
                    if (toggle == null) return@semantics
                    stateDescription = if (collapsed) "Repliée" else "Dépliée"
                    if (collapsed)
                        expand {
                            toggle()
                            true
                        }
                    else
                        collapse {
                            toggle()
                            true
                        }
                }
                .heightIn(min = 48.dp)
                .padding(horizontal = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(7.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(section.kind.label, style = MaterialTheme.typography.titleMedium)
            Text(
                section.items.size.toString(),
                style = MaterialTheme.typography.titleSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (toggle != null)
                Icon(
                    if (collapsed) CairnIcons.Right else CairnIcons.Down,
                    null,
                    Modifier.size(14.dp),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
        }
        if (readAll != null)
            TextButton(
                onClick = readAll,
                modifier =
                    Modifier.testTag("read-all-${section.kind.key}").semantics {
                        contentDescription = "Tout marquer lu : ${section.kind.label}"
                    },
            ) {
                Text("Tout marquer lu")
            }
    }
}

@Composable
internal fun CairnLogo() {
    val tile = if (signal == DarkSignal) R.drawable.cairn_tile_dark else R.drawable.cairn_tile_light
    Image(
        painter = painterResource(tile),
        contentDescription = null,
        modifier = Modifier.size(40.dp),
    )
}

@Composable
internal fun Wordmark() {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        CairnLogo()
        Text(
            "Cairn",
            style = MaterialTheme.typography.headlineMedium,
            fontWeight = FontWeight.Bold,
            color = MaterialTheme.colorScheme.primary,
        )
    }
}

/** The agent's avatar: a comet while it works, else what the row asks for in its corner. */
@Composable
internal fun FilAvatar(item: FeedItem, size: androidx.compose.ui.unit.Dp) {
    val key = item.agentKey.ifBlank { item.agent }
    if (item.working) {
        Box(Modifier.semantics { contentDescription = item.statusLabel }) {
            WorkingAvatar(item.agent, key, size)
        }
        return
    }
    Box {
        AgentAvatar(item.agent, key, size)
        if (!item.finished)
            Box(
                Modifier.align(Alignment.BottomEnd)
                    .offset(5.dp, 4.dp)
                    .background(MaterialTheme.colorScheme.background, CircleShape)
                    .padding(1.dp)
            ) {
                StatusMark(item)
            }
    }
}

/** The row's status glyph, coloured like its label: quiet once the work finished as expected. */
@Composable
private fun StatusMark(item: FeedItem) {
    val (icon, tint) =
        when {
            item.kind == FeedKind.QUESTION -> CairnIcons.CircleAlert to signal.answer
            item.kind == FeedKind.RECONNECT -> CairnIcons.CircleAlert to signal.warning
            item.kind == FeedKind.FAILED_CHAT -> CairnIcons.CircleX to signal.attention
            item.kind == FeedKind.REVIEW -> CairnIcons.CirclePause to signal.warning
            item.kind == FeedKind.RUNNING_CHAT ->
                CairnIcons.CircleProgress to MaterialTheme.colorScheme.primary
            item.kind == FeedKind.WAITING_CHAT || item.kind == FeedKind.SNOOZED ->
                CairnIcons.Clock to MaterialTheme.colorScheme.primary
            item.finished ->
                CairnIcons.CircleCheck to
                    MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.7f)
            item.kind == FeedKind.CHAT && item.statusLabel == "En pause" ->
                CairnIcons.CirclePause to MaterialTheme.colorScheme.onSurfaceVariant
            else -> CairnIcons.Circle to MaterialTheme.colorScheme.onSurfaceVariant
        }
    Icon(
        icon,
        contentDescription = item.statusLabel,
        modifier = Modifier.size(15.dp).testTag("fil-mark"),
        tint = tint,
    )
}

/** What the row asks for, in the colour of its status mark. */
@Composable
private fun FeedKind.accent(): Color =
    when (this) {
        FeedKind.QUESTION -> signal.answer
        FeedKind.FAILED_CHAT -> signal.attention
        FeedKind.RECONNECT,
        FeedKind.REVIEW -> signal.warning
        else -> MaterialTheme.colorScheme.onSurfaceVariant
    }

/** The one action that moves a conversation waiting for the reader forward. */
private fun FeedKind.action(canReconnect: Boolean): String? =
    when (this) {
        FeedKind.QUESTION -> "Répondre"
        FeedKind.RECONNECT -> "Reconnecter".takeIf { canReconnect }
        FeedKind.FAILED_CHAT,
        FeedKind.REVIEW -> "Voir"
        else -> null
    }

/** The line under a title: the reason first when the row has one, then where the work happens. */
private fun FeedItem.detail(): Pair<String?, String?> {
    val place = project?.ifBlank { null } ?: agent
    return when (kind) {
        FeedKind.QUESTION,
        FeedKind.RECONNECT,
        FeedKind.FAILED_CHAT,
        FeedKind.REVIEW -> subtitle to place
        FeedKind.WAITING_CHAT,
        FeedKind.SNOOZED -> null to if (place in subtitle) subtitle else "$subtitle · $place"
        FeedKind.UNREAD_CHAT ->
            statusLabel.takeUnless { finished } to
                (preview?.ifBlank { null } ?: context(agent, project))
        FeedKind.RUNNING_CHAT -> statusLabel.takeUnless { working } to context(agent, project)
        FeedKind.CHAT -> statusLabel.takeUnless { finished } to context(agent, project)
    }
}

@Composable
private fun RowAction(label: String, title: String, primary: Boolean, action: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    Surface(
        onClick = action,
        color = Color.Transparent,
        shape = CircleShape,
        modifier =
            Modifier.padding(start = 8.dp).heightIn(min = 48.dp).semantics {
                contentDescription = "$label : $title"
            },
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                label,
                Modifier.background(
                        if (primary) colors.primary else colors.surfaceContainerHigh,
                        CircleShape,
                    )
                    .padding(horizontal = 14.dp, vertical = 9.dp),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = if (primary) colors.onPrimary else colors.onSurface,
                maxLines = 1,
            )
        }
    }
}

@Composable
internal fun FeedRow(
    item: FeedItem,
    onClick: () -> Unit,
    onDelete: (() -> Unit)? = null,
    now: Long,
    nested: Boolean = false,
    depth: Int = if (nested) 1 else 0,
    /** Shows the conversation's preview and actions without opening it. */
    onHold: (() -> Unit)? = null,
    onMarkRead: (() -> Unit)? = null,
    /** A finger landed on the row: it may open soon. */
    onPress: (() -> Unit)? = null,
    divider: Boolean = false,
    canReconnect: Boolean = true,
) {
    val haptics = LocalHapticFeedback.current
    val action = item.kind.action(canReconnect)
    // Beside the title, a large button would leave it only a few letters.
    val largeText = LocalDensity.current.fontScale >= 1.5f
    val line = MaterialTheme.colorScheme.outlineVariant
    val avatar = if (nested) 30.dp else 40.dp
    val start = if (nested) 48.dp else 20.dp
    val gap = 12.dp
    val requesterLabel =
        item.requester?.let {
            val level = if (depth > 1) "Niveau $depth · " else ""
            "${level}Délégué par ${it.title}"
        }
    val accessibilityActions =
        listOfNotNull(
            onMarkRead?.let { action ->
                CustomAccessibilityAction("Marquer comme lue") {
                    action()
                    true
                }
            }
        )
    SwipeToDeleteRow(
        Modifier.widthIn(max = 760.dp),
        enabled = onDelete != null,
        onDelete = { onDelete?.invoke() },
    ) { swipe ->
        Row(
            swipe
                .fillMaxWidth()
                .semantics {
                    val descriptions =
                        listOfNotNull(
                            item.statusLabel.takeIf { item.finished },
                            // The result's first lines take the place of who worked, and where.
                            context(item.agent, item.project).takeIf {
                                item.kind == FeedKind.UNREAD_CHAT && !item.preview.isNullOrBlank()
                            },
                            requesterLabel.takeIf { nested && depth == 1 },
                        )
                    if (descriptions.isNotEmpty())
                        stateDescription = descriptions.joinToString(". ")
                    if (accessibilityActions.isNotEmpty()) customActions = accessibilityActions
                }
                .onPressDown(onPress)
                .combinedClickable(
                    onClick = onClick,
                    onLongClickLabel = onHold?.let { "Aperçu et actions" },
                    onLongClick =
                        onHold?.let {
                            {
                                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                it()
                            }
                        },
                )
                .then(if (item.unread) Modifier.testTag("unread") else Modifier)
                .then(if (nested) Modifier.testTag("fil-nested") else Modifier)
                .drawBehind {
                    if (divider)
                        drawLine(
                            line,
                            Offset((start + avatar + gap).toPx(), size.height),
                            Offset(size.width - 16.dp.toPx(), size.height),
                            1.dp.toPx(),
                        )
                }
                .heightIn(min = if (nested) 52.dp else 64.dp)
                .padding(start = start, end = 16.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            FilAvatar(item, avatar)
            Spacer(Modifier.width(gap))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (item.unread)
                        Box(
                            Modifier.padding(end = 6.dp)
                                .size(6.dp)
                                .background(MaterialTheme.colorScheme.primary, CircleShape)
                                .semantics { contentDescription = "Non lu" }
                        )
                    Text(
                        item.title,
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                FeedDetail(item, nested, now)
                item.originRule?.let { origin ->
                    val type = if (origin.schedule) "Programmation" else "Règle"
                    FeedNote("$type · ${origin.ruleName}")
                }
                if (!nested || depth != 1)
                    requesterLabel?.let {
                        FeedNote("↳ $it", Modifier.testTag("fil-requester"))
                    }
                if (action != null && largeText)
                    RowAction(action, item.title, item.kind == FeedKind.QUESTION, onClick)
            }
            if (action != null && largeText) Unit
            else if (action != null)
                RowAction(action, item.title, item.kind == FeedKind.QUESTION, onClick)
            else {
                Spacer(Modifier.width(8.dp))
                val waits = item.kind == FeedKind.WAITING_CHAT || item.kind == FeedKind.SNOOZED
                if (!waits)
                    Text(
                        if (item.kind == FeedKind.RUNNING_CHAT) elapsed(item.startedAt, now)
                        else shortStamp(item.stamp, now),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
        }
    }
}

@Composable
private fun FeedDetail(item: FeedItem, nested: Boolean, now: Long) {
    val (reason, place) = item.detail()
    val accent = item.kind.accent()
    // The mark stays beside the first line of a longer text.
    Row(Modifier.padding(top = 2.dp)) {
        if (!nested)
            item.harness?.let {
                Box(
                    Modifier.padding(top = 2.dp, end = 5.dp).testTag("harness-$it").semantics {
                        contentDescription = "Dernier harness : ${providerLabel(it)}"
                    }
                ) {
                    ProviderMark(it, 12.dp)
                }
            }
        Text(
            buildAnnotatedString {
                if (reason != null)
                    withStyle(SpanStyle(color = accent, fontWeight = FontWeight.Medium)) {
                        append(reason)
                    }
                if (place != null) append(if (reason != null) " · $place" else place)
            },
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
    if (item.kind == FeedKind.WAITING_CHAT || item.kind == FeedKind.SNOOZED)
        Text(
            item.wakeAt?.let { waitLeft(it, item.condition, item.resolved, now) }
                ?: "Selon disponibilité",
            Modifier.testTag("fil-wait-time"),
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.primary,
        )
}

@Composable
private fun FeedNote(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier,
        style = MaterialTheme.typography.labelSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}
