package build.cairn.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewModelScope
import build.cairn.app.data.*
import build.cairn.contracts.TimelineContent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

/** How long a revalidation of a saved conversation may take before the reader is told. */
internal const val SLOW_UPDATE_MILLIS = 1000L

/** How long opening a conversation waits for the copy read ahead of it before streaming. */
internal const val READ_AHEAD_WAIT_MILLIS = 3000L

@Composable
fun rememberLive(
    vm: CairnViewModel,
    workspace: Workspace,
    path: String,
    streaming: Boolean = true,
    /**
     * Whether a saved conversation still matches what the server holds. Every saved copy shows at
     * once; an outdated one says it is updating until the stream completes it, as on the web.
     */
    current: (CachedHistory) -> Boolean = { true },
): LiveSnapshot {
    val owner = LocalLifecycleOwner.current
    val enabled = workspace.session.authenticated && !workspace.signingOut
    val api = if (enabled) vm.api else null
    var value by remember(path, api) { mutableStateOf(LiveSnapshot()) }
    var reconnectGeneration by remember(path, api) { mutableIntStateOf(0) }
    val session = remember(path, api) { LiveSession() }
    // Recheck the saved copy until the stream completes it. A Fil read can mark it outdated.
    var savedCopy by
        remember(path, api, streaming) {
            val previous = session.snapshot
            val detail = previous.state
            val history = previous.history
            val saved =
                if (detail != null && history != null)
                    CachedHistory(
                        previous.cursor,
                        history,
                        detail,
                        previous.events,
                        previous.entries,
                    )
                else null
            mutableStateOf(saved?.takeIf { streaming })
        }
    val parentScope = rememberCoroutineScope()
    val scope =
        remember(path, api) {
            CoroutineScope(parentScope.coroutineContext + Job(parentScope.coroutineContext[Job]))
        }
    DisposableEffect(scope) { onDispose { scope.cancel() } }
    val cacheWriter =
        remember(path, api) {
            api?.let {
                HistoryCacheWriter(
                    vm.historyCache,
                    vm.historyCache.key(it.cacheScope, it.csrf, path),
                    scope,
                )
            }
        }
    DisposableEffect(cacheWriter) { onDispose { cacheWriter?.close() } }
    val pages = remember(path, api) { OlderPages() }
    var loadingOlder by remember(path, api) { mutableStateOf(false) }
    var olderError by remember(path, api) { mutableStateOf<String?>(null) }

    LaunchedEffect(path, api, owner, streaming, reconnectGeneration) {
        if (enabled && api != null) {
            var cacheGeneration = vm.historyCache.generation
            val key = vm.historyCache.key(api.cacheScope, api.csrf, path)
            // A resumed session is already at least as recent as its cache.
            if (session.path != path)
                vm.historyCache.read(key)?.let {
                    session.restore(it, path, api.streamGeneration.get())
                    savedCopy = it.takeIf { streaming }
                    value = session.snapshot
                }
            // A conversation never saved opens on the copy read ahead of it: when its Fil row was
            // pressed, before the conversation started its stream.
            val chatId = Regex("^/chats/([^/]+)/stream$").matchEntire(path)?.groupValues?.get(1)
            if (session.path != path && chatId != null) {
                val ahead =
                    vm.pendingReadAhead(path)
                        ?: if (streaming) null
                        else vm.readAhead(java.net.URLDecoder.decode(chatId, "UTF-8"))
                // The selected conversation waits a moment for it, never longer than a stream
                // would.
                val copy =
                    if (ahead == null) null
                    else if (streaming)
                        kotlinx.coroutines.withTimeoutOrNull(READ_AHEAD_WAIT_MILLIS) {
                            ahead.copyOrNull()
                        }
                    else ahead.copyOrNull()
                copy?.let {
                    session.restore(it, path, api.streamGeneration.get())
                    savedCopy = it.takeIf { streaming }
                    value = session.snapshot
                }
            }
            val replay = session.snapshot
            try {
                owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                    try {
                        api.live(path = path, session = session, stopAfterPreview = !streaming)
                            .collect {
                                // The saved copy shows until the stream's own state replaces it.
                                // Observe revisions only from the live stream.
                                if (it !== replay && it.status == LIVE_STATUS)
                                    vm.acceptCacheRevision(it.state?.historyRevision)
                                cacheGeneration = vm.historyCache.generation
                                if (!it.catchingUp || it.httpStatus != null) {
                                    if (it.history != value.history || it.epoch != value.epoch)
                                        olderError = null
                                    // A conversation that leaves the list was deleted or is no
                                    // longer shared: its saved copy goes too, as on the web. The
                                    // cache lock never delays the list on screen, and leaving the
                                    // screen does not cancel the removal.
                                    val left =
                                        if (path == "/chats/stream")
                                            leftChatPaths(value.state?.chats, it.state?.chats)
                                        else emptyList()
                                    value = pages.display(it)
                                    if (left.isNotEmpty())
                                        vm.viewModelScope.launch {
                                            for (saved in left) vm.historyCache.forget(
                                                vm.historyCache.key(
                                                    api.cacheScope,
                                                    api.csrf,
                                                    saved,
                                                )
                                            )
                                        }
                                    // Only the server's own complete state replaces the copy, as
                                    // on the web; a reconnect keeps saying it is updating.
                                    if (it !== replay && it.status == LIVE_STATUS) savedCopy = null
                                }
                                if (it.httpStatus in listOf(401, 403, 404, 409)) {
                                    vm.historyCache.remove(key)
                                    value =
                                        LiveSnapshot(
                                            httpStatus = it.httpStatus,
                                            status = it.status,
                                            error = it.error,
                                        )
                                } else if (
                                    !it.catchingUp && it.state != null && it.history != null
                                ) {
                                    cacheWriter?.offer(
                                        CachedHistory(
                                            it.cursor,
                                            it.history,
                                            it.state,
                                            value.events,
                                            value.entries,
                                            oldest = value.oldest,
                                            hasOlder = value.hasOlder,
                                        ),
                                        expectedGeneration = cacheGeneration,
                                    )
                                }
                                if (it.httpStatus in listOf(401, 403, 404))
                                    vm.report(
                                        ApiException(
                                            checkNotNull(it.httpStatus),
                                            it.error ?: "Accès indisponible",
                                        )
                                    )
                            }
                    } finally {
                        withContext(NonCancellable) { cacheWriter?.flush() }
                    }
                }
            } finally {
                withContext(NonCancellable) { cacheWriter?.flush() }
            }
        }
    }
    // An outdated copy says it is updating, even when it came from an earlier live snapshot.
    val stale = savedCopy?.let { !current(it) } == true
    val visible =
        when {
            !stale -> value
            value.status == LIVE_STATUS -> value.copy(stale = true, status = UPDATING_STATUS)
            else -> value.copy(stale = true)
        }
    return visible.copy(
        replayRevision = visible.replayRevision + pages.historyRevision,
        loadingOlder = loadingOlder,
        olderError = olderError,
        loadOlder = {
            val requested = value
            val history = requested.history
            if (enabled && api != null && history != null && value.hasOlder && !loadingOlder) {
                loadingOlder = true
                olderError = null
                val before = requested.oldest
                val cacheGeneration = vm.historyCache.generation
                scope.launch {
                    var pageApplied = false
                    try {
                        val page =
                            api.get<HistoryPage>(
                                path.removeSuffix("/stream") +
                                    "/history?before=$before&history=${segment(history)}"
                            )

                        val large = api.readLargeTimeline(path, page.largeEntries.orEmpty())
                        val events = api.readLargeEvents(path, page.events)
                        val applied =
                            pages.apply(
                                page.copy(entries = page.entries + large, events = events),
                                value,
                                requested,
                            )
                        if (applied != null) {
                            value = applied
                            // Release paging in the same UI turn as insertion. Disk persistence
                            // must not leave the reader on the new rows while restoration waits.
                            pageApplied = true
                            loadingOlder = false
                            value.state?.let { detail ->
                                cacheWriter?.offer(
                                    CachedHistory(
                                        value.cursor,
                                        history,
                                        detail,
                                        value.events,
                                        value.entries,
                                        oldest = value.oldest,
                                        hasOlder = value.hasOlder,
                                    ),
                                    expectedGeneration = cacheGeneration,
                                )
                            }
                        }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        // A cache failure cannot undo an already applied server page.
                        if (!pageApplied) {
                            olderError = e.message ?: "Historique indisponible. Réessayez."
                            if (e is ApiException && e.status in setOf(401, 403, 404)) vm.report(e)
                        }
                    } finally {
                        // A later request may have started while this page was being cached.
                        if (!pageApplied) loadingOlder = false
                    }
                }
            }
        },
        followLatest = { session.followsLatest = it },
        reconnect = { reconnectGeneration++ },
        expandFolded = expand@{ folded, calls, generation ->
                val expanded = pages.expand(folded, calls, value) ?: return@expand false
                value = expanded
                val history = expanded.history
                val detail = expanded.state
                // Saved with the history like any page the reader loaded.
                if (history != null && detail != null)
                    cacheWriter?.offer(
                        CachedHistory(
                            expanded.cursor,
                            history,
                            detail,
                            expanded.events,
                            expanded.entries,
                            oldest = expanded.oldest,
                            hasOlder = expanded.hasOlder,
                        ),
                        expectedGeneration = generation,
                    )
                true
            },
    )
}

/**
 * Runs [action] as a finger lands, before the press becomes a tap, a long press or a scroll; the
 * gesture itself is left to the row. Android reads a conversation ahead of opening it this way,
 * where the web does on hover.
 */
internal fun Modifier.onPressDown(action: (() -> Unit)?): Modifier =
    if (action == null) this
    else
        pointerInput(action) {
            awaitEachGesture {
                awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                action()
            }
        }

/** Reads a conversation of the Fil ahead of opening it, when it has no saved copy. */
internal fun CairnViewModel.readAheadOnPress(chatId: String) {
    readAhead(chatId, press = true)
}

/**
 * Inverted infinite scroll: prepend older pages ahead of the reader, several screens before the
 * start, and let Compose keep the first visible row in place by its key. A scrolled history never
 * gets a requested position, so a drag or fling in progress is never interrupted.
 */
@Composable
internal fun TimelineRow(
    vm: CairnViewModel,
    entry: TimelineEntry,
    agent: String,
    rendering: MarkdownRendering? = null,
    /** While the agent works, its step in progress is shown by the working indicator instead. */
    hideRunning: Boolean = false,
    /** The run is still active, so its subagents may still report. */
    active: Boolean = false,
    /** The plan the agent still follows, if any. */
    livePlan: String? = null,
    /** Queues the implementation of this proposed plan, when it is the latest one. */
    implement: (() -> Unit)? = null,
    canImplement: Boolean = false,
    previousPublications: Set<String> = emptySet(),
    timelineKeys: TimelineKeys? = null,
    justDelivered: Boolean = false,
) {
    if (entry.files.isNotEmpty()) ArtifactStrip(vm, entry.files, previousPublications)
    else if (entry.agents.isNotEmpty()) SubagentTeam(entry.agents, active, identity = entry.key)
    else if (entry.message && entry.card != null)
        CompositionLocalProvider(LocalMarkdownRendering provides rendering) {
            val card = entry.card
            val via = (card.content as? TimelineContent.B)?.via
            MessageRow(
                vm,
                card.userMessage,
                card.messageText(),
                (card.content as? TimelineContent.A)?.attachments.orEmpty(),
                (card.content as? TimelineContent.A)?.sentAt ?: card.createdAt,
                if (via.isNullOrBlank()) agent else "$agent · via $via",
                planRequest = (card.content as? TimelineContent.A)?.plan == true,
                receivedBy = (card.content as? TimelineContent.A)?.receivedBy,
                itemId = (card.content as? TimelineContent.B)?.itemId.orEmpty(),
                delivered = true,
                justDelivered = justDelivered,
                streaming = (card.content as? TimelineContent.B)?.state == "running",
                firstEvent = card.position,
                lastEvent = card.source,
            )
        }
    else if (entry.proposal) ProposedPlanCard(entry.events.single(), implement, canImplement)
    else if (entry.wait != null) WaitCard(entry.wait)
    else if (entry.plan != null) PlanCard(entry.plan, live = active && livePlan == entry.key)
    else if (entry.planUpdate != null) PlanUpdateRow(entry.planUpdate)
    else if (entry.compaction != null) ContextCompactionRow(entry.compaction)
    else if (entry.diskNotice != null) DiskNoticeRow(entry.diskNotice)
    else if (entry.goal)
        ConversationDivider(GOAL_CONTINUES, "", CairnIcons.Target, "goal-continuation")
    else if (entry.expiration != null) EnvironmentExpirationRow(entry.expiration)
    else if (entry.notice)
        (entry.card?.content as? TimelineContent.C)?.let { ChatNotice(it.notice) }
    else {
        val cache = remember(entry.key) { ActivityPresentationCache() }
        val presentations =
            remember(
                entry.events,
                entry.sourceIds,
                entry.callStarts,
                entry.interruptedCalls,
                entry.notices,
                entry.card,
            ) {
                cache.present(entry)
            }
        AgentActions(entry.key, presentations, hideRunning, timelineKeys, active = active)
    }
}

/** Reuse unchanged command classifications within this row, dropping superseded snapshots. */
internal class ActivityPresentationCache {
    private var previous = mapOf<Long, Pair<ChatEvent, ActivityPresentation>>()

    fun present(entry: TimelineEntry): List<ActivityPresentation> {
        val next = mutableMapOf<Long, Pair<ChatEvent, ActivityPresentation>>()
        val events =
            entry.events.map { event ->
                entry.notices[event.id]?.let {
                    return@map presentNotice(it, event).copy(eventId = event.id)
                }
                val sources = entry.sourceIds[event.id].orEmpty()
                val start = entry.callStarts[event.id]
                val cached =
                    previous[event.id]?.takeIf {
                        it.first == event &&
                            it.second.sourceIds == sources &&
                            (start == null || it.second.startedAt == start)
                    }
                val current =
                    cached
                        ?: (event to
                            presentActivity(event, start)
                                .copy(
                                    eventId = sources.lastOrNull() ?: event.id,
                                    sourceIds = sources,
                                ))
                next[event.id] = current
                val action = current.second
                if (event.id in entry.interruptedCalls && action.isRunning())
                    action.copy(state = SubagentState.STOPPED.label)
                else action
            }
        previous = next

        val notice = (entry.card?.content as? TimelineContent.C)?.notice
        return if (notice == null) events else events + presentNotice(notice)
    }
}

// A witnessed delivery can happen while the conversation is still opening.
@Composable
internal fun deliveryProgress(justDelivered: Boolean): Float {
    val animate = remember { justDelivered }
    if (!animate || !motionAllowed()) return 1f

    val fade = remember { Animatable(0f) }
    LaunchedEffect(fade) { fade.animateTo(1f, tween(DELIVERY_MS)) }
    return fade.value
}

/** A person's message or the agent's reply, from its timeline card. */
@Composable
fun MessageRow(
    vm: CairnViewModel,
    user: Boolean,
    content: String,
    attachments: List<ChatAttachment>,
    createdAt: Long,
    agent: String = "Cairn",
    planRequest: Boolean = false,
    itemId: String = "",
    firstEvent: Long = 0,
    lastEvent: Long = firstEvent,
    receivedBy: String? = null,
    delivered: Boolean = false,
    pendingLabel: String? = null,
    justDelivered: Boolean = false,
    streaming: Boolean = false,
) {
    run {
        val time =
            java.text
                .SimpleDateFormat(
                    "HH:mm",
                    androidx.compose.ui.platform.LocalConfiguration.current.locales[0],
                )
                .format(java.util.Date(createdAt))
        val caption =
            listOfNotNull("Plan".takeIf { planRequest }, receivedBy?.let { "Reçu par $it" }, time)
                .joinToString(" · ")
        BoxWithConstraints(
            Modifier.fillMaxWidth(),
            contentAlignment = if (user) Alignment.CenterEnd else Alignment.CenterStart,
        ) {
            // Like the web and other chat apps, a message's files stand above its bubble.
            Column(
                if (user) Modifier.widthIn(max = maxWidth * 0.9f) else Modifier.fillMaxWidth(),
                horizontalAlignment = Alignment.End,
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (attachments.isNotEmpty()) MessageAttachments(vm, attachments)
                val progress =
                    if (pendingLabel != null) 0f else deliveryProgress(justDelivered && user)
                if (!user || content.isNotBlank() || attachments.isEmpty()) {
                    val shape = RoundedCornerShape(20.dp, 20.dp, 5.dp, 20.dp)
                    val colors = MaterialTheme.colorScheme
                    val edge = colors.primary.copy(alpha = 0.7f * (1f - progress))
                    Surface(
                        color =
                            if (user) lerp(colors.surface, colors.primaryContainer, progress)
                            else Color.Transparent,
                        shape = shape,
                        modifier =
                            when {
                                !user -> Modifier.fillMaxWidth()
                                progress >= 1f -> Modifier
                                else ->
                                    Modifier.drawWithCache {
                                        val outline =
                                            shape.createOutline(size, layoutDirection, this)
                                        val stroke =
                                            Stroke(
                                                1.5.dp.toPx(),
                                                pathEffect =
                                                    PathEffect.dashPathEffect(
                                                        floatArrayOf(5.dp.toPx(), 4.dp.toPx())
                                                    ),
                                            )
                                        onDrawWithContent {
                                            drawContent()
                                            drawOutline(outline, edge, style = stroke)
                                        }
                                    }
                            },
                    ) {
                        Column(
                            Modifier.padding(
                                horizontal = if (user) 16.dp else 0.dp,
                                vertical = if (user) 12.dp else 8.dp,
                            ),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            val side = if (user) null else LocalSideQuestions.current
                            if (!user)
                                Row(
                                    Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Box(
                                        Modifier.size(24.dp)
                                            .background(
                                                MaterialTheme.colorScheme.primaryContainer,
                                                RoundedCornerShape(8.dp),
                                            )
                                            .clearAndSetSemantics {},
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Text(
                                            initial(agent),
                                            style = MaterialTheme.typography.labelMedium,
                                            color = MaterialTheme.colorScheme.primary,
                                            fontWeight = FontWeight.Bold,
                                        )
                                    }
                                    Text(
                                        agent,
                                        Modifier.weight(1f, fill = false),
                                        style = MaterialTheme.typography.labelLarge,
                                        fontWeight = FontWeight.SemiBold,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        color = MaterialTheme.colorScheme.onSurface,
                                    )
                                    val prefix = "event:$itemId:"
                                    val asked =
                                        (side?.counts?.get("item:$itemId") ?: 0) +
                                            side?.counts.orEmpty().entries.sumOf { (key, count) ->
                                                val id =
                                                    key.removePrefix(prefix)
                                                        .takeIf { key.startsWith(prefix) }
                                                        ?.toLongOrNull()
                                                if (id != null && id in firstEvent..lastEvent) count
                                                else 0
                                            }
                                    // The question count comes and goes with the reply's questions;
                                    // it never changes the line's height, so the history does not
                                    // move.
                                    if (side != null && itemId.isNotEmpty() && asked > 0)
                                        Box(Modifier.withoutLineHeight()) {
                                            val label =
                                                if (asked == 1)
                                                    "Voir 1 question à côté sur cette réponse"
                                                else
                                                    "Voir $asked questions à côté sur cette réponse"
                                            TextButton(
                                                onClick = {
                                                    side.show(itemId, firstEvent, lastEvent)
                                                },
                                                modifier =
                                                    Modifier.semantics {
                                                        contentDescription = label
                                                    },
                                                contentPadding = PaddingValues(horizontal = 8.dp),
                                            ) {
                                                Icon(
                                                    CairnIcons.SideQuestion,
                                                    null,
                                                    Modifier.size(14.dp),
                                                )
                                                Spacer(Modifier.width(4.dp))
                                                Text(
                                                    "$asked",
                                                    style = MaterialTheme.typography.labelSmall,
                                                )
                                            }
                                        }
                                    Text(
                                        time,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                            if (user)
                                androidx.compose.foundation.text.selection.SelectionContainer(
                                    Modifier.align(Alignment.End)
                                ) {
                                    Text(
                                        highlightSkills(
                                            content,
                                            LocalSkillNames.current,
                                            skillMentionStyle(),
                                        ),
                                        style = MaterialTheme.typography.bodyLarge,
                                        color = colors.onPrimaryContainer,
                                    )
                                }
                            else
                                CompositionLocalProvider(
                                    LocalSideQuestionAsk provides
                                        side
                                            ?.takeIf { it.canAsk && itemId.isNotEmpty() }
                                            ?.let { actions ->
                                                { quote -> actions.ask(itemId, quote, firstEvent) }
                                            }
                                ) {
                                    Markdown(content, streaming, reply = true)
                                }
                            if (user)
                                MessageCaption(
                                    caption,
                                    planRequest,
                                    delivered,
                                    pendingLabel,
                                    progress,
                                    Modifier.align(Alignment.End),
                                )
                        }
                    }
                } else MessageCaption(caption, planRequest, delivered, pendingLabel, progress)
            }
        }
    }
}

@Composable
private fun MessageCaption(
    caption: String,
    planRequest: Boolean,
    delivered: Boolean,
    pendingLabel: String?,
    progress: Float,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier,
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (pendingLabel != null) {
            val rotation =
                if (motionAllowed()) {
                    rememberInfiniteTransition(label = "Pending message")
                        .animateFloat(
                            0f,
                            360f,
                            infiniteRepeatable(tween(3000)),
                            label = "Clock",
                        )
                } else null
            Icon(
                CairnIcons.Clock,
                null,
                Modifier.size(15.dp).graphicsLayer { rotationZ = rotation?.value ?: 0f },
                tint = MaterialTheme.colorScheme.primary,
            )
            Text(
                pendingLabel,
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.primary,
            )
        }
        Text(
            caption,
            if (pendingLabel == null) Modifier.weight(1f, fill = false) else Modifier,
            style = MaterialTheme.typography.labelSmall,
            color =
                if (planRequest) MaterialTheme.colorScheme.primary
                else MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (delivered)
            Icon(
                CairnIcons.CheckCheck,
                "Message remis",
                Modifier.size(15.dp).graphicsLayer { alpha = progress },
                tint = MaterialTheme.colorScheme.primary,
            )
    }
}

internal suspend fun restoreHistoryPosition(
    list: LazyListState,
    saved: ReadingPosition,
    rendering: MarkdownRendering?,
) {
    snapshotFlow { list.layoutInfo.totalItemsCount }.first { it > 0 }
    val index = saved.index.coerceIn(0, list.layoutInfo.totalItemsCount - 1)
    list.scrollToItem(index, saved.offset.coerceAtLeast(0))
    rendering?.awaitLayout()
    list.scrollToItem(index, saved.offset.coerceAtLeast(0))
}
