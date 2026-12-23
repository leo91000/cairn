@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.content.contentReceiver
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.maxLength
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import androidx.lifecycle.withResumed
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.ChatInput
import build.cairn.contracts.ChatMessageInput
import build.cairn.contracts.ChatMessageReference
import build.cairn.contracts.CreateChatInput
import build.cairn.contracts.EditChatMessage
import build.cairn.contracts.EditChatMessageInput
import build.cairn.contracts.ForkChatInput
import build.cairn.contracts.PlanApproval
import build.cairn.contracts.RenameChatInput
import build.cairn.contracts.ResolveChatDeliveryInput
import build.cairn.contracts.ResumeChatInput
import build.cairn.contracts.ResumeChatWaitInput
import build.cairn.contracts.ResumeExecutionSelection
import build.cairn.contracts.SendChatMessageInput
import build.cairn.contracts.SetChatPausedInput
import build.cairn.contracts.compactChat
import build.cairn.contracts.createChat
import build.cairn.contracts.deleteChatArtifacts
import build.cairn.contracts.deleteChatMessage
import build.cairn.contracts.editChatMessage
import build.cairn.contracts.forkChat
import build.cairn.contracts.getChat
import build.cairn.contracts.renameChat
import build.cairn.contracts.resolveChatDelivery
import build.cairn.contracts.resumeChat
import build.cairn.contracts.resumeChatWait
import build.cairn.contracts.sendChatMessage
import build.cairn.contracts.setChatPaused
import build.cairn.contracts.stopChat
import java.io.File
import java.io.IOException
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

@Composable
fun ChatsScreen(vm: CairnViewModel, state: Workspace, open: (String) -> Unit, create: () -> Unit) {
    val live = rememberLive(vm, state, "/chats/stream")
    ConversationList(
        live.state?.chats.orEmpty(),
        null,
        live.state == null,
        live.error,
        open,
        create,
        vm,
    )
}

internal fun savedIsCurrent(saved: CachedHistory, chats: List<Chat>?): Boolean {
    val chat = saved.state.chat ?: return true
    if (chats.isNullOrEmpty()) return true
    val known = chats.find { it.id == chat.id } ?: return false
    val execution = saved.state.execution
    return known.status == (execution?.status ?: "idle") &&
        known.status !in listOf("queued", "running") &&
        known.finishedAt == execution?.finishedAt &&
        known.updatedAt <= chat.updatedAt
}

internal fun chatDeletionConfirmed(chat: Chat?, live: LiveSnapshot): Boolean =
    chat?.lifecycle in listOf("deleted", "purging") ||
        (live.httpStatus == 404 && live.error == "Chat not found")

@Composable
internal fun ChatPage(
    vm: CairnViewModel,
    state: Workspace,
    id: String?,
    conversations: LiveSnapshot,
    initialAgent: String = MAIN_AGENT_ID,
    initialProject: String = "",
    /** Nobody chose [initialAgent]: the project decides once the lists are loaded. */
    proposeAgent: Boolean = false,
    composerFocusRequest: Int = 0,
    openChat: (String) -> Unit,
    back: () -> Unit = {},
    create: () -> Unit = back,
    /** Closes a new conversation, back to the page it unfolded from. */
    leave: () -> Unit = back,
    openConnections: () -> Unit = {},
    openSettings: () -> Unit = {},
    openRules: () -> Unit = {},
    draftKey: String = checkNotNull(id),
    /** Identifies a new conversation page as the writer of its draft. */
    page: String = "",
    openDraft: (String) -> Unit = {},
) {
    // A new conversation uses the Fil stream until it receives an id. Keep the
    // stream, reading position and activity reader on the same path for this page.
    val savedPath = remember(id) { id?.let(::savedChatPath) }
    val live =
        if (savedPath == null) conversations
        else
            rememberLive(
                vm,
                state,
                savedPath,
                streaming = true,
                current = { savedIsCurrent(it, conversations.state?.chats) },
            )
    val chat = live.state?.chat?.takeIf { it.id == id }
    // If the stream wins the race against the POST, recheck after acknowledgement.
    var acceptedMessage by remember(id) { mutableStateOf("") }
    val synced = live.synced && !live.catchingUp
    LaunchedEffect(synced, chat?.execution, acceptedMessage) {
        if (synced) chat?.execution?.let { Analytics.client.observeTurn(it) }
    }
    val savedResumeExecution = chat?.execution
    val savedResumeAgent = savedResumeExecution?.snapshot?.agent
    val savedResumeTurnId = savedResumeExecution?.chatExecution?.messageId
    val resumeReasoningContext =
        listOf(
                id,
                chat?.id,
                savedResumeTurnId,
                savedResumeAgent?.id,
                savedResumeAgent?.provider,
                savedResumeAgent?.model,
                savedResumeAgent?.reasoning,
                savedResumeAgent?.speed,
            )
            .joinToString("\u0000") { value ->
                val normalized = value.orEmpty()
                "${normalized.length}:$normalized"
            }
    ReadWhileOpen(
        vm,
        chat
            ?.takeIf { live.synced && !live.catchingUp }
            ?.let { it.readAt ?: it.execution?.finishedAt }
            ?.let { "chat:${chat.id}" to it },
    )
    val savedDraft = remember(draftKey) { vm.chatDrafts[draftKey] ?: ChatDraft() }
    val savedTarget = savedDraft.target?.takeIf { id == null && savedDraft.kept }
    var createdId by
        rememberSaveable(id) { mutableStateOf(savedDraft.created.takeIf { savedTarget != null }) }
    var agent by rememberSaveable(id) { mutableStateOf(savedTarget?.agent ?: initialAgent) }
    var project by rememberSaveable(id) { mutableStateOf(savedTarget?.project ?: initialProject) }
    var agentProposed by
        rememberSaveable(id) {
            mutableStateOf(if (savedTarget == null) proposeAgent else savedDraft.agentProposed)
        }
    // The member's agents may load after the new conversation opened, and a kept message may be
    // meant for an agent deleted since.
    LaunchedEffect(state.usableAgents, state.agents, id) {
        val deleted = state.agents.isNotEmpty() && state.agents.none { it.id == agent }
        if (id == null && (deleted || !canUseAgent(state.usableAgents, agent))) {
            agent = proposedAgent(state, project)
            // The conversation already created belongs to the agent that is gone.
            createdId = null
        }
    }
    // The server refuses a project the chosen agent may not use.
    LaunchedEffect(state.agents, state.knownProjects, agent, id) {
        if (id == null && state.agents.any { it.id == agent } && state.knownProjects != null) {
            val refused =
                allowedProject(state.agents, state.knownProjects, agent, project) != project
            // A conversation already created keeps its agent.
            if (agentProposed && refused && createdId == null) agent = proposedAgent(state, project)
            agentProposed = false
            project = allowedProject(state.agents, state.knownProjects, agent, project)
        }
    }
    // Keeps the caret and IME composition; `draft` reads its text live.
    val composer =
        rememberSaveable(id, saver = TextFieldState.Saver) {
            TextFieldState(savedDraft.text, TextRange(savedDraft.text.length))
        }
    val draft by remember(composer) { derivedStateOf { composer.text.toString() } }
    var dismissedMention by remember(id) { mutableStateOf<Int?>(null) }
    var provider by rememberSaveable(id) { mutableStateOf(savedDraft.provider) }
    var model by rememberSaveable(id) { mutableStateOf(savedDraft.model) }
    var reasoning by rememberSaveable(id) { mutableStateOf(savedDraft.reasoning) }
    var planning by rememberSaveable(id) { mutableStateOf(savedDraft.plan) }
    var speed by rememberSaveable(id) { mutableStateOf(savedDraft.speed) }
    var reasoningIntentKind by
        rememberSaveable(id, resumeReasoningContext) { mutableStateOf("untouched") }
    var reasoningIntentValue by rememberSaveable(id, resumeReasoningContext) { mutableStateOf("") }
    fun setResumeReasoningIntent(intent: ResumeReasoningIntent) {
        when (intent) {
            is ResumeReasoningIntent.Effort -> {
                reasoningIntentKind = "effort"
                reasoningIntentValue = intent.value
            }
            ResumeReasoningIntent.ModelDefault -> {
                reasoningIntentKind = "model-default"
                reasoningIntentValue = ""
            }
            ResumeReasoningIntent.Untouched -> {
                reasoningIntentKind = "untouched"
                reasoningIntentValue = ""
            }
        }
    }
    val currentResumeReasoningIntent =
        when (reasoningIntentKind) {
            "model-default" -> ResumeReasoningIntent.ModelDefault
            "effort" -> ResumeReasoningIntent.Effort(reasoningIntentValue)
            else -> ResumeReasoningIntent.Untouched
        }
    var attachments by rememberForm(savedDraft.attachments)
    // Per-file states of the composer: refused before upload, uploading, or failed to upload.
    var rejected by rememberForm(savedDraft.rejected)
    val uploadProgress = remember(id) { mutableStateMapOf<String, Float>() }
    val uploadErrors = remember(id) { mutableStateMapOf<String, String>() }
    var attaching by rememberSaveable(id) { mutableStateOf(false) }
    var editing by rememberSaveable(id) { mutableStateOf(savedDraft.editing) }
    var submissionId by rememberSaveable(id) { mutableStateOf(savedDraft.submissionId) }
    var submissionKey by rememberSaveable(id) { mutableStateOf(savedDraft.submissionKey) }
    var follow by rememberSaveable(id) { mutableStateOf(true) }
    var showLive by rememberSaveable(id) { mutableStateOf(false) }
    var panelOpen by rememberSaveable(id) { mutableStateOf(false) }
    fun openPanel() {
        Analytics.track("conversation_panel_opened")
        panelOpen = true
    }
    var gallery by rememberSaveable(id) { mutableStateOf(false) }
    var queueExpanded by rememberSaveable(id) { mutableStateOf(false) }
    var compacting by remember(id) { mutableStateOf(false) }
    var sharing by remember(id) { mutableStateOf(false) }
    var point by remember(id) { mutableStateOf<Long?>(null) }
    var forking by remember(id) { mutableStateOf(false) }
    var renaming by remember(id) { mutableStateOf(false) }
    var unconfirmedExpanded by rememberSaveable(id) { mutableStateOf(false) }
    var choosing by rememberSaveable(id) { mutableStateOf(false) }
    var navigationPull by remember(id) { mutableStateOf<NavigationPull?>(null) }
    fun openNavigation() {
        Analytics.track("conversation_drawer_opened")
        choosing = true
    }
    var details by rememberSaveable(id) { mutableStateOf(false) }
    var connection by rememberSaveable(id) { mutableStateOf(false) }
    // A conversation opened on the message just sent has nothing to show while it connects.
    val firstMessage =
        remember(id) {
            id?.let { vm.firstMessages[it] }
                ?.takeIf { System.currentTimeMillis() - it.openedAt < FIRST_MESSAGE_HANDOFF_MS }
        }
    var outgoing by remember(id) { mutableStateOf(firstMessage?.message) }
    val handedOff = firstMessage != null
    // A new conversation's first message rises from the composer to the top, where the reply is
    // written, while the introduction gives way; the conversation then opens at the same place.
    val launching = id == null && outgoing != null
    val rise = remember(id) { Animatable(0f) }
    // A later message flies from the composer to its place in the conversation.
    // Navigation already displays the saved page and collects its stream at STARTED.
    // Keep the preview baseline when the enter transition finishes at RESUMED.
    val chatLifecycle = LocalLifecycleOwner.current.lifecycle.currentStateAsState().value
    val visible = chatLifecycle.isAtLeast(Lifecycle.State.STARTED)
    val shown = chatLifecycle.isAtLeast(Lifecycle.State.RESUMED)
    val isLive =
        rememberLiveMoments(id, shown, live.synced && !live.catchingUp, live.replayRevision)
    val arrivalClock = LocalArrivalClock.current
    val sendFlights = remember(id) { SendFlights(arrivalClock) }
    LaunchedEffect(launching) {
        if (launching) {
            rise.snapTo(1f)
            rise.animateTo(0f, tween(520, easing = FastOutSlowInEasing))
        } else rise.snapTo(0f)
    }
    val draftScope = remember { vm.draftScope }
    fun persistDraft() {
        val writer = vm.chatDrafts[draftKey]?.page
        val replaced = id == null && writer != null && writer != page
        if (!replaced && vm.canSaveChatDraft(draftKey, draftScope)) {
            val previous = vm.chatDrafts[draftKey]
            val next =
                ChatDraft(
                    draft,
                    model,
                    reasoning,
                    attachments,
                    editing,
                    submissionId,
                    submissionKey,
                    provider,
                    rejected,
                    planning,
                    speed,
                    ConversationTarget(agent, project).takeIf { id == null },
                    page.takeIf { id == null },
                    createdId.takeIf { id == null },
                    agentProposed && id == null,
                )
            // The last draft written comes last, so its place picks it up again.
            if (previous?.text != next.text || previous.target != next.target)
                vm.chatDrafts.remove(draftKey)
            vm.chatDrafts[draftKey] = next
        }
    }
    SideEffect {
        if (id != null && chatDeletionConfirmed(chat, live)) vm.discardDeletedChatDraft(id)
        persistDraft()
    }
    val open = remember { AtomicBoolean(true) }
    DisposableEffect(draftKey) {
        open.set(true)
        onDispose {
            open.set(false)
            persistDraft()
        }
    }
    LaunchedEffect(chat?.messages, chat?.resolvedDeliveryIds, live.entries) {
        outgoing = optimisticMessage(outgoing, chat, live.entries)
    }
    val timelineKeys = remember(id) { TimelineKeys() }
    // A turn whose message went back to the composer is over: sending it again is the way on.
    val returnedTurn = chat?.turnReturned == true
    val quota =
        remember(chat?.execution, live.entries, returnedTurn) {
            if (returnedTurn) null else chatQuota(chat?.execution, live.entries)
        }
    // A failed or interrupted turn never resumes its wakeup, even when the record lingers.
    val pendingWakeup = liveWakeup(chat)
    val history =
        remember(
            live.events,
            live.entries,
            live.state?.artifacts,
            pendingWakeup?.id,
            pendingWakeup?.observation,
            chat?.environmentExpired,
            chat?.environmentExpiredAt,
            live.hasOlder,
        ) {
            deliveryTimeline(
                timelineKeys.stabilize(
                    live.history,
                    timelineEntries(
                        live.events,
                        chat = true,
                        pendingWakeup = pendingWakeup,
                        cards = live.entries,
                        environmentExpired = chat?.environmentExpired == true,
                        environmentExpiredAt = chat?.environmentExpiredAt,
                        hasOlder = live.hasOlder,
                    ),
                ),
                live.state?.artifacts.orEmpty(),
            )
        }
    val chats = conversations.state?.chats
    // A member without access to the conversation's agent follows it without directing it.
    val readOnly = chat != null && !canDirectChat(state.usableAgents, chat, chats.orEmpty())

    val canFork =
        chat != null && chat.lifecycle == "active" && canUseAgent(state.usableAgents, chat.agentId)

    LaunchedEffect(readOnly) {
        if (readOnly) compacting = false
    }

    // A member the owner has not yet given any agent cannot start a conversation.
    val noAgent = id == null && state.usableAgents?.isEmpty() == true
    val composerEnabled = !state.busy && !readOnly && !noAgent
    val composerFocus = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    var writing by rememberSaveable(id) { mutableStateOf(false) }
    var choosingTarget by rememberSaveable(id) { mutableStateOf(false) }
    var focusedComposerRequest by rememberSaveable(id) { mutableIntStateOf(-1) }
    val timeline = remember(history, chats) { history.followingDelegations(chats) }
    // Approval uses the latest durable source, not the row chosen for reading.
    val implementable =
        remember(timeline, live.events, live.entries) {
            val sourceId = proposedPlanApproval(live.events, live.entries)
            timeline.lastOrNull { sourceId != null && it.proposalSourceId == sourceId }?.key
        }
    var asking by remember { mutableStateOf<ChatQuestion?>(null) }
    val side = remember(id) { SideQuestionState() }
    LaunchedEffect(
        side,
        chat?.sideQuestions,
        side.open,
        side.focus,
        side.focusEventId,
        side.focusLastEventId,
        live.entries,
    ) {
        side.follow(live.entries)
        chat?.let { side.observe(it.sideQuestions) }
    }
    val sideCounts =
        remember(chat?.sideQuestions) {
            chat
                ?.sideQuestions
                .orEmpty()
                .filter { it.itemId.isNotEmpty() }
                .groupingBy {
                    if (it.replyEventId.isNotEmpty()) "event:${it.itemId}:${it.replyEventId}"
                    else "item:${it.itemId}"
                }
                .eachCount()
        }
    val sideActions =
        remember(side, sideCounts, chat?.canAskSideQuestion, readOnly) {
            SideQuestionActions(
                canAsk = !readOnly && chat?.canAskSideQuestion == true,
                counts = sideCounts,
                ask = side::ask,
                show = side::show,
            )
        }
    val sideScope = rememberCoroutineScope()
    val inputMode = LocalInputModeManager.current
    var stopping by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf<ChatMessage?>(null) }
    val listState = rememberLazyListState()
    val rendering = remember(id) { MarkdownRendering() }
    val positionReady =
        rememberHistoryPosition(
            vm,
            state,
            savedPath ?: "/chats/stream",
            live,
            listState,
            !gallery,
            follow,
            rendering,
        ) {
            follow = it
        }
    val loadOlder = rememberHistoryPaging(live, listState, positionReady && !gallery)
    val active = chat?.execution?.active == true
    val diskWait = chat?.execution?.diskAdmissionWait()
    val running = chat?.execution?.status == "running" && quota == null && diskWait == null
    val waitingTasks =
        remember(live.entries, running) {
            if (running) backgroundWait(live.entries) else null
        }
    // A subagent's full activity opens above the conversation panel.
    var openedSubagent by rememberSaveable(id) { mutableStateOf<String?>(null) }
    val subagentTeams = remember(timeline) { subagentTeams(timeline) }
    // A delegated task is a conversation of its own: open it rather than a sheet.
    val openSubagent =
        remember(subagentTeams) {
            { agent: String ->
                val delegation = subagentTeams.flatten().find { it.id == agent }?.delegation
                if (delegation != null) {
                    panelOpen = false
                    openChat(delegation.chatId)
                } else openedSubagent = agent
            }
        }
    val currentSubagents = remember(timeline) { currentSubagents(timeline) }
    val subagentBar =
        panelOpen && currentSubagents.any { it.state(active) == SubagentState.RUNNING }
    // The plan of the current request stays in sight above the composer while the agent follows
    // it; only its latest card is live.
    val following = running && !chat.exclusiveSuspended
    val requestPlan =
        remember(timeline, following) { if (following) currentPlan(timeline) else null }
    val livePlan =
        remember(timeline, requestPlan) {
            if (requestPlan == null) null else timeline.lastOrNull { it.plan != null }?.key
        }
    val delivery =
        chatDelivery(
            chat,
            live.entries,
            outgoing,
            foregroundSubagent =
                currentSubagents.any {
                    !it.background &&
                        it.delegation == null &&
                        it.state(active) == SubagentState.RUNNING
                },
        )
    // From the moment a message leaves, the agent is thinking about it, however its engine starts.
    val awaiting =
        quota == null &&
            chat?.exclusiveSuspended != true &&
            delivery.sending.any { !it.held && it.label.isEmpty() }
    val awaitingSince =
        if (awaiting) delivery.sending.first { !it.held && it.label.isEmpty() }.message.createdAt
        else null
    val queuedToStart =
        chat?.execution?.status == "queued" && chatWaitNotice(chat.execution) == null
    val working =
        remember(
            live.events,
            live.entries,
            running,
            awaitingSince,
            queuedToStart,
            waitingTasks,
            currentSubagents,
            chat?.agentName,
            agent,
            chat?.execution?.startedAt,
        ) {
            if (!running && awaitingSince == null) null
            else
                waitingTasks
                    ?.takeIf { awaitingSince == null }
                    ?.let {
                        waitingStep(it)
                            .copy(subagents = waitingForSubagents(it.taskIds, currentSubagents))
                    }
                    ?: workingStep(
                        live.events,
                        chat?.agentName ?: state.agents.find { it.id == agent }?.name.orEmpty(),
                        chat?.execution?.startedAt,
                        live.entries,
                        awaitingSince,
                        queuedToStart,
                    )
        }
    val sideChat = chat?.let { if (readOnly) it.copy(canAskSideQuestion = false) else it }
    val sideStatus = sideChat?.takeIf(::hasSideQuestionAction)?.let { SideQuestionStatus(it, side) }
    // The reply being written is the agent's sign of life: the indicator steps aside meanwhile.
    val streaming = isStreamingReply(timeline, active, delivery.sending.isNotEmpty())
    // Count only additions at the live end. Older history can arrive during a pause.
    val baseline =
        remember(id, follow, live.epoch) { if (follow) null else live.entries.lastOrNull() }
    val unseenLines =
        remember(live.entries, baseline) {
            if (baseline == null) 0
            else
                live.entries
                    .asReversed()
                    .takeWhile { it.position >= baseline.position }
                    .sumOf { card ->
                        val text =
                            (card.content as? build.cairn.contracts.TimelineContent.B)
                                ?.takeUnless { it.echo == true }
                                ?.text
                                .orEmpty()
                        val before =
                            if (card.id == baseline.id)
                                (baseline.content as? build.cairn.contracts.TimelineContent.B)
                                    ?.text
                                    .orEmpty()
                            else ""
                        (text.lineSequence().count { it.isNotBlank() } -
                                before.lineSequence().count { it.isNotBlank() })
                            .coerceAtLeast(0)
                    }
        }
    val wantsWorkingIndicator =
        chat?.exclusiveSuspended != true &&
            working != null &&
            (!live.catchingUp || handedOff) &&
            !streaming &&
            // The bar already shows the subagents it waits for.
            !(subagentBar && working.subagents)
    // After a reply streamed, the indicator returns only once the agent stays quiet for a moment,
    // so the end of a reply or a pause between two sentences never makes it blink.
    var showWorkingIndicator by remember(id) { mutableStateOf(wantsWorkingIndicator) }
    var streamedLately by remember(id) { mutableStateOf(false) }
    var quietWorking by remember(id) { mutableStateOf(false) }
    LaunchedEffect(streaming) {
        if (streaming) {
            streamedLately = true
            quietWorking = true
        } else {
            delay(1000)
            quietWorking = false
        }
    }
    LaunchedEffect(wantsWorkingIndicator) {
        if (!wantsWorkingIndicator) {
            showWorkingIndicator = false
            if (working == null) streamedLately = false
            return@LaunchedEffect
        }
        if (streamedLately) {
            delay(1000)
            streamedLately = false
        }
        showWorkingIndicator = true
    }
    // The indicator's row lives for the turn and for its closing animation after it.
    var workingRow by remember(id) { mutableStateOf(working != null) }
    LaunchedEffect(working != null) {
        if (working != null) workingRow = true
        else {
            delay(320)
            workingRow = false
        }
    }
    // The last step stays on screen while the indicator closes.
    val lastStep = remember(id) { arrayOfNulls<WorkingStep>(1) }
    if (working != null) lastStep[0] = working
    val shownStep = working ?: lastStep[0]
    val sideFocusFallback = remember(id) { FocusRequester() }
    val conversationError = conversationError(chat, readOnly)
    val error = conversationError?.takeUnless {
        quota != null && (isQuotaMessage(it) || it == quota.message)
    }
    val errorShown = remember(chat, live.entries) { failureShown(chat, live.entries) }
    var errorDismissed by
        remember(error, chat?.id, chat?.execution?.finishedAt) { mutableStateOf(false) }
    val selectedAgent = state.agents.find { it.id == (chat?.agentId ?: agent) }
    val currentProvider =
        chat?.execution?.snapshot?.agent?.provider ?: selectedAgent?.provider ?: "codex"
    val editedMessage = chat?.messages?.firstOrNull { it.id == editing }
    val editedProvider = editedMessage?.provider?.ifBlank { currentProvider }
    val chosenProvider = provider.ifBlank { currentProvider }
    val switchingProvider = chat?.execution != null && chosenProvider != currentProvider
    val conversationAssistant = chat?.execution?.snapshot?.agent
    val inheritConversation = chosenProvider == conversationAssistant?.provider
    val nativeDefaults = selectedAgent?.codingAgentDefaults?.get(chosenProvider)
    val inheritedAssistant =
        if (inheritConversation)
            chat?.nextSelection
                ?: conversationAssistant?.let {
                    build.cairn.contracts.CodingAgentPreferences(it.model, it.reasoning, it.speed)
                }
        else if (selectedAgent?.provider == chosenProvider) {
            build.cairn.contracts.CodingAgentPreferences(
                model = selectedAgent.model.ifBlank { nativeDefaults?.model.orEmpty() },
                reasoning = selectedAgent.reasoning.ifBlank { nativeDefaults?.reasoning.orEmpty() },
                speed = selectedAgent.speed.ifBlank { nativeDefaults?.speed.orEmpty() },
            )
        } else nativeDefaults
    val defaultModel = inheritedAssistant?.model.orEmpty()
    val defaultReasoning = inheritedAssistant?.reasoning.orEmpty()
    val defaultSpeed = inheritedAssistant?.speed.orEmpty()
    fun chooseProvider(value: String) {
        val saved = editedMessage?.takeIf { editedProvider == value }
        setResumeReasoningIntent(ResumeReasoningIntent.Untouched)
        provider = value
        model = saved?.model.orEmpty()
        reasoning = saved?.reasoning.orEmpty()
        speed = saved?.speed.orEmpty()
    }
    val planEnabled = live.state?.planTurnsEnabled == true
    // Editing an accepted queued Plan request preserves its existing boundary.
    val planAllowed =
        planEnabled ||
            chat?.messages.orEmpty().any {
                it.id == editing && it.plan == true && it.status == "queued"
            }
    val planAvailable = codingAgent(chosenProvider).planTurns
    // Availability blocks submission; it never removes the requested boundary.
    val planRequested = planning
    val planBlocked = planRequested && (!planAllowed || !planAvailable)
    // A plan request cannot join a turn that can already change files.
    val steerBlocked = planRequested && chat?.execution?.chatExecution?.plan != true
    val skillOptions =
        remember(state.skills, selectedAgent, chat?.projectId, project, chat == null) {
            chatSkills(state.skills, selectedAgent, if (chat != null) chat.projectId else project)
        }
    val skillNames = remember(skillOptions) { skillOptions.map { it.name }.toSet() }
    val mention =
        if (!composer.selection.collapsed) null else mentionAt(draft, composer.selection.start)
    // Moving to another `$` token forgets an earlier dismissal.
    LaunchedEffect(mentionAt(draft, composer.selection.start)?.start) { dismissedMention = null }
    val suggestions =
        if (mention == null || mention.start == dismissedMention) emptyList()
        else matchSkills(skillOptions, mention.query)
    val showSkills =
        writing &&
            mention != null &&
            mention.start != dismissedMention &&
            (suggestions.isNotEmpty() || mention.query.firstOrNull()?.isDigit() != true)
    BackHandler(showSkills) { dismissedMention = mention?.start }
    LaunchedEffect(showSkills) {
        if (showSkills) {
            try {
                vm.refreshSkills()
            } catch (error: Exception) {
                if (error is kotlinx.coroutines.CancellationException) throw error
                // Keep the loaded catalog usable when the connection is unavailable.
            }
        }
    }
    val projects =
        state.projects.filter {
            selectedAgent?.access?.projects == null ||
                it.id in selectedAgent.access.projects.orEmpty()
        }
    val pending = delivery.queued
    // The running turn keeps its coding agent, model, reasoning and speed: a message changing
    // them waits for the next turn, as the server requires.
    val runningAgent = chat?.execution?.snapshot?.agent
    val changesRunningAgent =
        runningAgent != null &&
            (switchingProvider ||
                (model.isNotEmpty() && model != runningAgent.model) ||
                (reasoning.isNotEmpty() && reasoning != runningAgent.reasoning) ||
                (speed.isNotEmpty() && speed != runningAgent.speed.ifEmpty { "standard" }))
    // While the agent works, a message joins its turn unless it must wait for the next one.
    // A turn being stopped or compacting reads no steering: a message waits for the next turn.
    val steerable =
        chat?.execution?.cancelRequestedAt == null &&
            chat?.execution?.chatExecution?.operation != "compact"
    val steers =
        active && steerable && chat?.paused != true && !changesRunningAgent && !steerBlocked
    // After a Stop or a failed turn, the next message resumes an empty queue, whoever paused it.
    // A queue paused after a successful turn, or holding messages, keeps holding what is added.
    val resumesOnSend = resumesOnSend(chat, pending.size)
    val held = chat?.paused == true && !resumesOnSend
    // Saving an edit keeps the queued message where it was, unless its new choices must wait for
    // the next turn.
    val editedMode =
        if (changesRunningAgent || steerBlocked) "queue"
        else pending.find { it.id == editing }?.mode ?: "queue"
    val questions = chat?.questions.orEmpty().filter { it.status == "pending" }
    // Files over the limits stay visible as refused cards; the others join the draft.
    fun attach(
        uris: List<android.net.Uri>,
        mediaType: String? = null,
        staged: () -> Unit = {},
    ) {
        if (uris.isNotEmpty())
            vm.perform {
                try {
                    require(attachments.size + uris.size <= 8) {
                        "Vous pouvez joindre jusqu’à 8 fichiers."
                    }
                    val accepted = mutableListOf<DraftAttachment>()
                    val refused = mutableListOf<RejectedAttachment>()
                    var total = attachments.sumOf { it.attachment.size }
                    try {
                        for (uri in uris) {
                            val draft =
                                try {
                                    files.stage(uri, mediaType)
                                } catch (e: AttachmentRejected) {
                                    refused += e.rejected
                                    continue
                                }
                            if (total + draft.attachment.size > MAX_MESSAGE_ATTACHMENT_BYTES) {
                                files.discard(listOf(draft))
                                refused +=
                                    RejectedAttachment(
                                        draft.attachment.id,
                                        draft.attachment.name,
                                        draft.attachment.mediaType,
                                        "Dépasse 40 Mo pour le message",
                                    )
                                continue
                            }
                            total += draft.attachment.size
                            accepted += draft
                        }
                    } catch (e: Exception) {
                        files.discard(accepted)
                        throw e
                    }
                    attachments = attachments + accepted
                    rejected = rejected + refused
                } finally {
                    staged()
                }
            }
    }
    fun removeAttachment(key: String) {
        vm.files.discard(attachments.filter { it.attachment.id == key })
        attachments = attachments.filter { it.attachment.id != key }
        uploadErrors.remove(key)
    }
    fun clearDraft() {
        setResumeReasoningIntent(ResumeReasoningIntent.Untouched)
        vm.files.discard(attachments)
        attachments = emptyList()
        rejected = emptyList()
        uploadErrors.clear()
        composer.clearText()
        editing = null
        submissionKey = ""
        submissionId = ""
    }
    fun send(mode: String, plan: Boolean = planRequested, planApproval: PlanApproval? = null) {
        if (readOnly || noAgent) return
        vm.perform {
            try {
                sendingDraft(draftKey) {
                    require(!plan || (planAllowed && planAvailable)) {
                        "Le mode Plan nécessite Codex, Claude Code ou Antigravity. Désactivez Plan pour une demande ordinaire."
                    }
                    val responding = active || delivery.sending.isNotEmpty()
                    val direct =
                        editing == null &&
                            !held &&
                            (mode == "steer" || (!responding && pending.isEmpty()))
                    val chatId =
                        id
                            ?: createdId
                            ?: api.createChat(
                                    CreateChatInput(
                                        agentId = agent,
                                        projectId =
                                            destination(state.knownProjects, project).ifEmpty {
                                                null
                                            },
                                    )
                                )
                                .id
                                .also {
                                    createdId = it
                                    if (id == null)
                                        vm.draftProgress(draftKey, open.get()) { held ->
                                            held.copy(created = it)
                                        }
                                    Analytics.track(
                                        "conversation_created",
                                        mapOf(
                                            "coding_agent" to chosenProvider,
                                            "has_model" to model.isNotEmpty(),
                                            "has_reasoning" to reasoning.isNotEmpty(),
                                            "has_speed" to speed.isNotEmpty(),
                                            "plan_mode" to plan,
                                            "attachment_count" to attachments.size,
                                            "project_count" to if (project.isNotEmpty()) 1 else 0,
                                            "source" to "composer",
                                        ),
                                    )
                                }
                    for (entry in attachments.toList()) if (
                        entry.localPath != null && entry.attachment.chatId != chatId
                    ) {
                        val key = entry.attachment.id
                        uploadErrors.remove(key)
                        uploadProgress[key] = 0f
                        val uploaded =
                            try {
                                api.upload(
                                    "/chats/${segment(chatId)}/attachments/${segment(key)}?name=${segment(entry.attachment.name)}",
                                    File(entry.localPath),
                                ) {
                                    uploadProgress[key] = it
                                }
                            } catch (e: Exception) {
                                if (e !is kotlinx.coroutines.CancellationException)
                                    uploadErrors[key] = e.message ?: "Réseau indisponible"
                                throw e
                            } finally {
                                uploadProgress.remove(key)
                            }
                        attachments = attachments.map {
                            if (it.attachment.id == uploaded.id) it.copy(attachment = uploaded)
                            else it
                        }
                    }
                    // Keep inheritance live; only explicit choices override the next turn.
                    val selectedModel = model
                    val selectedReasoning = reasoning
                    val selectedSpeed = speed
                    val content =
                        EditChatMessage(
                            text =
                                if (planApproval != null) "Implémente le plan que tu as proposé."
                                else draft.trim(),
                            mode = mode,
                            provider = chosenProvider,
                            model = selectedModel,
                            reasoning = selectedReasoning,
                            plan = plan,
                            speed = selectedSpeed,
                            attachmentIds = attachments.map { it.attachment.id },
                        )
                    val key =
                        "$chatId/${editing.orEmpty()}/${wireJson.encodeToJsonElement(content)}/$planApproval"
                    if (key != submissionKey) {
                        submissionKey = key
                        submissionId = UUID.randomUUID().toString()
                    }
                    if (id == null)
                        vm.draftProgress(draftKey, open.get()) {
                            it.copy(submissionKey = submissionKey, submissionId = submissionId)
                        }
                    if (editing == null)
                        outgoing =
                            ChatMessage(
                                id = submissionId,
                                chatId = chatId,
                                text = content.text,
                                model = selectedModel,
                                reasoning = selectedReasoning,
                                mode = mode,
                                status = "sending",
                                createdAt = System.currentTimeMillis(),
                                attachments = attachments.map { it.attachment },
                                provider = chosenProvider,
                                plan = plan,
                                speed = selectedSpeed,
                            )
                    if (direct && id != null && isLive()) sendFlights.launch(submissionId)
                    val resumes = editing == null && resumesOnSend
                    try {
                        val edited = editing
                        if (edited == null) {
                            val messageId = submissionId
                            api.sendChatMessage(
                                SendChatMessageInput(
                                    chatId = chatId,
                                    message =
                                        ChatMessageInput(
                                            id = messageId,
                                            text = content.text,
                                            mode = content.mode,
                                            provider = content.provider,
                                            model = content.model,
                                            reasoning = content.reasoning,
                                            plan = content.plan == true,
                                            planApproval = planApproval,
                                            speed = content.speed.orEmpty(),
                                            attachmentIds = content.attachmentIds,
                                        ),
                                )
                            )
                            Analytics.client.turnSent(chatId, messageId)
                            acceptedMessage = messageId
                            Analytics.track(
                                "conversation_message_sent",
                                mapOf(
                                    "coding_agent" to chosenProvider,
                                    "mode" to if (direct && mode != "steer") "send" else mode,
                                    "plan_mode" to plan,
                                    "attachment_count" to attachments.size,
                                    "plan_approval" to (planApproval != null),
                                ),
                            )
                        } else
                            api.editChatMessage(
                                EditChatMessageInput(
                                    chatId = chatId,
                                    messageId = edited,
                                    message = content,
                                )
                            )
                        if (resumes)
                            api.setChatPaused(SetChatPausedInput(chatId = chatId, paused = false))
                    } catch (e: Exception) {
                        outgoing = null
                        if (planApproval != null && e is ApiException && e.status == 409) {
                            submissionKey = ""
                            submissionId = ""
                            live.reconnect()
                        }
                        throw e
                    }
                    if (planApproval == null) vm.draftSent(draftKey, content.text, open.get())
                    clearDraft()
                    if (id == null) {
                        // This page may come back from the back stack: it then starts another one.
                        createdId = null
                        // Plan mode follows the first message into the conversation it created.
                        if (plan) vm.chatDrafts[chatId] = ChatDraft(plan = true)
                        outgoing?.let {
                            val now = System.currentTimeMillis()
                            vm.firstMessages.values.removeAll {
                                now - it.openedAt > FIRST_MESSAGE_HANDOFF_MS
                            }
                            vm.firstMessages[chatId] = FirstMessage(it, now)
                        }
                        // Closed meanwhile: the reader stays where they went.
                        if (open.get()) openChat(chatId) else vm.draftSentTo(draftKey, chatId)
                    }
                }
            } catch (e: ApiException) {
                val created = createdId
                if (id == null && created != null && e.status in setOf(404, 409)) {
                    // Why it was refused: unknown when the conversation cannot be read.
                    val found =
                        if (e.status == 404) null
                        else
                            try {
                                api.getChat(ChatInput(chatId = created))
                            } catch (unread: ApiException) {
                                if (unread.status != 404) throw e
                                null
                            } catch (_: IOException) {
                                throw e
                            }
                    // Deleted since: sending again makes another conversation.
                    val gone = found?.lifecycle != "active"
                    // Only a message returned unsent may go out again under a new identifier: an
                    // unconfirmed one may have been delivered.
                    val returned =
                        found?.messages.orEmpty().any {
                            it.id == submissionId && it.returnedTo != null
                        }
                    if (gone) createdId = null
                    if (gone || returned) {
                        submissionKey = ""
                        submissionId = ""
                        vm.draftProgress(draftKey, open.get()) {
                            it.copy(
                                created = it.created.takeIf { !gone },
                                submissionKey = "",
                                submissionId = "",
                            )
                        }
                    }
                }
                throw e
            }
        }
    }
    fun edit(message: ChatMessage) {
        if (draft.isNotBlank() || attachments.isNotEmpty() || rejected.isNotEmpty()) {
            vm.report(
                IllegalStateException(
                    "Envoyez ou effacez votre brouillon avant de modifier la file d’attente."
                )
            )
            return
        }
        editing = message.id
        setResumeReasoningIntent(ResumeReasoningIntent.Untouched)
        composer.setTextAndPlaceCursorAtEnd(message.text)
        provider = message.provider.ifBlank { currentProvider }
        model = message.model
        reasoning = message.reasoning
        planning = message.plan == true
        speed = message.speed
        attachments = message.attachments.map { DraftAttachment(it) }
    }
    // A turn that failed or stopped returns the messages it never delivered to the person who
    // wrote them: they come back to their composer, ahead of any draft, and leave the
    // conversation so no other device restores them again. Restoring waits for an edit or a
    // send to finish.
    val restored = remember(id) { mutableSetOf<String>() }
    val me = state.session.account?.id
    val returned = returnedMessages(chat, me, restored)
    LaunchedEffect(returned.map { it.id }, readOnly, editing, state.busy) {
        val current = chat ?: return@LaunchedEffect
        if (returned.isEmpty() || readOnly || state.busy || current.lifecycle != "active")
            return@LaunchedEffect
        // The message being edited came back: the edit becomes an ordinary draft, which
        // already holds it, so only the returned copy is withdrawn.
        returned
            .find { it.id == editing }
            ?.let { edited ->
                restored += edited.id
                editing = null
                withContext(kotlinx.coroutines.NonCancellable) {
                    try {
                        vm.api.deleteChatMessage(
                            ChatMessageReference(chatId = current.id, messageId = edited.id)
                        )
                    } catch (e: build.cairn.app.data.ApiException) {
                        if (e.status != 404) vm.report(e)
                    } catch (e: Exception) {
                        vm.report(e)
                    }
                }
                return@LaunchedEffect
            }
        if (editing != null) return@LaunchedEffect
        returned.forEach { restored += it.id }
        // A send whose response was lost and whose message came back starts over with a new
        // identifier.
        if (returned.any { it.id == submissionId }) {
            submissionKey = ""
            submissionId = ""
        }
        // The message comes back as written: its plan request and agent choices included.
        // A draft already written keeps its own agent choices; a plan request stays one.
        val empty = draft.isBlank() && attachments.isEmpty()
        val restoredDraft = restoredComposer(returned, draft)
        composer.setTextAndPlaceCursorAtEnd(restoredDraft.text)
        val kept = attachments.map { it.attachment.id }.toSet()
        attachments =
            attachments +
                restoredDraft.attachments.filter { it.id !in kept }.map { DraftAttachment(it) }
        if (empty) {
            provider = restoredDraft.provider.ifBlank { currentProvider }
            model = restoredDraft.model
            reasoning = restoredDraft.reasoning
            speed = restoredDraft.speed
        }
        planning = planning || restoredDraft.plan
        // Restoring recomposes this screen and restarts the effect: the withdrawal must finish.
        withContext(kotlinx.coroutines.NonCancellable) {
            try {
                returned.forEach {
                    try {
                        vm.api.deleteChatMessage(
                            ChatMessageReference(chatId = current.id, messageId = it.id)
                        )
                    } catch (e: build.cairn.app.data.ApiException) {
                        // Another device of the same person restored and withdrew it first.
                        if (e.status != 404) throw e
                    }
                }
            } catch (e: Exception) {
                vm.report(e)
            }
        }
    }
    // Leaving plan mode is explicit: this queues an ordinary turn in the same conversation, with
    // the agent's usual permissions.
    fun implementPlan(entry: TimelineEntry) {
        if (
            draft.isNotBlank() ||
                attachments.isNotEmpty() ||
                rejected.isNotEmpty() ||
                editing != null ||
                active ||
                pending.isNotEmpty() ||
                delivery.sending.isNotEmpty()
        )
            return
        val sourceId = entry.proposalSourceId ?: return
        val revision = chat?.revision ?: return
        writing = true
        planning = false
        send(
            "queue",
            plan = false,
            planApproval = PlanApproval(sourceId = sourceId, revision = revision),
        )
    }
    fun steerQueued(message: ChatMessage) {
        vm.perform {
            api.editChatMessage(
                EditChatMessageInput(
                    chatId = message.chatId.ifBlank { id.orEmpty() },
                    messageId = message.id,
                    message =
                        EditChatMessage(
                            text = message.text,
                            mode = "steer",
                            provider = message.provider,
                            model = message.model,
                            reasoning = message.reasoning,
                            plan = message.plan,
                            speed = message.speed,
                            attachmentIds = message.attachments.map { it.id },
                        ),
                )
            )
        }
    }
    fun setPaused(current: Chat, paused: Boolean) {
        vm.perform {
            api.setChatPaused(SetChatPausedInput(chatId = current.id, paused = paused))
            Analytics.track("conversation_queue_toggled", mapOf("paused" to paused))
        }
    }
    fun togglePause(current: Chat) = setPaused(current, !current.paused)
    // One callback for every wait card, so a new page state does not invalidate their rows.
    val latestChat by rememberUpdatedState(chat)
    val busy by rememberUpdatedState(state.busy)
    val mayResumeWait by rememberUpdatedState(!readOnly)
    // Pausing, not toggling: a snapshot that turned paused meanwhile must not resume it.
    val pauseWait = remember { { if (!busy) latestChat?.let { setPaused(it, true) } } }
    // Stops the turn that blocks a ready wait; Cairn then continues with the wait's result.
    val resumeWait = remember {
        { wakeupId: String ->
            val current = latestChat
            if (!busy && current != null && mayResumeWait)
                vm.perform {
                    api.resumeChatWait(
                        ResumeChatWaitInput(chatId = current.id, wakeupId = wakeupId)
                    )
                    Analytics.track("conversation_wait_resumed")
                }
        }
    }
    val followGesture = rememberHistoryFollowGesture(listState, follow) { follow = it }
    FollowHistoryTail(
        listState,
        positionReady && follow && !gallery && !live.catchingUp,
        live.cursor,
        rendering,
        followGesture,
        lastContentIndex = timeline.lastIndex,
    )
    val agentName = chat?.agentName?.ifBlank { null } ?: selectedAgent?.name ?: "Agent"
    val canFoldComposer =
        chat != null &&
            timeline.isNotEmpty() &&
            !readOnly &&
            !noAgent &&
            editing == null &&
            !held &&
            pending.isEmpty() &&
            !active &&
            delivery.sending.isEmpty() &&
            quota == null &&
            chat.wakeup == null &&
            chat.execution?.stoppable != true &&
            !planRequested &&
            attachments.isEmpty() &&
            rejected.isEmpty() &&
            chat.codingAgentSwitch == null &&
            !showSkills
    val compact = canFoldComposer && !writing
    val bottomInset = LocalChatBottomInset.current
    val floating = chat != null && !readOnly && !noAgent
    var footerHeight by remember(id) { mutableIntStateOf(0) }
    val overlap =
        if (floating) with(LocalDensity.current) { footerHeight.toDp() } + bottomInset else 0.dp
    val usableAgents =
        remember(state.agents, state.usableAgents) {
            state.agents.filter { canUseAgent(state.usableAgents, it.id) }
        }
    val recents =
        remember(chats, usableAgents, state.projects, agent, project) {
            if (id != null) emptyList()
            else
                recentTargets(
                    chats.orEmpty(),
                    usableAgents,
                    state.projects,
                    state.usableAgents,
                    ConversationTarget(agent, project),
                )
        }
    val otherDrafts =
        remember(draftKey, usableAgents, vm.sendingDrafts) {
            if (id != null) emptyList()
            else otherNewDrafts(vm.chatDrafts - vm.sendingDrafts, draftKey)
        }
    fun beginWriting() {
        if (compact && !writing) Analytics.track("conversation_composer_expanded")
        writing = true
    }
    fun closeComposer() {
        writing = false
        focusManager.clearFocus()
    }
    val hideRunning = chat?.execution?.status == "running"
    val hiddenGroups =
        remember(timeline, hideRunning) {
            if (hideRunning)
                timeline
                    .filter { it.hiddenByWorkingIndicator() }
                    .mapTo(mutableSetOf(), ::messageKey)
            else emptySet()
        }
    val reuse =
        remember(chat?.id) {
            chat?.id?.let { chatId ->
                AttachmentReuse(chatId) { attachment ->
                    if (vm.state.value.busy) return@AttachmentReuse

                    try {
                        attachments = reuseAttachment(attachments, attachment)
                    } catch (e: IllegalArgumentException) {
                        vm.report(e)
                    }
                }
            }
        }
    val activityReader = rememberActivityReader(vm, state, savedPath, live)
    val publishedFiles =
        remember(live.state?.artifacts) {
            latestArtifacts(live.state?.artifacts.orEmpty()).asReversed()
        }
    val messageFiles = chat?.let {
        MessageFiles(
            vm,
            it.id,
            live.state?.artifacts.orEmpty(),
            true,
            followGesture::pauseForPage,
        )
    }
    CompositionLocalProvider(
        LocalLiveMoments provides isLive,
        LocalSkillNames provides skillNames,
        LocalAttachmentReuse provides reuse,
        LocalActivityReader provides activityReader,
    ) {
        ArtifactLinkHost(vm, live.state?.artifacts.orEmpty()) {
            var headerTop by remember { mutableIntStateOf(0) }
            var headerHeight by remember { mutableIntStateOf(0) }
            var historyTop by remember { mutableIntStateOf(0) }
            var historyHeight by remember { mutableIntStateOf(0) }
            val navigationGesture =
                Modifier.conversationNavigation({ navigationPull = it }, ::openNavigation) {
                    val top = historyTop - headerTop
                    top until (top + historyHeight)
                }
            if (id == null) BlurredPage(visible = !launching)
            Column(
                Modifier.fillMaxSize()
                    .padding(bottom = bottomInset)
                    .testTag("conversation-surface")
                    .then(navigationGesture)
            ) {
                val panelProjectId = if (id == null) project else chat?.projectId
                val panelProject = state.projects.find { it.id == panelProjectId }
                val headerProject = chat?.projectName ?: panelProject?.name
                val conversationTitle =
                    chat?.title
                        ?: conversations.state?.chats?.find { it.id == id }?.title
                        ?: if (id == null) "Nouvelle conversation" else "Conversation"
                val conversation =
                    conversationState(
                        chat,
                        agentName,
                        waitingTasks,
                        headerProject,
                        newChat = id == null,
                    )
                val notableStatus = conversation.status.takeUnless { conversation.isPlace }

                fun openParent(parent: String) {
                    panelOpen = false
                    persistDraft()
                    openChat(parent)
                }
                ConversationHeader(
                    title = conversationTitle,
                    diskWait = diskWait,
                    project = headerProject,
                    status =
                        if (scheduledWakeup(chat) != null) statusLabel("waiting")
                        else notableStatus,
                    harness = chat?.provider,
                    requester = chat?.requester,
                    openRequester = ::openParent,
                    headerBounds = { top, height ->
                        headerTop = top
                        headerHeight = height
                    },
                    choose = ::openNavigation,
                    leave =
                        if (id == null)
                            ({
                                persistDraft()
                                leave()
                            })
                        else null,
                ) {
                    Box(Modifier.focusRequester(sideFocusFallback)) {
                        PanelAction(
                            agentName,
                            chat?.agentId ?: agent,
                            working = conversation.working && pendingWakeup == null,
                            onClick = ::openPanel,
                        )
                    }
                }
                if (choosing || navigationPull != null) {
                    ChatDrawer(
                        left = true,
                        title = "Conversations",
                        close = {
                            choosing = false
                            navigationPull = null
                        },
                        pull = navigationPull,
                    ) { dismiss ->
                        ConversationList(
                            conversations.state?.chats.orEmpty(),
                            id,
                            conversations.state == null,
                            conversations.error,
                            { target ->
                                dismiss {
                                    if (target != id) {
                                        persistDraft()
                                        openChat(target)
                                    }
                                }
                            },
                            {
                                dismiss {
                                    persistDraft()
                                    create()
                                }
                            },
                            vm,
                            close = { dismiss {} },
                            destinations = {
                                Column {
                                    HorizontalDivider()
                                    Row(
                                        Modifier.fillMaxWidth().padding(vertical = 6.dp),
                                        horizontalArrangement = Arrangement.SpaceEvenly,
                                    ) {
                                        fun leave(go: () -> Unit) = dismiss {
                                            persistDraft()
                                            go()
                                        }
                                        DrawerDestination("Fil", CairnIcons.Layers) { leave(back) }
                                        DrawerDestination("Règles", CairnIcons.Bolt) {
                                            leave(openRules)
                                        }
                                        DrawerDestination("Réglages", Icons.Default.Settings) {
                                            leave(openSettings)
                                        }
                                    }
                                }
                            },
                        )
                    }
                }
                if (connection)
                    ConnectionSheet(
                        vm,
                        state,
                        close = { connection = false },
                        openSettings = {
                            persistDraft()
                            openSettings()
                        },
                        conversation =
                            ConversationConnection(
                                agentName,
                                chat?.projectName ?: state.projects.find { it.id == project }?.name,
                                chat?.execution,
                            ),
                    )
                if (details)
                    DetailSheet("Détails de la conversation", { details = false }) {
                        Text(
                            chat?.title ?: "Nouvelle conversation",
                            style = MaterialTheme.typography.titleLarge,
                        )
                        Text(chat?.agentName ?: selectedAgent?.name.orEmpty())
                        Text(chat?.projectName ?: "Tous les projets autorisés")
                        chat?.requester?.let {
                            Text("Délégué par ${it.title.ifBlank { "Nouvelle conversation" }}")
                        }
                        Text(
                            if (chat?.paused == true) "En pause"
                            else if (chat?.exclusiveSuspended == true) "Suspendue (exclusivité)"
                            else if (diskWait != null) conversation.status
                            else if (chat?.execution?.status == "queued") "En attente"
                            else if (waitingTasks != null) {
                                val now = rememberNow(waitingTasks.since)
                                "${waitingStep(waitingTasks).title} · ${elapsed(waitingTasks.since, now)}"
                            } else if (active) "L’agent travaille…"
                            else if (scheduledWakeup(chat) != null)
                                waitStatus(chat!!.wakeup!!, rememberNow(chat.wakeup?.id))
                            else if (chat?.execution?.status in listOf("failed", "interrupted"))
                                statusLabel(chat?.execution?.status.orEmpty())
                            else "Prêt"
                        )
                        Text(
                            "${publishedFiles.size} fichiers · ${questions.size} questions en attente"
                        )
                        if (chat?.execution != null) {
                            val context = contextSummary(chat.contextUsage)
                            Text("Contexte : ${context.label}", Modifier.testTag("context-usage"))
                            context.details.forEach {
                                Text(
                                    it,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                        chat
                            ?.compaction
                            ?.takeIf { it.supported && chat.lifecycle == "active" && !readOnly }
                            ?.let { compaction ->
                                TextButton(
                                    {
                                        details = false
                                        compacting = true
                                    },
                                    enabled = compaction.available,
                                ) {
                                    Text(
                                        if (compaction.running) "Compaction du contexte…"
                                        else "Compacter le contexte"
                                    )
                                }
                                compaction.reason
                                    ?.takeIf { !compaction.running }
                                    ?.let {
                                        Text(
                                            it,
                                            style = MaterialTheme.typography.bodySmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    }
                            }
                        chat?.execution?.let { execution ->
                            if (state.isOwner) NodePlacement(vm, execution)
                            Text(
                                "Dernière activité : ${date(execution.finishedAt ?: execution.startedAt ?: execution.createdAt)}"
                            )
                            ConversationTechnicalDetailsSection(execution)
                        }
                    }
                if (error != null && !errorDismissed && isOpenCodePrivacyError(error))
                    OpenCodePrivacyNotice(
                        enabled = !state.busy,
                        // A message that went back to the composer is retried by sending it again.
                        retry =
                            if (readOnly || returnedTurn) null
                            else ({ if (chat != null) setPaused(chat, false) }),
                        create = if (readOnly) null else create,
                        dismiss = { errorDismissed = true },
                    )
                else if (error != null && !errorDismissed && !errorShown)
                    Row(
                        Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            error,
                            Modifier.weight(1f),
                            color = MaterialTheme.colorScheme.error,
                        )
                        ActionIcon("Masquer l’erreur", CairnIcons.Close) { errorDismissed = true }
                    }
                // A recovery the conversation opens with is already there.
                if (quota == null && diskWait == null)
                    ChatRunWaitingNotice(
                        chat?.execution,
                        openConnections,
                        state.isOwner,
                        state.busy,
                        {
                            chat?.let { current ->
                                vm.perform {
                                    api.stopChat(ChatInput(chatId = current.id))
                                    Analytics.track("conversation_run_stopped")
                                }
                            }
                        },
                        live = isLive(),
                    )
                if (panelOpen && !side.open) {
                    ConversationPanel(
                        project = headerProject,
                        delegated = chat?.requester != null,
                        summary = {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(
                                    conversationTitle,
                                    Modifier.weight(1f),
                                    style = MaterialTheme.typography.titleLarge,
                                )
                                if (chat?.lifecycle == "active")
                                    ActionIcon("Renommer", Icons.Default.Edit) {
                                        panelOpen = false
                                        renaming = true
                                    }
                            }
                            if (id != null && chat == null) {
                                Text(
                                    "Chargement de la conversation…",
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            } else {
                                val wakeup = scheduledWakeup(chat)
                                val status =
                                    when {
                                        wakeup != null -> waitStatus(wakeup, rememberNow(wakeup.id))
                                        notableStatus != null -> notableStatus
                                        conversation.working -> "Au travail"
                                        else -> "Prêt"
                                    }
                                PanelStatus(
                                    agent = agentName,
                                    status = status,
                                    failed = conversation.failed,
                                    route =
                                        connectionRoute(state.installation, state.transportRoute),
                                    installation = state.installation?.name,
                                    context =
                                        if (chat?.execution != null)
                                            contextSummary(chat.contextUsage)
                                        else null,
                                )
                            }
                            chat?.requester?.let { RequesterLink(it, ::openParent) }
                            Row(
                                Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                if (chat?.lifecycle == "active" && state.isOwner)
                                    PanelShortcut("Partager", Icons.Default.Share) {
                                        panelOpen = false
                                        sharing = true
                                    }
                            }
                        },
                        management = {
                            if (chat?.lifecycle == "active" && state.isOwner)
                                DropdownMenuItem(
                                    text = { Text("Sessions Live") },
                                    onClick = {
                                        panelOpen = false
                                        showLive = true
                                    },
                                )
                            if (
                                chat?.lifecycle == "active" &&
                                    canUseAgent(state.usableAgents, chat.agentId)
                            )
                                DropdownMenuItem(
                                    text = { Text("Forker") },
                                    onClick = {
                                        panelOpen = false
                                        point = null
                                        forking = true
                                    },
                                )
                            chat
                                ?.compaction
                                ?.takeIf {
                                    it.supported && chat.lifecycle == "active" && !readOnly
                                }
                                ?.let { compaction ->
                                    DropdownMenuItem(
                                        text = {
                                            Column {
                                                Text(
                                                    if (compaction.running)
                                                        "Compaction du contexte…"
                                                    else "Compacter le contexte"
                                                )
                                                // Why it waits, as web shows under the item.
                                                compaction.reason
                                                    ?.takeIf { !compaction.running }
                                                    ?.let {
                                                        Text(
                                                            it,
                                                            style =
                                                                MaterialTheme.typography.bodySmall,
                                                            color =
                                                                MaterialTheme.colorScheme
                                                                    .onSurfaceVariant,
                                                        )
                                                    }
                                            }
                                        },
                                        leadingIcon = { Icon(CairnIcons.Layers, null) },
                                        enabled = compaction.available,
                                        onClick = {
                                            panelOpen = false
                                            compacting = true
                                        },
                                    )
                                }
                            if (chat != null)
                                DropdownMenuItem(
                                    text = { Text("Détails de la conversation") },
                                    leadingIcon = { Icon(Icons.Default.Info, null) },
                                    onClick = {
                                        panelOpen = false
                                        details = true
                                    },
                                )
                            DropdownMenuItem(
                                text = { Text("Suivre les réponses") },
                                leadingIcon = { Icon(CairnIcons.Bottom, null) },
                                trailingIcon = { if (follow) Icon(CairnIcons.Check, "Activé") },
                                onClick = {
                                    panelOpen = false
                                    follow = !follow
                                },
                            )
                            chat?.let { current ->
                                // Resuming needs access; reading and stopping do not. After
                                // a Stop or failure with nothing waiting, the next message
                                // resumes the conversation, as on the web.
                                if (!(readOnly && current.paused) && !resumesOnSend)
                                    DropdownMenuItem(
                                        text = {
                                            Text(
                                                if (current.paused) "Reprendre"
                                                else "Mettre en pause"
                                            )
                                        },
                                        leadingIcon = {
                                            Icon(
                                                if (current.paused) Icons.Default.PlayArrow
                                                else CairnIcons.Pause,
                                                null,
                                            )
                                        },
                                        enabled = !state.busy,
                                        onClick = {
                                            panelOpen = false
                                            togglePause(current)
                                        },
                                    )
                            }
                            Text(
                                "Avancé",
                                Modifier.padding(
                                        start = 16.dp,
                                        end = 16.dp,
                                        top = 12.dp,
                                        bottom = 4.dp,
                                    )
                                    .semantics { heading() },
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            DropdownMenuItem(
                                text = { Text("Connexion") },
                                leadingIcon = {
                                    ConnectionDot(
                                        connectionRoute(
                                            state.installation,
                                            state.transportRoute,
                                        ),
                                        description = null,
                                    )
                                },
                                onClick = {
                                    panelOpen = false
                                    connection = true
                                },
                            )
                            chat?.let { current ->
                                if (
                                    current.execution?.stoppable == true || current.wakeup != null
                                ) {
                                    HorizontalDivider()
                                    DropdownMenuItem(
                                        text = {
                                            Text(
                                                "Arrêter l’agent",
                                                color = MaterialTheme.colorScheme.error,
                                            )
                                        },
                                        leadingIcon = {
                                            Icon(
                                                CairnIcons.Stop,
                                                null,
                                                tint = MaterialTheme.colorScheme.error,
                                            )
                                        },
                                        enabled = !state.busy,
                                        onClick = {
                                            panelOpen = false
                                            stopping = true
                                        },
                                    )
                                }
                            }
                        },
                        origin = panelProject?.origin,
                        node = {
                            if (state.isOwner)
                                chat?.execution?.let {
                                    NodePlacement(vm, it, showCurrent = it.nodeId != null)
                                }
                        },
                        executionInfo = {
                            if (sideChat != null && sideStatus != null)
                                SideQuestionButton(sideChat, side, status = sideStatus)
                            if (subagentBar)
                                SubagentBar(
                                    currentSubagents,
                                    active,
                                    groupable = canGroupSubagents(currentSubagents, subagentTeams),
                                    open = openSubagent,
                                )
                        },
                        files = publishedFiles,
                        timeline = timeline,
                        more = live.hasOlder,
                        loading = live.loadingOlder,
                        failed = live.olderError != null,
                        load = loadOlder,
                        close = { panelOpen = false },
                        openFiles = { gallery = true },
                        latest = { follow = true },
                        jump = { key ->
                            Analytics.track("conversation_prompt_selected")
                            followGesture.syncFollow(false)
                            follow = false
                            sideScope.launch {
                                withFrameNanos {}
                                val index = timeline.indexOfFirst { it.key == key }
                                if (index >= 0) listState.animateScrollToItem(index)
                            }
                        },
                    )
                }
                if (gallery) {
                    ModalBottomSheet(
                        onDismissRequest = { gallery = false },
                        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
                    ) {
                        Row(
                            Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                "Artifacts",
                                Modifier.weight(1f),
                                style = MaterialTheme.typography.titleLarge,
                            )
                            ActionIcon("Fermer les artifacts", Icons.Default.Close) {
                                gallery = false
                            }
                        }
                        Box(Modifier.fillMaxHeight(0.85f)) {
                            key(id) {
                                ArtifactsPanel(
                                    vm,
                                    live.state?.artifacts.orEmpty(),
                                    delete =
                                        if (state.isOwner)
                                            { input -> vm.api.deleteChatArtifacts(input) }
                                        else null,
                                )
                            }
                        }
                    }
                }
                if (chat != null && chat.lifecycle != "active") {
                    Column(
                        Modifier.weight(1f).fillMaxWidth().padding(24.dp),
                        verticalArrangement = Arrangement.Center,
                    ) {
                        // Deletion is irreversible, whether or not cleanup has claimed it yet.
                        Text(
                            "Suppression définitive en cours…",
                            style = MaterialTheme.typography.titleLarge,
                        )
                        Text(
                            "Cette conversation ne peut pas être restaurée. Ses messages et ses fichiers de travail sont en cours de suppression.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        chat.lifecycleError?.let {
                            Text(it, color = MaterialTheme.colorScheme.error)
                        }
                    }
                } else
                    Column(
                        Modifier.weight(1f)
                            .widthIn(max = 840.dp)
                            .fillMaxWidth()
                            .align(Alignment.CenterHorizontally)
                    ) {
                        // Labels align with the error banner above.
                        if (chat?.environmentExpired == true && chat.environmentError != null)
                            EnvironmentCleanupError(chat.environmentError)
                        val unconfirmed =
                            chat?.messages.orEmpty().filter {
                                it.status == "cancelled" && it.returnedTo == null
                            }
                        if (unconfirmed.isNotEmpty()) {
                            TextButton({ unconfirmedExpanded = !unconfirmedExpanded }) {
                                Text("Livraison non confirmée (${unconfirmed.size})")
                            }
                            if (unconfirmedExpanded)
                                Column(
                                    Modifier.heightIn(max = 200.dp)
                                        .verticalScroll(rememberScrollState())
                                        .padding(horizontal = 12.dp)
                                ) {
                                    Text(
                                        "L’agent a peut-être déjà lu ces messages. Renvoyer ajoute une copie avec ses fichiers à la file. Ignorer masque l’avis pour tout le monde.",
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                    for (message in unconfirmed) {
                                        HorizontalDivider(Modifier.padding(vertical = 8.dp))
                                        if (message.text.isNotBlank()) Text(message.text)
                                        if (message.requiresPlanApproval == true)
                                            Text(
                                                "Vérifiez le plan actuel avant de l’approuver à nouveau."
                                            )
                                        if (message.attachments.isNotEmpty())
                                            MessageAttachments(
                                                vm,
                                                message.attachments,
                                                alignment = Alignment.Start,
                                            )
                                        if (!readOnly)
                                            Row {
                                                fun resolve(resend: Boolean) {
                                                    vm.perform {
                                                        api.resolveChatDelivery(
                                                            ResolveChatDeliveryInput(
                                                                message.chatId,
                                                                message.id,
                                                                resend,
                                                            )
                                                        )
                                                    }
                                                }
                                                if (
                                                    message.questionId == null &&
                                                        message.requiresPlanApproval != true
                                                )
                                                    TextButton(
                                                        { resolve(true) },
                                                        enabled = !state.busy,
                                                    ) {
                                                        Text("Renvoyer")
                                                    }
                                                TextButton(
                                                    { resolve(false) },
                                                    enabled = !state.busy,
                                                ) {
                                                    Text("Ignorer")
                                                }
                                            }
                                    }
                                }
                        }
                        // The controls below the history can grow with the draft, a queue,
                        // a question or a plan. The list still ends above all of them.
                        Box(
                            Modifier.weight(1f)
                                .fillMaxWidth()
                                .onGloballyPositioned {
                                    historyTop = it.positionInRoot().y.toInt()
                                    historyHeight = it.size.height
                                }
                                .onPlaced { history ->
                                    val parent = history.parentLayoutCoordinates ?: return@onPlaced
                                    footerHeight =
                                        (parent.size.height -
                                                history.positionInParent().y.toInt() -
                                                history.size.height)
                                            .coerceAtLeast(0)
                                }
                        ) {
                            if (live.catchingUp && id != null && !handedOff) {
                                OpeningOutline(live.error ?: live.status, Modifier.fillMaxSize())
                            } else {
                                val quotaChat = chat?.takeIf {
                                    quota != null || it.codingAgentSwitch != null
                                }

                                val outcome =
                                    if (!active && delivery.sending.isEmpty() && !live.catchingUp)
                                        chat?.let { visibleOutcome(it.execution) }
                                    else null

                                // Rows shown as the list appears stay still; a row joining its
                                // end afterwards arrives. A first message rises instead. A page
                                // brought back to the foreground opens again.
                                val clock = LocalArrivalClock.current
                                val arrivals =
                                    remember(id, visible) {
                                        // The notice and the quota card can leave and return.
                                        RowArrivals(clock) {
                                            it == "exclusive-suspended" ||
                                                (it as? String)?.startsWith("quota:") == true
                                        }
                                    }
                                val rowKeys =
                                    remember(
                                        timeline,
                                        hiddenGroups,
                                        quotaChat?.id,
                                        outcome,
                                        delivery.sending,
                                        chat?.exclusiveSuspended,
                                    ) {
                                        buildList {
                                            timeline.mapNotNullTo(this) { row ->
                                                messageKey(row).takeUnless { it in hiddenGroups }
                                            }
                                            quotaChat?.let { add("quota:${it.id}") }
                                            outcome?.let {
                                                add("outcome:${it.messageId}:${it.reportedAt}")
                                            }
                                            delivery.sending.mapTo(this) {
                                                "message:${it.message.id}"
                                            }
                                            if (chat?.exclusiveSuspended == true)
                                                add("exclusive-suspended")
                                        }
                                    }

                                val rails =
                                    remember(timeline) {
                                        buildMap {
                                            for (entry in timeline) {
                                                if (entry.files.isNotEmpty())
                                                    put(
                                                        messageKey(entry),
                                                        entry.files.map(::deliverableIdentity),
                                                    )
                                            }
                                        }
                                    }

                                val previousPublications =
                                    remember(arrivals, rails) { arrivals.knownPublications() }

                                // Recorded before the list composes its rows for this frame.
                                SideEffect {
                                    if (!arrivals.confirmed && live.synced && !live.catchingUp) {
                                        arrivals.confirm(
                                            visible && follow && positionReady && !handedOff,
                                            timeline
                                                .asReversed()
                                                .asSequence()
                                                .filter { it.message }
                                                .map(::messageKey),
                                        )
                                    }
                                    arrivals.update(
                                        rowKeys,
                                        still = id == null || !isLive(),
                                        notice = "exclusive-suspended",
                                        rails = rails,
                                        sending =
                                            delivery.sending.map { "message:${it.message.id}" },
                                    )
                                }
                                ConversationHistory(
                                    Modifier.fillMaxSize()
                                        // A conversation just created has no reading position to
                                        // restore: it shows its first message rising at once.
                                        .historyVisibility(positionReady || handedOff)
                                        .firstMessageRise(listState) { rise.value }
                                        .testTag("conversation-history")
                                        .historyFollowGesture(followGesture)
                                        .onReadingTap(if (writing) ::closeComposer else null),
                                    state = listState,
                                    gesture = followGesture,
                                    overlap = overlap,
                                    readableTopInRoot = historyTop,
                                    // Notices above the list must stay unobscured.
                                    header =
                                        if (historyTop == headerTop + headerHeight)
                                            with(LocalDensity.current) { headerHeight.toDp() }
                                        else 0.dp,
                                    // The working indicator already contributes its own spacing.
                                    bottomSpacing =
                                        if (workingRow && (id != null || launching)) 4.dp
                                        else 16.dp,
                                    // A new conversation keeps its choices next to the field.
                                    alignment =
                                        if (id == null && !launching) Alignment.Bottom
                                        else Alignment.Top,
                                ) {
                                    if (id == null && !launching)
                                        item(key = "new-conversation") {
                                            NewConversationIntro(
                                                // Members start conversations only with the
                                                // agents the owner lets them use.
                                                usableAgents,
                                                agent,
                                                projects,
                                                project,
                                                state.projects,
                                                recents,
                                                otherDrafts,
                                                choosing = choosingTarget,
                                                enabled = createdId == null && !state.busy,
                                                canOpenDraft = !state.busy,
                                                chooseAgent = {
                                                    agentProposed = false
                                                    if (agent != it) {
                                                        agent = it
                                                        project =
                                                            allowedProject(
                                                                state.agents,
                                                                state.knownProjects,
                                                                it,
                                                                project,
                                                            )
                                                    }
                                                },
                                                chooseProject = {
                                                    project = it
                                                    choosingTarget = false
                                                },
                                                chooseRecent = {
                                                    agentProposed = false
                                                    agent = it.agent
                                                    project = it.project
                                                },
                                                openDraft = {
                                                    persistDraft()
                                                    openDraft(it)
                                                },
                                            )
                                        }
                                    items(timeline, key = { messageKey(it) }) {
                                        val key = messageKey(it)
                                        val height =
                                            remember(arrivals, key) { arrivals.deliveryHeight(key) }
                                        Column(
                                            if (key in hiddenGroups) Modifier
                                            else
                                                Modifier.arrivalOrFlight(key, arrivals, sendFlights)
                                                    .heightIn(min = height ?: 0.dp)
                                        ) {
                                            CompositionLocalProvider(
                                                LocalOpenSubagent provides openSubagent,
                                                LocalSideQuestions provides sideActions,
                                                LocalMessageFiles provides
                                                    if (it.message || it.proposal) messageFiles
                                                    else null,
                                                LocalLiveWait provides
                                                    chat?.let {
                                                        LiveWait(
                                                            liveWakeup(it),
                                                            it.paused,
                                                            pauseWait,
                                                            settled =
                                                                it.execution?.status == "succeeded",
                                                            busy = state.busy,
                                                            openChat = openChat,
                                                            resume = it.waitResume,
                                                            resumeWait =
                                                                resumeWait.takeUnless { readOnly },
                                                        )
                                                    },
                                            ) {
                                                TimelineRow(
                                                    vm,
                                                    it,
                                                    chat?.agentName ?: "Cairn",
                                                    rendering,
                                                    hideRunning = hideRunning,
                                                    active = active,
                                                    livePlan = livePlan,
                                                    previousPublications = previousPublications,
                                                    timelineKeys = timelineKeys,
                                                    justDelivered = arrivals.justDelivered(key),
                                                    implement =
                                                        if (it.key == implementable)
                                                            ({ implementPlan(it) })
                                                        else null,
                                                    canImplement =
                                                        !readOnly &&
                                                            !state.busy &&
                                                            !active &&
                                                            pending.isEmpty() &&
                                                            delivery.sending.isEmpty() &&
                                                            editing == null &&
                                                            draft.isBlank() &&
                                                            attachments.isEmpty() &&
                                                            rejected.isEmpty(),
                                                )
                                                if (it.message && it.card != null && chat != null) {
                                                    MessageActions(
                                                        it.card,
                                                        canFork,
                                                    ) { source ->
                                                        point = source
                                                        forking = true
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    quotaChat?.let { currentChat ->
                                        item(key = "quota:${currentChat.id}") {
                                            Box(
                                                Modifier.arrival(
                                                    "quota:${currentChat.id}",
                                                    arrivals,
                                                )
                                            ) {
                                                ChatQuotaRecovery(
                                                    vm,
                                                    currentChat,
                                                    quota,
                                                    followConversation = { chooseProvider("") },
                                                    canManage = state.isOwner,
                                                    readOnly = readOnly,
                                                    busy = state.busy,
                                                    openConnections = openConnections,
                                                    resume = {
                                                        chat?.let { current ->
                                                            vm.perform {
                                                                val execution = current.execution
                                                                if (
                                                                    execution != null &&
                                                                        execution.status in
                                                                            setOf(
                                                                                "failed",
                                                                                "interrupted",
                                                                                "cancelled",
                                                                            )
                                                                ) {
                                                                    val savedAgent =
                                                                        execution.snapshot?.agent
                                                                    val selection =
                                                                        if (
                                                                            execution
                                                                                .resumeAvailable &&
                                                                                savedAgent !=
                                                                                    null &&
                                                                                chosenProvider ==
                                                                                    savedAgent
                                                                                        .provider &&
                                                                                !execution
                                                                                    .chatExecution
                                                                                    ?.messageId
                                                                                    .isNullOrBlank()
                                                                        ) {
                                                                            val catalog =
                                                                                state.modelCatalog(
                                                                                    chosenProvider
                                                                                )
                                                                            val selectedRow =
                                                                                selectedModel(
                                                                                    catalog,
                                                                                    model,
                                                                                    savedAgent
                                                                                        .model,
                                                                                    chosenProvider,
                                                                                )
                                                                            val selectedModelChanged =
                                                                                model
                                                                                    .isNotBlank() &&
                                                                                    model !=
                                                                                        savedAgent
                                                                                            .model
                                                                            val selectedReasoning =
                                                                                resumeSelectionReasoning(
                                                                                    currentResumeReasoningIntent,
                                                                                    reasoning,
                                                                                    savedAgent
                                                                                        .reasoning,
                                                                                    selectedModelChanged,
                                                                                    selectedRow
                                                                                        ?.defaultReasoningEffort
                                                                                        .orEmpty(),
                                                                                )
                                                                            val selectedModelName =
                                                                                resumeSelectionModelId(
                                                                                    selectedRow,
                                                                                    model,
                                                                                    savedAgent
                                                                                        .model,
                                                                                )
                                                                            val preserveModel =
                                                                                savedAgent.model
                                                                                    .isEmpty() &&
                                                                                    model.isBlank()
                                                                            val selectionModelName =
                                                                                if (preserveModel)
                                                                                    savedAgent.model
                                                                                else
                                                                                    selectedModelName
                                                                            val selectedDisplayedSpeed =
                                                                                pickerAppliedSpeed(
                                                                                    chosenProvider,
                                                                                    selectedRow,
                                                                                    speed,
                                                                                    savedAgent
                                                                                        .speed,
                                                                                )
                                                                            val selectedSpeed =
                                                                                resumeSelectionSpeed(
                                                                                    chosenProvider,
                                                                                    selectedRow,
                                                                                    speed,
                                                                                    savedAgent
                                                                                        .speed,
                                                                                )
                                                                            if (
                                                                                needsResumeSelection(
                                                                                    selectionModelName,
                                                                                    selectedReasoning,
                                                                                    selectedDisplayedSpeed,
                                                                                    savedAgent
                                                                                        .model,
                                                                                    savedAgent
                                                                                        .reasoning,
                                                                                    savedAgent
                                                                                        .speed,
                                                                                )
                                                                            ) {
                                                                                ResumeExecutionSelection(
                                                                                    model =
                                                                                        selectionModelName,
                                                                                    reasoning =
                                                                                        selectedReasoning,
                                                                                    speed =
                                                                                        selectedSpeed,
                                                                                    preserveModel =
                                                                                        preserveModel,
                                                                                )
                                                                            } else null
                                                                        } else null
                                                                    api.resumeChat(
                                                                        ResumeChatInput(
                                                                            chatId = current.id,
                                                                            turnId =
                                                                                execution
                                                                                    .chatExecution
                                                                                    ?.messageId,
                                                                            selection = selection,
                                                                        )
                                                                    )
                                                                    Analytics.track(
                                                                        "conversation_run_retried",
                                                                        mapOf(
                                                                            "switch_engine" to
                                                                                false,
                                                                            "coding_agent" to
                                                                                chosenProvider,
                                                                        ),
                                                                    )
                                                                }
                                                                api.request(
                                                                    "POST",
                                                                    "/chats/${segment(current.id)}/pause",
                                                                    buildJsonObject {
                                                                        put("paused", false)
                                                                    },
                                                                )
                                                            }
                                                        }
                                                    },
                                                )
                                            }
                                        }
                                    }
                                    if (outcome != null)
                                        chat?.let { current ->
                                            item(
                                                key =
                                                    "outcome:${outcome.messageId}:${outcome.reportedAt}"
                                            ) {
                                                Box(
                                                    Modifier.arrival(
                                                        "outcome:${outcome.messageId}:${outcome.reportedAt}",
                                                        arrivals,
                                                    )
                                                ) {
                                                    AttentionOutcome(
                                                        outcome,
                                                        current.agentName,
                                                        arriving =
                                                            remember {
                                                                arrivals.startedAt(
                                                                    "outcome:${outcome.messageId}:${outcome.reportedAt}",
                                                                    ARRIVAL_MS.toLong(),
                                                                ) != null
                                                            },
                                                    )
                                                }
                                            }
                                        }
                                    items(
                                        delivery.sending,
                                        key = { "message:${it.message.id}" },
                                    ) { sending ->
                                        val key = "message:${sending.message.id}"
                                        val density = LocalDensity.current
                                        Column(
                                            Modifier.arrivalOrFlight(key, arrivals, sendFlights)
                                                .onSizeChanged {
                                                    arrivals.recordSendingHeight(
                                                        key,
                                                        with(density) { it.height.toDp() },
                                                    )
                                                }
                                        ) {
                                            MessageRow(
                                                vm,
                                                user = true,
                                                questionAnswerText(
                                                    sending.message.text,
                                                    sending.message.questionId,
                                                ),
                                                sending.message.attachments,
                                                sending.message.createdAt,
                                                chat?.agentName ?: "Cairn",
                                                planRequest = sending.message.plan == true,
                                                pendingLabel =
                                                    sending.label.ifEmpty { "En attente" },
                                            )
                                            // Reserve the action row before the bottom-pinned
                                            // history replaces this item with its delivered copy.
                                            if (sending.message.text.isNotEmpty() || canFork)
                                                Spacer(Modifier.height(MessageActionsHeight))
                                        }
                                    }
                                    if (chat?.exclusiveSuspended == true)
                                        item(key = "exclusive-suspended") {
                                            Box(Modifier.arrival("exclusive-suspended", arrivals)) {
                                                Text(
                                                    "Suspendue (exclusivité) · ${chat.suspendedByExclusive?.reason ?: chat.execution?.suspendedByExclusive?.reason.orEmpty()}",
                                                    color = signal.warning,
                                                )
                                            }
                                        }
                                    else if (workingRow && (id != null || launching))
                                        item(key = "agent-working") {
                                            // The indicator opens and closes its own height, so
                                            // the conversation glides instead of jumping.
                                            androidx.compose.animation.AnimatedVisibility(
                                                showWorkingIndicator && shownStep != null,
                                                enter =
                                                    fadeIn(tween(200)) +
                                                        expandVertically(tween(260)),
                                                exit =
                                                    fadeOut(tween(160)) +
                                                        shrinkVertically(tween(260)),
                                            ) {
                                                shownStep?.let { step ->
                                                    WorkingIndicator(
                                                        step,
                                                        quiet = quietWorking,
                                                    )
                                                }
                                            }
                                        }
                                }
                                HistoryStatus(
                                    live,
                                    listState,
                                    loadOlder,
                                    // A conversation opened on the message just sent shows
                                    // the agent thinking, not its connection.
                                    live.error
                                        ?: live.status.takeIf {
                                            it != "En direct" && !(handedOff && live.catchingUp)
                                        },
                                )
                                HistoryBottomButton(
                                    listState,
                                    follow,
                                    "Derniers messages",
                                    streaming,
                                    unseenLines,
                                ) {
                                    follow = true
                                }
                            }
                            SideQuestionAnnouncement(sideStatus)
                        }
                        requestPlan?.let { PlanBar(it) }
                        openedSubagent?.let { selected ->
                            SubagentSheet(
                                subagentTeams,
                                selected,
                                active,
                                openSubagent,
                            ) {
                                openedSubagent = null
                            }
                        }
                        // Questions the conversation opens with are already there.
                        QuestionBanner(questions, readOnly, isLive()) {
                            asking = it
                        }
                        if (noAgent)
                            Notice(
                                "Vous pouvez lire toutes les conversations de l’installation. Pour en démarrer une, demandez l’accès à un agent au propriétaire de l’installation.",
                                Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
                                    .testTag("conversation-no-agent"),
                                title = "Aucun agent accessible pour l’instant",
                                icon = CairnIcons.Shield,
                                maxLines = 4,
                            )
                        if (readOnly)
                            Notice(
                                chat?.let { readOnlyNotice(it, chats.orEmpty()) }.orEmpty(),
                                Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
                                    .testTag("conversation-read-only"),
                                title = "Vous pouvez suivre cette conversation",
                                icon = CairnIcons.Shield,
                                maxLines = 4,
                            )
                        Surface(
                            Modifier.align(Alignment.CenterHorizontally)
                                .widthIn(max = if (compact) 668.dp else 804.dp)
                                .padding(
                                    horizontal = if (compact) 24.dp else 12.dp,
                                    vertical = 8.dp,
                                )
                                .testTag("conversation-composer")
                                .onGloballyPositioned {
                                    sendFlights.composerTop = it.positionInRoot().y
                                }
                                // Text selection and editing own horizontal gestures in the
                                // composer.
                                .pointerInput(Unit) {
                                    detectHorizontalDragGestures { _, _ -> }
                                },
                            shape = RoundedCornerShape(if (compact) 30.dp else 24.dp),
                            shadowElevation = 6.dp,
                            border =
                                androidx.compose.foundation.BorderStroke(
                                    1.dp,
                                    MaterialTheme.colorScheme.primary.copy(
                                        alpha = if (writing) 0.48f else 0.24f
                                    ),
                                ),
                            // Keep the draft legible over the unfiltered history.
                            color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        ) {
                            Column(Modifier.padding(4.dp)) {
                                // Queued follow-ups open the composer itself, sharing its
                                // border and corners.
                                if (pending.isNotEmpty()) {
                                    QueueStrip(
                                        pending,
                                        chat
                                            ?.questions
                                            .orEmpty()
                                            .filter { q -> q.fields.any { it.secret } }
                                            .map { it.id }
                                            .toSet(),
                                        queueExpanded,
                                        { queueExpanded = !queueExpanded },
                                        busy = state.busy,
                                        canSteer = active,
                                        paused = chat?.paused == true,
                                        edit = ::edit,
                                        steer = ::steerQueued,
                                        remove = { removing = it },
                                        togglePause = { chat?.let(::togglePause) },
                                        readOnly = readOnly,
                                        models = state.modelCatalog("codex").models,
                                        attachments = {
                                            MessageAttachments(
                                                vm,
                                                it,
                                                Modifier.padding(top = 8.dp),
                                                alignment = Alignment.Start,
                                            )
                                        },
                                    )
                                    HorizontalDivider(
                                        Modifier.padding(horizontal = 12.dp),
                                        color = MaterialTheme.colorScheme.outlineVariant,
                                    )
                                }
                                if (id == null && !noAgent)
                                    ComposerTarget(
                                        agentName,
                                        agent,
                                        state.knownProjects,
                                        project,
                                        open = choosingTarget,
                                        enabled = createdId == null && !state.busy,
                                    ) {
                                        choosingTarget = !choosingTarget
                                    }
                                if (planBlocked)
                                    Text(
                                        if (planAllowed)
                                            "Le mode Plan nécessite Codex, Claude Code ou Antigravity. Choisissez un assistant compatible ou désactivez Plan pour une demande ordinaire."
                                        else
                                            "Plan est désactivé pour cette installation. Activez-le dans les paramètres ou désactivez Plan pour une demande ordinaire.",
                                        Modifier.padding(horizontal = 12.dp, vertical = 6.dp)
                                            .testTag("plan-unavailable"),
                                        color = MaterialTheme.colorScheme.error,
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                if (attachments.isNotEmpty() || rejected.isNotEmpty())
                                    ComposerAttachments(
                                        vm,
                                        attachments,
                                        rejected,
                                        uploadProgress,
                                        uploadErrors,
                                        remove = ::removeAttachment,
                                        dismiss = { key ->
                                            rejected = rejected.filter { it.id != key }
                                        },
                                    )
                                if (editing != null)
                                    Row {
                                        Text(
                                            "Modifier le message en attente",
                                            Modifier.weight(1f),
                                        )
                                        TextButton(onClick = ::clearDraft) { Text("Annuler") }
                                    }
                                if (showSkills)
                                    SkillSuggestions(
                                        suggestions,
                                        mention!!.query,
                                        skillOptions.isNotEmpty(),
                                        { scope ->
                                            if (scope == "global") "Global"
                                            else
                                                state.projects.find { it.id == scope }?.name
                                                    ?: "Projet"
                                        },
                                    ) { skill ->
                                        val inserted =
                                            insertSkill(
                                                TextFieldValue(draft, composer.selection),
                                                mention,
                                                skill.name,
                                            )
                                        composer.edit {
                                            replace(0, length, inserted.text)
                                            selection = inserted.selection
                                        }
                                    }
                                val lifecycle = LocalLifecycleOwner.current.lifecycle
                                LaunchedEffect(
                                    lifecycle,
                                    composerEnabled,
                                    composerFocusRequest,
                                ) {
                                    val focusNew =
                                        id == null && focusedComposerRequest != composerFocusRequest
                                    if (composerEnabled && focusNew) {
                                        lifecycle.withResumed {
                                            if (composerFocus.requestFocus()) {
                                                focusedComposerRequest = composerFocusRequest
                                            }
                                        }
                                    }
                                }
                                val spacing by
                                    androidx.compose.animation.core.animateDpAsState(
                                        if (compact) (-48).dp else 0.dp,
                                        animationSpec = settle(motionAllowed() && isLive()),
                                        label = "composer disclosure",
                                    )
                                Column(verticalArrangement = Arrangement.spacedBy(spacing)) {
                                    BasicTextField(
                                        composer,
                                        Modifier.fillMaxWidth()
                                            .padding(horizontal = if (compact) 48.dp else 0.dp)
                                            .focusRequester(composerFocus)
                                            .onFocusChanged { if (it.isFocused) beginWriting() }
                                            // Images pasted or inserted from the keyboard join
                                            // the
                                            // attachments.
                                            .contentReceiver { content ->
                                                val images = pastedImages(content)
                                                attach(images.uris, images.mediaType)
                                                images.rest
                                            }
                                            .heightIn(min = 48.dp)
                                            .padding(
                                                top = 12.dp,
                                                bottom = if (compact) 12.dp else 4.dp,
                                                start = if (compact) 0.dp else 12.dp,
                                                end = if (compact) 0.dp else 12.dp,
                                            ),
                                        textStyle =
                                            MaterialTheme.typography.bodyLarge.copy(
                                                color = MaterialTheme.colorScheme.onSurface,
                                                textAlign =
                                                    if (compact) TextAlign.Center
                                                    else TextAlign.Start,
                                            ),
                                        cursorBrush =
                                            androidx.compose.ui.graphics.SolidColor(
                                                MaterialTheme.colorScheme.primary
                                            ),
                                        inputTransformation = InputTransformation.maxLength(50000),
                                        keyboardOptions = InputKeyboards.Sentences,
                                        outputTransformation =
                                            SkillMentionHighlight(
                                                skillNames,
                                                skillMentionStyle(),
                                            ),
                                        lineLimits =
                                            TextFieldLineLimits.MultiLine(
                                                maxHeightInLines = if (compact) 1 else 4
                                            ),
                                        enabled = composerEnabled,
                                        decorator = { inner ->
                                            Box {
                                                if (draft.isEmpty())
                                                    Text(
                                                        // Any message cancels a pending wait,
                                                        // paused or not.
                                                        if (compact) "Écrire à $agentName…"
                                                        else if (readOnly || noAgent)
                                                            "Réservé aux personnes ayant accès à cet agent"
                                                        else if (planRequested)
                                                            "Que faut-il planifier ? Rien ne sera modifié"
                                                        else if (held)
                                                            if (liveWakeup(chat) != null)
                                                                "Ajouter à la file — annule l’attente"
                                                            else "Ajouter à la file…"
                                                        else if (liveWakeup(chat) != null)
                                                            "Répondre maintenant annule l’attente"
                                                        else if (diskWait != null)
                                                            "Ajouter un message…"
                                                        else if (steers)
                                                            "Écrire à l’agent pendant qu’il travaille…"
                                                        else if (active) "Ajouter un message…"
                                                        else if (id == null)
                                                            "Que doit faire $agentName ?" +
                                                                if (skillOptions.isNotEmpty())
                                                                    " $ pour les skills"
                                                                else ""
                                                        else if (skillOptions.isNotEmpty())
                                                            "Votre message… $ pour les skills"
                                                        else "Votre message…",
                                                        modifier = Modifier.fillMaxWidth(),
                                                        maxLines =
                                                            if (compact) 1 else Int.MAX_VALUE,
                                                        overflow = TextOverflow.Ellipsis,
                                                        textAlign =
                                                            if (compact) TextAlign.Center
                                                            else TextAlign.Start,
                                                        color =
                                                            MaterialTheme.colorScheme
                                                                .onSurfaceVariant,
                                                    )
                                                inner()
                                            }
                                        },
                                    )
                                    // Message first, then one toolbar: attach,
                                    // agent/model/effort,
                                    // send.
                                    Row(
                                        Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        // Files and the assistant only go with a message, which
                                        // needs access to the agent.
                                        ActionIcon(
                                            "Joindre",
                                            CairnIcons.Plus,
                                            !state.busy &&
                                                !readOnly &&
                                                !noAgent &&
                                                attachments.size < 8,
                                        ) {
                                            attaching = true
                                        }
                                        if (attaching)
                                            AttachSheet(
                                                remaining = 8 - attachments.size,
                                                attach = { uris, staged ->
                                                    attach(uris, staged = staged)
                                                },
                                            ) {
                                                attaching = false
                                            }
                                        if (compact) Spacer(Modifier.weight(1f))
                                        else
                                            Box(Modifier.weight(1f).padding(end = 4.dp)) {
                                                ModelPicker(
                                                    state.modelCatalog(chosenProvider),
                                                    model,
                                                    reasoning,
                                                    defaultModel,
                                                    defaultReasoning,
                                                    inherit = inheritedAssistant != null,
                                                    conversationDefault = inheritConversation,
                                                    enabled = !state.busy && !readOnly && !noAgent,
                                                    refresh = {
                                                        vm.refreshModels(chosenProvider)
                                                    },
                                                    provider = chosenProvider,
                                                    changeProvider = ::chooseProvider,
                                                    onOpen = { writing = true },
                                                    switching = switchingProvider,
                                                    speed = speed,
                                                    defaultSpeed = defaultSpeed,
                                                    changeSpeed = { speed = it },
                                                    onReasoningIntent = ::setResumeReasoningIntent,
                                                    catalogs = state.modelCatalogs,
                                                    searchCatalog = { vm.refreshModels(it) },
                                                    savedProvider =
                                                        editedProvider ?: currentProvider,
                                                    refreshCatalog = {
                                                        vm.refreshModels(
                                                            it,
                                                            availabilityOnly = true,
                                                        )
                                                    },
                                                    openConnections =
                                                        openConnections.takeIf {
                                                            state.isOwner
                                                        },
                                                ) { m, r ->
                                                    model = m
                                                    reasoning = r
                                                }
                                            }
                                        if (!compact && (planAllowed || planRequested))
                                            FilterChip(
                                                planRequested,
                                                { planning = !planning },
                                                label = { Text("Plan") },
                                                modifier =
                                                    Modifier.padding(end = 4.dp)
                                                        .testTag("plan-toggle"),
                                                enabled =
                                                    !state.busy && (planAvailable || planning),
                                                leadingIcon = {
                                                    Icon(
                                                        CairnIcons.Tasks,
                                                        null,
                                                        Modifier.size(16.dp),
                                                    )
                                                },
                                            )
                                        val canSend =
                                            !planBlocked &&
                                                !state.busy &&
                                                !readOnly &&
                                                !noAgent &&
                                                rejected.isEmpty() &&
                                                uploadProgress.isEmpty() &&
                                                (draft.isNotBlank() || attachments.isNotEmpty()) &&
                                                (id == null || chat != null) &&
                                                live.error == null
                                        // Without access a leftover draft cannot be sent, so
                                        // stopping stays offered.
                                        val hasDraft =
                                            draft.isNotBlank() || attachments.isNotEmpty()
                                        // During a reply, sending joins the agent's turn; the
                                        // clock queues the message for the next one.
                                        if (steers && editing == null && hasDraft && !readOnly)
                                            RoundAction(
                                                "Envoyer après ce tour",
                                                CairnIcons.Clock,
                                                container =
                                                    MaterialTheme.colorScheme.primaryContainer,
                                                content =
                                                    MaterialTheme.colorScheme.onPrimaryContainer,
                                                outlined = false,
                                                size = 40.dp,
                                                enabled = canSend,
                                            ) {
                                                send("queue")
                                            }
                                        if (
                                            (chat?.execution?.stoppable == true ||
                                                chat?.wakeup != null) && (!hasDraft || readOnly)
                                        )
                                            RoundAction(
                                                "Arrêter",
                                                CairnIcons.StopSolid,
                                                content = signal.attention,
                                                size = 40.dp,
                                                enabled = !state.busy,
                                            ) {
                                                stopping = true
                                            }
                                        else if (canFoldComposer && (compact || !hasDraft))
                                            IconButton(
                                                onClick = {
                                                    if (compact) {
                                                        beginWriting()
                                                        composerFocus.requestFocus()
                                                    } else closeComposer()
                                                },
                                                modifier = Modifier.testTag("composer-disclosure"),
                                            ) {
                                                Icon(
                                                    CairnIcons.Down,
                                                    if (compact) "Développer la saisie"
                                                    else "Réduire la saisie",
                                                    Modifier.size(20.dp)
                                                        .rotate(if (compact) 180f else 0f),
                                                )
                                            }
                                        else
                                            IconButton(
                                                onClick = {
                                                    send(
                                                        if (editing != null) editedMode
                                                        else if (steers) "steer" else "queue"
                                                    )
                                                },
                                                enabled = canSend,
                                                modifier =
                                                    Modifier.size(48.dp)
                                                        .testTag("conversation-send"),
                                            ) {
                                                // Keep the native touch target generous while
                                                // the
                                                // visible
                                                // button stays discreet alongside the message
                                                // field.
                                                Surface(
                                                    Modifier.size(40.dp)
                                                        .testTag("conversation-send-face"),
                                                    shape =
                                                        androidx.compose.foundation.shape
                                                            .CircleShape,
                                                    color =
                                                        if (canSend)
                                                            MaterialTheme.colorScheme.primary
                                                        else
                                                            MaterialTheme.colorScheme.onSurface
                                                                .copy(alpha = 0.10f),
                                                    contentColor =
                                                        if (canSend)
                                                            MaterialTheme.colorScheme.onPrimary
                                                        else
                                                            MaterialTheme.colorScheme.onSurface
                                                                .copy(alpha = 0.38f),
                                                ) {
                                                    Box(
                                                        Modifier.fillMaxSize(),
                                                        contentAlignment = Alignment.Center,
                                                    ) {
                                                        Icon(
                                                            if (editing != null) Icons.Default.Check
                                                            else if (!steers && (active || held))
                                                                Icons.Default.Add
                                                            else CairnIcons.Up,
                                                            if (editing != null) "Modifier"
                                                            else if (steers) "Envoyer maintenant"
                                                            else if (active || held)
                                                                "Ajouter à la file"
                                                            else "Envoyer",
                                                            Modifier.size(18.dp),
                                                        )
                                                    }
                                                }
                                            }
                                    }
                                }
                            }
                        }
                    }
            }
            asking?.let { selected ->
                val current = questions.find { it.id == selected.id }
                if (current == null || readOnly)
                    LaunchedEffect(selected.id, readOnly) { asking = null }
                else
                    QuestionDialog(
                        vm,
                        state,
                        current,
                        questions,
                        { asking = it },
                        suspended = chat?.exclusiveSuspended == true,
                    ) {
                        asking = null
                    }
            }
            if (side.open && chat != null)
                SideQuestionScreen(
                    vm,
                    state,
                    if (readOnly) chat.copy(canAskSideQuestion = false) else chat,
                    side,
                    timeline = live.entries,
                    fromPanel = panelOpen,
                    closePanel = { panelOpen = false },
                ) { itemId, replyEventId ->
                    // Follow a side question back to its reply in the history.
                    val index = timeline.indexOfFirst { entry ->
                        entry.message &&
                            entry.card?.let { card ->
                                (card.content as? build.cairn.contracts.TimelineContent.B)
                                    ?.itemId == itemId &&
                                    (replyEventId == null ||
                                        replyEventId in card.position..card.source)
                            } == true
                    }
                    if (index >= 0) {
                        panelOpen = false
                        followGesture.syncFollow(false)
                        follow = false
                        sideScope.launch {
                            if (inputMode.inputMode == InputMode.Keyboard) {
                                // Return keyboard focus to a stable control before scrolling.
                                withFrameNanos {}
                                runCatching { sideFocusFallback.requestFocus() }
                            }
                            listState.animateScrollToItem(index + if (id == null) 1 else 0)
                        }
                    } else side.unreachable(itemId, replyEventId)
                }
            if (showLive && chat?.lifecycle == "active" && state.isOwner)
                key(chat.id) { LiveSessions({ vm.api }, chat.id) { showLive = false } }
            if (sharing && chat != null && state.isOwner)
                ConversationSharingDialog(vm, chat.id) { sharing = false }
            if (forking && chat != null && !readOnly) {
                val points =
                    remember(live.entries) {
                        live.entries
                            .asReversed()
                            .filter { it.canForkHere() }
                            .map { card ->
                                val speaker = if (card.userMessage) "Vous" else "Agent"
                                val preview = card.messageText().take(80).ifBlank { "Pièce jointe" }
                                card.source to "$speaker · $preview"
                            }
                    }
                var expanded by remember { mutableStateOf(false) }
                val request = remember(point) { UUID.randomUUID().toString() }
                AlertDialog(
                    onDismissRequest = { if (!state.busy) forking = false },
                    title = { Text("Forker la conversation") },
                    text = {
                        Column {
                            Text(
                                "Copier les messages livrés et les réponses terminées avec le même agent et le même projet. La session et l’espace de travail seront neufs, avec les réglages de l’agent. Les fichiers et les tâches restent ici."
                            )
                            Text("Copier jusqu’au message")
                            Box {
                                TextButton({ expanded = true }, enabled = !state.busy) {
                                    Text(
                                        points.find { it.first == point }?.second
                                            ?: "Dernier message"
                                    )
                                }
                                DropdownMenu(expanded, { expanded = false }) {
                                    DropdownMenuItem(
                                        { Text("Dernier message") },
                                        {
                                            point = null
                                            expanded = false
                                        },
                                    )
                                    points.forEach { (source, label) ->
                                        DropdownMenuItem(
                                            { Text(label) },
                                            {
                                                point = source
                                                expanded = false
                                            },
                                        )
                                    }
                                }
                            }
                            if (!state.error.isNullOrBlank())
                                Text(state.error.orEmpty(), color = MaterialTheme.colorScheme.error)
                        }
                    },
                    dismissButton = {
                        TextButton({ forking = false }, enabled = !state.busy) { Text("Annuler") }
                    },
                    confirmButton = {
                        TextButton(
                            {
                                vm.perform {
                                    val fork =
                                        api.forkChat(
                                            ForkChatInput(
                                                chatId = chat.id,
                                                eventId = point,
                                                requestId = request,
                                            )
                                        )
                                    Analytics.track("conversation_forked")
                                    forking = false
                                    openChat(fork.id)
                                }
                            },
                            enabled = !state.busy,
                        ) {
                            Text("Forker")
                        }
                    },
                )
            }
            if (renaming && chat != null)
                ConversationRename(chat.title, state.busy, state.error, { renaming = false }) {
                    title,
                    current,
                    found ->
                    vm.perform {
                        // Messages and turns change the revision too, and the live conversation
                        // can trail it: a revision that moves between reading and renaming is
                        // read once more.
                        suspend fun rename(retry: Boolean) {
                            val latest = api.getChat(ChatInput(chatId = chat.id))
                            if (latest.title != current) return found(latest.title)
                            try {
                                api.renameChat(
                                    RenameChatInput(
                                        chatId = chat.id,
                                        revision = latest.revision,
                                        title = title,
                                    )
                                )
                                renaming = false
                            } catch (e: ApiException) {
                                if (retry && e.status == 409) rename(false) else throw e
                            }
                        }
                        rename(true)
                    }
                }
            if (compacting && chat != null && !readOnly)
                Confirm(
                    "Compacter le contexte de l’agent ?",
                    "L’agent résume son contexte antérieur pour libérer de la place dans sa fenêtre, en utilisant son modèle comme pour un court tour. Tous les messages restent visibles ici ; ceux envoyés entre-temps attendent la fin de la compaction.",
                    state.busy,
                    state.error,
                    { compacting = false },
                ) {
                    vm.perform {
                        api.compactChat(ChatInput(chatId = chat.id))
                        compacting = false
                    }
                }
            if (stopping && chat != null)
                Confirm(
                    "Arrêter l’agent ?",
                    "La conversation sera mise en pause et toutes ses tâches déléguées en cours seront arrêtées. Le travail déjà effectué sera conservé.",
                    state.busy,
                    state.error,
                    { stopping = false },
                ) {
                    vm.perform {
                        api.stopChat(ChatInput(chatId = chat.id))
                        Analytics.track("conversation_run_stopped")
                        stopping = false
                    }
                }
            removing?.let { message ->
                Confirm(
                    "Retirer ce message ?",
                    "Il sera supprimé de la file d’attente.",
                    state.busy,
                    state.error,
                    { removing = null },
                ) {
                    vm.perform {
                        api.deleteChatMessage(
                            ChatMessageReference(chatId = message.chatId, messageId = message.id)
                        )
                        removing = null
                    }
                }
            }
        }
    }
}

/**
 * A conversation never read before opens on the outline of one, under the header the Fil names, as
 * on the web, instead of a centred spinner.
 */
@Composable
internal fun OpeningOutline(status: String, modifier: Modifier = Modifier) {
    val pulse = rememberInfiniteTransition(label = "opening")
    val alpha by
        pulse.animateFloat(
            0.45f,
            1f,
            infiniteRepeatable(tween(900), RepeatMode.Reverse),
            label = "opening-alpha",
        )
    val shade = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = alpha)
    Column(
        modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.Bottom),
    ) {
        Box(
            Modifier.align(Alignment.End)
                .fillMaxWidth(0.45f)
                .height(44.dp)
                .background(shade, RoundedCornerShape(18.dp))
        )
        for (width in listOf(0.2f, 0.8f, 0.6f)) Box(
            Modifier.fillMaxWidth(width).height(14.dp).background(shade, RoundedCornerShape(4.dp))
        )
        Text(
            status,
            Modifier.fillMaxWidth().padding(top = 8.dp),
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
    }
}

private const val FIRST_MESSAGE_HANDOFF_MS = 5000L

/**
 * A new conversation rises as one, its first message and the agent thinking under it, from the
 * composer to the top, where the reply is written.
 */
private fun Modifier.firstMessageRise(list: LazyListState, progress: () -> Float) = graphicsLayer {
    val amount = progress()
    if (amount > 0f) {
        val info = list.layoutInfo
        val bottom = info.visibleItemsInfo.lastOrNull()?.let { it.offset + it.size } ?: 0
        translationY = (info.viewportEndOffset - bottom).coerceAtLeast(0) * amount
        alpha = 1f - 0.5f * amount
    }
}

@Composable
internal fun ConversationTechnicalDetailsSection(execution: ConversationExecution) {
    var expanded by rememberSaveable(execution.chatId) { mutableStateOf(false) }
    TextButton(
        onClick = { expanded = !expanded },
        modifier = Modifier.testTag("conversation-technical-details-toggle"),
        contentPadding = PaddingValues(horizontal = 0.dp, vertical = 4.dp),
    ) {
        Text("Détails techniques")
        Spacer(Modifier.width(4.dp))
        Icon(
            CairnIcons.Down,
            contentDescription = if (expanded) "Masquer" else "Afficher",
            modifier =
                Modifier.size(18.dp).graphicsLayer { rotationZ = if (expanded) 180f else 0f },
        )
    }
    if (!expanded) return

    val accessSummary =
        execution.snapshot?.agent?.let { snapshotAgent ->
            buildList {
                    add(snapshotAgent.access.sandbox)
                    if (execution.isolated) add("isolé")
                    if (snapshotAgent.timeoutMinutes > 0)
                        add("${snapshotAgent.timeoutMinutes} min max")
                }
                .filter { it.isNotBlank() }
                .joinToString(" · ")
        } ?: if (execution.isolated) "Espace isolé" else ""

    val revisions =
        execution.workspaces.mapNotNull { workspace ->
            val revision = workspace.revision?.takeIf { it.isNotBlank() } ?: return@mapNotNull null
            val projectName =
                execution.snapshot?.projects?.find { it.id == workspace.projectId }?.name
                    ?: workspace.projectId
            projectName to revision.take(12)
        }

    val skills = execution.snapshot?.skills.orEmpty().map { it.name }.filter { it.isNotBlank() }

    val usageEntries =
        execution.usage.orEmpty().mapNotNull { (key, element) ->
            val primitive = element as? JsonPrimitive ?: return@mapNotNull null
            if (primitive.isString) return@mapNotNull null
            val longValue = primitive.longOrNull
            val doubleValue = primitive.doubleOrNull ?: return@mapNotNull null
            if (doubleValue <= 0.0) return@mapNotNull null
            val label = key.replace('_', ' ').replace('-', ' ')
            val formatted =
                if (longValue != null && longValue.toDouble() == doubleValue)
                    java.text.NumberFormat.getIntegerInstance(java.util.Locale.US).format(longValue)
                else
                    java.text.NumberFormat.getNumberInstance(java.util.Locale.US)
                        .format(doubleValue)
            label to formatted
        }

    Panel {
        Column(
            Modifier.fillMaxWidth().testTag("conversation-technical-details"),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            execution.accountName
                ?.takeIf { it.isNotBlank() }
                ?.let { Text("Compte : $it", style = MaterialTheme.typography.bodySmall) }
            Text("Durée : ${duration(execution)}", style = MaterialTheme.typography.bodySmall)
            Text(
                buildString {
                    append("Créée : ${date(execution.createdAt)}")
                    execution.startedAt?.let { append("\nDébut : ${date(it)}") }
                    execution.finishedAt?.let { append("\nFin : ${date(it)}") }
                },
                style = MaterialTheme.typography.bodySmall,
            )
            if (accessSummary.isNotBlank())
                Text("Exécution : $accessSummary", style = MaterialTheme.typography.bodySmall)
            if (revisions.isNotEmpty()) {
                Text(
                    if (revisions.size == 1) "Commit de départ" else "Commits de départ",
                    style = MaterialTheme.typography.labelMedium,
                )
                revisions.forEach { (projectName, revision) ->
                    Code(if (revisions.size > 1) "$projectName · $revision" else revision)
                }
            }
            if (skills.isNotEmpty())
                Text(
                    "Skills figés : ${skills.joinToString()}",
                    style = MaterialTheme.typography.bodySmall,
                )
            if (usageEntries.isNotEmpty()) {
                Text("Usage", style = MaterialTheme.typography.labelMedium)
                usageEntries.forEach { (label, value) ->
                    Text("$label : $value", style = MaterialTheme.typography.bodySmall)
                }
            }
            execution.workspace
                ?.takeIf { it.isNotBlank() }
                ?.let { workspace ->
                    Text("Espace de travail", style = MaterialTheme.typography.labelMedium)
                    Code(workspace)
                }
            Code("Conversation : ${execution.chatId}")
            execution.sessionId
                ?.takeIf { it.isNotBlank() }
                ?.let { sessionId -> Code("Session : $sessionId") }
        }
    }
}

// A stopped draft settles on a later event than the last text snapshot.
private fun TimelineCard.canForkHere(): Boolean =
    when (val item = content) {
        is build.cairn.contracts.TimelineContent.A -> true
        is build.cairn.contracts.TimelineContent.B ->
            item.state == "done" && source == revision && item.echo != true
        else -> false
    }

private val MessageActionsHeight = 35.dp

@Composable
private fun MessageActions(card: TimelineCard, canFork: Boolean, fork: (Long) -> Unit) {
    val context = androidx.compose.ui.platform.LocalContext.current
    val text = card.messageText()
    val showFork = canFork && card.canForkHere()
    if (text.isEmpty() && !showFork) return

    CompositionLocalProvider(
        LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.8f)
    ) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = MessageActionsHeight).padding(top = 3.dp),
            horizontalArrangement = if (card.userMessage) Arrangement.End else Arrangement.Start,
        ) {
            if (text.isNotEmpty()) {
                var copied by remember(card.source) { mutableStateOf(false) }
                if (copied)
                    LaunchedEffect(Unit) {
                        kotlinx.coroutines.delay(2000)
                        copied = false
                    }
                ActionIcon(
                    if (copied) "Message copié" else "Copier le message",
                    if (copied) Icons.Default.Check else CairnIcons.Copy,
                    compact = true,
                ) {
                    context
                        .getSystemService(android.content.ClipboardManager::class.java)
                        .setPrimaryClip(android.content.ClipData.newPlainText("Message", text))
                    copied = true
                }
            }
            if (showFork) {
                ActionIcon(
                    "Forker à partir de ce message",
                    CairnIcons.Branch,
                    compact = true,
                ) {
                    fork(card.source)
                }
            }
        }
    }
}
