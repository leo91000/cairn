package build.cairn.app.ui

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.ApiException
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Chat
import build.cairn.app.data.Workspace
import build.cairn.contracts.ConversationSnoozeAction
import build.cairn.contracts.MarkReadInput
import build.cairn.contracts.OrganizationAction
import build.cairn.contracts.ReadMark
import build.cairn.contracts.ReadTarget
import build.cairn.contracts.SetConversationSnoozeInput
import build.cairn.contracts.SnoozeTrigger
import build.cairn.contracts.markRead
import build.cairn.contracts.snoozeChat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal enum class QueueSection(val label: String) {
    ALL("Toutes"),
    ATTENTION("À traiter"),
    UNREAD("Non lues"),
    SNOOZED("Reportées"),
}

internal enum class QueueSort(val label: String) {
    PRIORITY("Priorité"),
    NEWEST("Plus récentes"),
    OLDEST("Plus anciennes"),
    TITLE("Titre"),
}

internal fun Feed.queue(section: QueueSection, sort: QueueSort): List<FeedItem> {
    fun priority(item: FeedItem): Int =
        when {
            item.kind in
                setOf(
                    FeedKind.QUESTION,
                    FeedKind.FAILED_CHAT,
                    FeedKind.RECONNECT,
                    FeedKind.REVIEW,
                ) -> 0
            item.unread -> 1
            else -> 2
        }
    val items =
        when (section) {
            QueueSection.ALL -> sections.flatMap { it.items }
            QueueSection.ATTENTION -> forYou.filter { it.kind != FeedKind.UNREAD_CHAT }
            QueueSection.UNREAD -> unread
            QueueSection.SNOOZED -> waiting.filter { it.kind == FeedKind.SNOOZED }
        }
    return when (sort) {
        QueueSort.PRIORITY ->
            if (section == QueueSection.SNOOZED) items.sortedBy { it.wakeAt ?: Long.MAX_VALUE }
            else
                items.sortedWith(compareBy<FeedItem> { priority(it) }.thenByDescending { it.stamp })
        QueueSort.NEWEST -> items.sortedByDescending { it.stamp }
        QueueSort.OLDEST -> items.sortedBy { it.stamp }
        QueueSort.TITLE -> items.sortedBy { it.title.lowercase() }
    }
}

internal fun Chat.awaitingQuota() =
    isQuotaWait(
        status,
        accountWaitReason ?: execution?.accountWaitReason,
        accountRequired ?: execution?.accountRequired,
    )

/** Never let a live refresh substitute a different turn for a selection or confirmation. */
internal fun FeedItem.sameObservation(current: FeedItem?): Boolean =
    current != null &&
        key == current.key &&
        kind == current.kind &&
        readAt == current.readAt &&
        snoozeAt == current.snoozeAt &&
        wakeAt == current.wakeAt &&
        snoozeTrigger == current.snoozeTrigger &&
        unread == current.unread

internal fun List<FeedItem>.nextAfter(selected: Set<String>): FeedItem? =
    getOrNull(indexOfLast { it.key in selected } + 1)

private enum class QueueOperation(val label: String) {
    READ("Marquer comme lues"),
    SNOOZE("Reporter"),
    RESTORE("Lever le report"),
}

@Composable
internal fun ConversationQueue(
    vm: CairnViewModel,
    state: Workspace,
    all: List<Chat>,
    chats: List<Chat>,
    groups: ConversationGroups,
    filters: ConversationFilters,
    openChat: (String) -> Unit,
) {
    var section by remember { mutableStateOf(QueueSection.ALL) }
    var sort by remember { mutableStateOf(QueueSort.PRIORITY) }
    var refresh by remember { mutableIntStateOf(0) }
    val now = rememberFeedClock()
    val feed by
        remember(chats, all, state.usableAgents, now) {
            derivedStateOf { buildFeed(chats, vm.localReads, now, state.usableAgents, all) }
        }
    val ordered = remember(feed, section, sort) { feed.queue(section, sort) }
    // Preserve row positions during a triage pass, appending arrivals until the next sort.
    val positions = remember(section, sort, refresh, filters) { mutableMapOf<String, Int>() }
    val rows =
        remember(ordered, positions, refresh) {
            ordered.forEach { positions.putIfAbsent(it.key, positions.size) }
            ordered.sortedBy { positions.getValue(it.key) }
        }
    val byId = remember(chats) { chats.associateBy { it.id } }
    val list = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val api = vm.api
    var selected by
        remember(section, sort, filters, refresh) { mutableStateOf(mapOf<String, FeedItem>()) }
    var busy by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<String?>(null) }
    var operation by remember { mutableStateOf<QueueOperation?>(null) }
    var targets by remember { mutableStateOf<List<FeedItem>>(emptyList()) }
    val current by rememberUpdatedState(remember(rows) { rows.associateBy { it.key } })
    val checked = selected.values.filter { it.sameObservation(current[it.key]) }
    val checkedKeys = checked.map { it.key }.toSet()
    val changed = "L’activité a changé. Vérifiez la sélection restante."
    LaunchedEffect(section, sort, filters, refresh) { list.scrollToItem(0) }
    LaunchedEffect(checkedKeys, selected, busy) {
        if (!busy && checked.size != selected.size) {
            selected = checked.associateBy { it.key }
            operation = null
            failure = changed
        }
    }

    fun advance(keys: Set<String>) {
        val next = rows.nextAfter(keys)
        selected =
            if (next != null && next.sameObservation(current[next.key])) mapOf(next.key to next)
            else emptyMap()
        if (selected.isNotEmpty()) {
            scope.launch {
                val index = current.keys.indexOfFirst { it == next?.key }
                if (index >= 0) list.scrollToItem(index)
            }
        }
    }

    fun changeMembership(change: OrganizationAction) {
        val submitted = selected
        groups.submit(change) {
            // The screen can outlive this queue, and the same rows can be selected again.
            if (selected === submitted) selected = emptyMap()
        }
    }

    fun process(action: QueueOperation, until: Long = 0, trigger: SnoozeTrigger? = null) {
        operation = null
        val batch = targets
        if (batch.any { !it.sameObservation(current[it.key]) }) {
            failure = changed
            return
        }
        busy = true
        failure = null
        scope.launch {
            val processed = mutableSetOf<String>()
            try {
                if (action == QueueOperation.READ) {
                    if (batch.any { !it.sameObservation(current[it.key]) }) {
                        failure = changed
                        return@launch
                    }
                    val marks = batch.map {
                        ReadMark(
                            target = ReadTarget.A(chatId = checkNotNull(it.chatId)),
                            finishedAt = it.readAt,
                            snoozeTrigger = it.snoozeTrigger,
                            snoozedUntil = it.wakeAt.takeIf { _ -> it.kind == FeedKind.SNOOZED },
                        )
                    }
                    api.markRead(MarkReadInput(marks))
                    if (vm.api !== api) return@launch
                    batch.forEach { item ->
                        vm.localReads[item.key] = maxOf(item.readAt, vm.localReads[item.key] ?: 0)
                        processed += item.key
                    }
                } else {
                    for (item in batch) {
                        if (!item.sameObservation(current[item.key])) break
                        val change =
                            when {
                                action == QueueOperation.RESTORE ->
                                    ConversationSnoozeAction.B(
                                        finishedAt = item.snoozeAt,
                                        until = checkNotNull(item.wakeAt),
                                        trigger = item.snoozeTrigger,
                                    )
                                trigger != null ->
                                    ConversationSnoozeAction.C(
                                        finishedAt = item.snoozeAt,
                                        trigger = trigger,
                                        until = until,
                                    )
                                else ->
                                    ConversationSnoozeAction.A(
                                        finishedAt = item.snoozeAt,
                                        until = until,
                                    )
                            }
                        val response =
                            api.snoozeChat(
                                SetConversationSnoozeInput(change, checkNotNull(item.chatId))
                            )
                        if (vm.api !== api) return@launch
                        if (action == QueueOperation.RESTORE) {
                            if (response.snoozedUntil != null) continue
                            vm.localReads.remove(item.key)
                        } else if (response.snoozedUntil != until) continue
                        processed += item.key
                    }
                }
                if (processed.size != batch.size) failure = changed
                else if (batch.size == 1) advance(processed)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                failure =
                    if (e is ApiException && e.status == 409) changed
                    else
                        "Action interrompue après ${processed.size} sur ${batch.size}. Vérifiez la sélection restante."
            } finally {
                selected = selected - processed
                busy = false
                if (processed.isNotEmpty())
                    Analytics.track(
                        "conversation_queue_processed",
                        mapOf(
                            "action" to (trigger?.name ?: action.name).lowercase(),
                            "count" to processed.size,
                        ),
                    )
            }
        }
    }

    operation?.let { action ->
        if (action == QueueOperation.SNOOZE) {
            SnoozeConversationDialog(
                "${targets.size} conversation(s)",
                dismiss = { operation = null },
                quota = targets.all { byId[it.chatId]?.awaitingQuota() == true },
            ) { until, trigger ->
                process(action, until, trigger)
            }
        } else
            AlertDialog(
                onDismissRequest = { operation = null },
                title = { Text(action.label) },
                text = { Text("${targets.size} conversation(s) · ${targets.first().title}") },
                confirmButton = { Button(onClick = { process(action) }) { Text("Confirmer") } },
                dismissButton = { TextButton(onClick = { operation = null }) { Text("Annuler") } },
            )
    }

    Column(Modifier.fillMaxSize().imePadding()) {
        Row(
            Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            QueueSection.entries.forEach { value ->
                SignalChip(value.label, value == section) { if (!busy) section = value }
            }
            SearchChoices(
                "Priorité",
                sort.name.takeUnless { sort == QueueSort.PRIORITY },
                QueueSort.entries.drop(1).map { it.name to it.label },
            ) {
                if (!busy) sort = it?.let(QueueSort::valueOf) ?: QueueSort.PRIORITY
            }
        }
        Row(
            Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TextButton(enabled = !busy && rows.isNotEmpty(), onClick = { advance(checkedKeys) }) {
                Text(if (checked.isEmpty()) "Sélectionner la première" else "Suivante")
            }
            if (checked.isEmpty()) {
                TextButton(
                    enabled = !busy && rows.isNotEmpty(),
                    onClick = { selected = rows.take(200).associateBy { it.key } },
                ) {
                    Text(
                        if (rows.size > 200) "Sélectionner les 200 premières"
                        else "Tout sélectionner"
                    )
                }
                TextButton(
                    enabled = !busy,
                    onClick = {
                        refresh++
                        groups.submit()
                    },
                ) {
                    Text("Actualiser")
                }
            } else {
                TextButton(enabled = !busy, onClick = { selected = emptyMap() }) {
                    Text("Désélectionner (${checked.size})")
                }
                QueueOperation.entries.forEach { action ->
                    val enabled =
                        when (action) {
                            QueueOperation.READ -> checked.all { it.readable }
                            QueueOperation.SNOOZE -> checked.all { it.snoozeAt > 0 }
                            QueueOperation.RESTORE ->
                                checked.all { it.kind == FeedKind.SNOOZED && it.wakeAt != null }
                        }
                    if (enabled)
                        TextButton(
                            enabled = !busy,
                            onClick = {
                                targets = checked
                                operation = action
                            },
                        ) {
                            Text(action.label)
                        }
                }
                val ids = checked.mapNotNull { it.chatId }
                if (groups.list.isNotEmpty() && !busy && !groups.pending)
                    SearchChoices(
                        "Ajouter au groupe",
                        null,
                        groups.list.map { it.id to it.name },
                    ) { id ->
                        if (id != null)
                            changeMembership(OrganizationAction.E(groupId = id, chatIds = ids))
                    }
                filters.group?.let { id ->
                    TextButton(
                        enabled = !busy && !groups.pending,
                        onClick = {
                            changeMembership(OrganizationAction.F(groupId = id, chatIds = ids))
                        },
                    ) {
                        Text("Retirer du groupe")
                    }
                }
            }
        }
        if (busy)
            AlertDialog(
                onDismissRequest = {},
                properties =
                    DialogProperties(dismissOnBackPress = false, dismissOnClickOutside = false),
                title = { Text("Mise à jour de la sélection…") },
                text = { LinearProgressIndicator(Modifier.fillMaxWidth()) },
                confirmButton = {},
            )
        failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (groups.error)
            TextButton(onClick = { groups.submit() }) { Text("Groupes indisponibles · Réessayer") }
        if (rows.isEmpty())
            Text("Aucune conversation dans cette sélection.", Modifier.padding(16.dp))
        LazyColumn(state = list, modifier = Modifier.testTag("conversation-queue")) {
            items(rows, key = { it.key }) { row ->
                val chat = byId[row.chatId] ?: return@items
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val chosen = row.key in selected
                    Checkbox(
                        checked = chosen,
                        onCheckedChange = {
                            selected = if (it) selected + (row.key to row) else selected - row.key
                        },
                        enabled = !busy && (chosen || selected.size < 200),
                        modifier =
                            Modifier.semantics { contentDescription = "Sélectionner ${row.title}" },
                    )
                    Surface(
                        onClick = { openChat(chat.id) },
                        color =
                            if (chosen) MaterialTheme.colorScheme.secondaryContainer
                            else MaterialTheme.colorScheme.background,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(Modifier.padding(10.dp)) {
                            Text(
                                row.title,
                                style = MaterialTheme.typography.titleSmall,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                listOfNotNull(
                                        row.agent,
                                        row.project,
                                        row.statusLabel,
                                        shortStamp(row.stamp),
                                    )
                                    .joinToString(" · "),
                                style = MaterialTheme.typography.bodySmall,
                            )
                            row.wakeAt
                                ?.takeIf { row.kind == FeedKind.SNOOZED }
                                ?.let {
                                    Text(
                                        "${chat.snoozeTrigger.description()} · ${upcomingStamp(it)}",
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                }
                            row.preview?.let {
                                Text(it, maxLines = 3, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                }
            }
        }
    }
}
