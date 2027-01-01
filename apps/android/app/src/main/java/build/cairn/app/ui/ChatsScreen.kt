@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package build.cairn.app.ui

import android.Manifest
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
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
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.maxLength
import androidx.compose.foundation.text.input.then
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.compose.currentStateAsState
import androidx.lifecycle.withResumed
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.app.system.ChatAddress
import build.cairn.app.system.FollowService
import build.cairn.app.system.OpenConversation
import build.cairn.app.system.chatNoticeTitle
import build.cairn.app.system.clearChatNotifications
import build.cairn.app.system.followable
import build.cairn.contracts.ChatFallback
import build.cairn.contracts.ChatInput
import build.cairn.contracts.ChatMessageReference
import build.cairn.contracts.EditChatMessage
import build.cairn.contracts.EditChatMessageInput
import build.cairn.contracts.ForkChatInput
import build.cairn.contracts.PlanApproval
import build.cairn.contracts.RenameChatInput
import build.cairn.contracts.ResolveChatDeliveryInput
import build.cairn.contracts.ResumeChatInput
import build.cairn.contracts.ResumeChatWaitInput
import build.cairn.contracts.ResumeExecutionSelection
import build.cairn.contracts.SetChatPausedInput
import build.cairn.contracts.UpdateChatGoalInput
import build.cairn.contracts.compactChat
import build.cairn.contracts.deleteChatArtifacts
import build.cairn.contracts.deleteChatMessage
import build.cairn.contracts.editChatMessage
import build.cairn.contracts.forkChat
import build.cairn.contracts.getChat
import build.cairn.contracts.renameChat
import build.cairn.contracts.resolveChatDelivery
import build.cairn.contracts.resumeChat
import build.cairn.contracts.resumeChatWait
import build.cairn.contracts.setChatPaused
import build.cairn.contracts.stopChat
import build.cairn.contracts.updateChatFollowup
import build.cairn.contracts.updateChatGoal
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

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
    /** Leaves for one of the workspace's tabs. */
    openTab: (String) -> Unit = {},
    /** The project the Fil shows, which this conversation's drawer shares. */
    filProject: String? = null,
    chooseFilProject: (String?) -> Unit = {},
    draftKey: String = checkNotNull(id),
    /** Identifies a new conversation page as the writer of its draft. */
    page: String = "",
    openDraft: (String) -> Unit = {},
    openCandidate: (String) -> Unit = openChat,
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
    val comparisonTrial = chat?.isComparisonTrial == true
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
    val savedTarget =
        savedDraft.target?.takeIf {
            id == null && (savedDraft.kept || vm.hasComposerTools(draftKey))
        }
    // A conversation opened on the message just sent has nothing to show while it connects.
    val firstMessage =
        remember(id) {
            id?.let { vm.firstMessages[it] }
                ?.takeIf { System.currentTimeMillis() - it.openedAt < FIRST_MESSAGE_HANDOFF_MS }
        }
    val composer =
        rememberSaveable(id, vm.draftScope, saver = ComposerState.saver(firstMessage?.message)) {
            ComposerState(
                if (savedTarget != null) savedDraft
                else
                    savedDraft.copy(
                        target = ConversationTarget(initialAgent, initialProject),
                        created = null,
                        agentProposed = proposeAgent,
                    ),
                firstMessage?.message,
            )
        }
    val synced = live.synced && !live.catchingUp
    // If the stream wins the race against the POST, recheck after acknowledgement.
    val moving = chat?.codingAgentSwitch != null
    LaunchedEffect(synced, chat?.execution, moving, composer.acceptedMessage) {
        if (synced) chat?.execution?.let { Analytics.observeTurn(it, moving) }
    }
    // The member's agents may load after the new conversation opened, and a kept message may be
    // meant for an agent deleted since.
    LaunchedEffect(state.usableAgents, state.agents, id) {
        val deleted = state.agents.isNotEmpty() && state.agents.none { it.id == composer.agent }
        if (id == null && (deleted || !canUseAgent(state.usableAgents, composer.agent))) {
            // One this page was opened for, as by its shortcut, is never replaced in silence.
            if (
                savedTarget == null && composer.agent.isNotEmpty() && composer.agent == initialAgent
            )
                vm.notify("Cet agent n’est plus accessible.")
            composer.changeAgent(proposedAgent(state, composer.project), state.agents)
            // The conversation already created belongs to the agent that is gone.
            composer.createdId = null
        }
    }
    // The server refuses a project the chosen agent may not use.
    LaunchedEffect(state.agents, state.knownProjects, composer.agent, id) {
        if (
            id == null &&
                state.agents.any { it.id == composer.agent } &&
                state.knownProjects != null
        ) {
            val refused =
                allowedProject(
                    state.agents,
                    state.knownProjects,
                    composer.agent,
                    composer.project,
                ) != composer.project
            // A conversation already created keeps its agent.
            if (composer.agentProposed && refused && composer.createdId == null)
                composer.changeAgent(proposedAgent(state, composer.project), state.agents)
            composer.agentProposed = false
            composer.project =
                allowedProject(state.agents, state.knownProjects, composer.agent, composer.project)
        }
    }
    var dismissedMention by remember(id) { mutableStateOf<Int?>(null) }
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
    var followupEditor by remember(id) { mutableStateOf<FollowupEditor?>(null) }
    var dictating by remember(draftKey) { mutableStateOf(false) }
    var attaching by rememberSaveable(id) { mutableStateOf(false) }
    var follow by rememberSaveable(id) { mutableStateOf(true) }
    var showLive by rememberSaveable(id) { mutableStateOf(false) }
    var reviewing by remember(id) { mutableStateOf(false) }
    var panelOpen by rememberSaveable(id) { mutableStateOf(false) }
    fun openPanel() {
        Analytics.track("conversation_panel_opened")
        panelOpen = true
    }
    var queueExpanded by rememberSaveable(id) { mutableStateOf(false) }
    var compacting by remember(id) { mutableStateOf(false) }
    var github by rememberSaveable(id) { mutableStateOf(false) }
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
    val handedOff = firstMessage != null
    // A new conversation's first message rises from the composer to the top, where the reply is
    // written, while the introduction gives way; the conversation then opens at the same place.
    val launching = id == null && composer.outgoing != null
    val rise = remember(id) { Animatable(0f) }
    // A later message flies from the composer to its place in the conversation.
    // Navigation already displays the saved page and collects its stream at STARTED.
    // Keep the preview baseline when the enter transition finishes at RESUMED.
    val chatLifecycle = LocalLifecycleOwner.current.lifecycle.currentStateAsState().value
    val visible = chatLifecycle.isAtLeast(Lifecycle.State.STARTED)
    val shown = chatLifecycle.isAtLeast(Lifecycle.State.RESUMED)
    val context = LocalContext.current
    // What this page shows needs no notification, and says what earlier ones announced.
    DisposableEffect(id, shown) {
        if (id != null && shown) {
            OpenConversation.chatId = id
            clearChatNotifications(context, id)
        }
        onDispose { if (OpenConversation.chatId == id) OpenConversation.chatId = null }
    }
    val followed by FollowService.followed.collectAsStateWithLifecycle()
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
    val draftPage = page.takeIf { id == null }
    val visualPicker =
        key(draftKey, draftScope) { rememberVisualPicker(vm, draftKey, draftScope, composer) }
    val visual = vm.visualDraft?.takeIf { it.draftKey == draftKey && vm.draftScope == draftScope }
    val reviewingDraft = vm.dictations[draftKey] != null || visual != null
    fun persistDraft() = composer.persist(vm, draftKey, draftScope, draftPage)
    SideEffect {
        if (id != null && chatDeletionConfirmed(chat, live)) vm.discardDeletedChatDraft(id)
        persistDraft()
    }
    val open = remember { AtomicBoolean(true) }
    DisposableEffect(draftKey) {
        open.set(true)
        onDispose {
            open.set(false)
            composer.review.clear()
            persistDraft()
        }
    }
    LaunchedEffect(chat?.messages, chat?.resolvedDeliveryIds, live.entries) {
        composer.outgoing = optimisticMessage(composer.outgoing, chat, live.entries)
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
    // A quiet stream must also remove a usage warning when its window ends.
    var lastReset by remember(id) { mutableLongStateOf(0L) }
    val nextReset =
        remember(live.entries, lastReset) {
            val now = System.currentTimeMillis()
            live.entries
                .minOfOrNull { card ->
                    val notice = (card.content as? build.cairn.contracts.TimelineContent.C)?.notice
                    notice?.usageResetAt(now) ?: Long.MAX_VALUE
                }
                ?.takeUnless { it == Long.MAX_VALUE }
        }
    LaunchedEffect(nextReset) {
        if (nextReset != null) {
            delay(nextReset - System.currentTimeMillis())
            lastReset = System.currentTimeMillis()
        }
    }
    val history =
        remember(
            lastReset,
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
    fun follow(chat: Chat) {
        val address =
            ChatAddress(
                vm.api.origin.toString(),
                state.session.account?.id.orEmpty(),
                vm.api.installationId.orEmpty(),
                chat.id,
            )
        FollowService.start(
            context,
            address,
            chatNoticeTitle(chat),
            mayAnswer = !readOnly,
        )
        vm.notify("Suivie dans vos notifications jusqu’à la fin de sa réponse.")
    }
    val followPermission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
            if (notificationsAllowed(context)) chat?.let(::follow)
            else vm.notify("Autorisez les notifications dans Android pour suivre un agent.")
        }

    val canFork =
        chat != null &&
            chat.isComparison != true &&
            chat.lifecycle == "active" &&
            canUseAgent(state.usableAgents, chat.agentId)

    LaunchedEffect(readOnly) {
        if (readOnly) compacting = false
    }

    // A member the owner has not yet given any agent cannot start a conversation.
    val noAgent = id == null && state.usableAgents?.isEmpty() == true
    // Upload progress belongs to one page, but the reservation covers every restored
    // copy until persistence reconciles the acknowledgement. Recheck late callbacks too.
    fun submitting() =
        draftKey in vm.sendingDrafts || vm.receiptFor(draftKey, composer.submissionId) != null
    fun canChangeDraft() = !vm.state.value.busy && !submitting()
    val draftEnabled = !state.busy && !submitting()
    val composerEnabled = draftEnabled && !readOnly && !noAgent
    val composerFocus = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    var writing by rememberSaveable(id) { mutableStateOf(false) }
    var choosingTarget by rememberSaveable(id) { mutableStateOf<TargetChoice?>(null) }
    val targetFocus = remember { TargetChoice.entries.associateWith { FocusRequester() } }
    // The choice leaves with the row a keyboard was on, which goes back to its chip. A mouse
    // press has already taken the focus from the text, and a finger leaves it there.
    fun targetChosen() {
        choosingTarget?.let { targetFocus.getValue(it).requestFocus() }
        choosingTarget = null
    }
    var focusedComposerRequest by rememberSaveable(id) { mutableIntStateOf(-1) }
    val timeline = remember(history, chats) { history.followingDelegations(chats) }
    val currentTimeline by rememberUpdatedState(timeline)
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
            savedPath ?: "/chats/stream",
            live,
            listState,
            follow,
            rendering,
        ) {
            follow = it
        }
    val loadOlder = rememberHistoryPaging(live, listState, positionReady)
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
            composer.outgoing,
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
            composer.agent,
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
                        chat?.agentName
                            ?: state.agents.find { it.id == composer.agent }?.name.orEmpty(),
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
    val selectedAgent = state.agents.find { it.id == (chat?.agentId ?: composer.agent) }
    // Unknown while the agent, or the conversation that names it, is not read: the server then
    // picks the agent's own.
    val knownProvider =
        if (id != null && chat == null) null
        else chat?.execution?.snapshot?.agent?.provider ?: selectedAgent?.provider
    val currentProvider = knownProvider ?: "codex"
    val editedMessage = chat?.messages?.firstOrNull { it.id == composer.editing }
    val editedProvider = editedMessage?.provider?.ifBlank { currentProvider }
    val chosenProvider = composer.sentProvider(knownProvider).ifBlank { currentProvider }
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
    val incompatibleAcp = composer.incompatibleAcpChoice(knownProvider, defaultModel)
    val defaultReasoning = inheritedAssistant?.reasoning.orEmpty()
    val defaultSpeed = inheritedAssistant?.speed.orEmpty()
    fun chooseProvider(value: String) {
        if (value != chosenProvider) composer.review.clear()
        val saved = editedMessage?.takeIf { editedProvider == value }
        setResumeReasoningIntent(ResumeReasoningIntent.Untouched)
        composer.provider = value
        composer.model = saved?.model.orEmpty()
        composer.reasoning = saved?.reasoning.orEmpty()
        composer.speed = saved?.speed.orEmpty()
    }
    val planEnabled = live.state?.planTurnsEnabled == true
    // Editing an accepted queued Plan request preserves its existing boundary.
    val planAllowed =
        planEnabled ||
            chat?.messages.orEmpty().any {
                it.id == composer.editing && it.plan == true && it.status == "queued"
            }
    val planAvailable = codingAgent(chosenProvider).planTurns
    // Availability blocks submission; it never removes the requested boundary.
    val planRequested = composer.planning
    val planBlocked = planRequested && (!planAllowed || !planAvailable)
    // A plan request cannot join a turn that can already change files.
    val steerBlocked =
        currentProvider == ACP || (planRequested && chat?.execution?.chatExecution?.plan != true)
    val skillOptions =
        remember(state.skills, selectedAgent, chat?.projectId, composer.project, chat == null) {
            chatSkills(
                state.skills,
                selectedAgent,
                if (chat != null) chat.projectId else composer.project,
            )
        }
    val skillNames = remember(skillOptions) { skillOptions.map { it.name }.toSet() }
    val mention =
        if (!composer.field.selection.collapsed) null
        else mentionAt(composer.text, composer.field.selection.start)
    // Moving to another `$` token forgets an earlier dismissal.
    LaunchedEffect(mentionAt(composer.text, composer.field.selection.start)?.start) {
        dismissedMention = null
    }
    val suggestions =
        if (mention == null || mention.start == dismissedMention) emptyList()
        else matchSkills(skillOptions, mention.query)
    val showSkills =
        composerEnabled &&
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
                (composer.model.isNotEmpty() && composer.model != runningAgent.model) ||
                (composer.reasoning.isNotEmpty() && composer.reasoning != runningAgent.reasoning) ||
                (composer.speed.isNotEmpty() &&
                    composer.speed != runningAgent.speed.ifEmpty { "standard" }))
    // While the agent works, a message joins its turn unless it must wait for the next one.
    // A turn being stopped or compacting reads no steering: a message waits for the next turn.
    val steerable = chat?.execution?.cancelRequestedAt == null && chat?.execution?.compacts != true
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
        else pending.find { it.id == composer.editing }?.mode ?: "queue"
    val questions = chat?.questions.orEmpty().filter { it.status == "pending" }
    vm.dictations[draftKey]?.let { voice ->
        StopVoiceWhenCovered(
            voice,
            questions.map { it.id },
            asking != null ||
                side.open ||
                panelOpen ||
                reviewing ||
                attaching ||
                choosing ||
                showLive ||
                visual?.current != null ||
                !shown,
        )
    }

    fun clearDraft() {
        if (!canChangeDraft()) return
        vm.dictations.cancel(draftKey)
        if (visual != null) vm.visualDraft = null
        setResumeReasoningIntent(ResumeReasoningIntent.Untouched)
        composer.clear(vm.files)
    }
    fun updateGoal(action: String, command: String? = null) {
        val chatId = id ?: return
        vm.perform {
            api.updateChatGoal(UpdateChatGoalInput(action = action, chatId = chatId))
            Analytics.track("conversation_goal_updated", mapOf("action" to action))
            if (command != null && composer.text == command) composer.field.clearText()
        }
    }
    fun send(
        requestedMode: String,
        plan: Boolean = planRequested,
        planApproval: PlanApproval? = null,
        confirmed: Boolean = false,
    ) {
        if (
            readOnly ||
                noAgent ||
                incompatibleAcp ||
                vm.dictations[draftKey] != null ||
                vm.visualDraft?.draftKey == draftKey
        )
            return
        if (
            planApproval == null && !confirmed && composer.review.needsConfirmation(composer.text)
        ) {
            composer.review.confirmSend = requestedMode to plan
            return
        }
        // Editing a queued message keeps what it is: only a new message sets or changes the goal.
        val command =
            if (planApproval != null || composer.editing != null) null
            else goalCommand(composer.text)
        if (comparisonTrial && command != null) return
        command
            ?.let { goalProblem(it, chat?.goal != null, plan) }
            ?.let {
                vm.report(IllegalStateException(it))
                return
            }
        if (command is GoalCommand.Update) {
            updateGoal(command.action, composer.text)
            return
        }
        val objective = (command as? GoalCommand.Set)?.objective
        // A goal starts with its own turn.
        val mode = if (objective != null) "queue" else requestedMode
        val context =
            SendContext(
                chatId = id,
                draftKey = draftKey,
                provider = composer.sentProvider(knownProvider),
                knownProjects = state.knownProjects,
                planAvailable = planAllowed && planAvailable,
                responding = active || delivery.sending.isNotEmpty(),
                queued = pending.isNotEmpty(),
                held = held,
                resumesOnSend = resumesOnSend,
                open = open::get,
                launch = { if (isLive()) sendFlights.launch(it) },
                planOutdated = live.reconnect,
                sent = { setResumeReasoningIntent(ResumeReasoningIntent.Untouched) },
                openChat = openChat,
            )
        composer.send(vm, context, mode, plan, planApproval, objective)
    }
    DisposableEffect(composer, chat?.agentId, chat?.projectId) {
        onDispose { composer.review.clear() }
    }
    ConfirmSensitiveSend(composer.review, composerEnabled) { mode, plan ->
        send(mode, plan, confirmed = true)
    }
    fun edit(message: ChatMessage) {
        if (!canChangeDraft()) return
        if (!composer.isEmpty || reviewingDraft) {
            vm.report(
                IllegalStateException(
                    "Envoyez ou effacez votre brouillon avant de modifier la file d’attente."
                )
            )
            return
        }
        setResumeReasoningIntent(ResumeReasoningIntent.Untouched)
        composer.edit(message, knownProvider)
    }
    // A turn that failed or stopped returns the messages it never delivered to the person who
    // wrote them: they come back to their composer, ahead of any draft, and leave the
    // conversation so no other device restores them again. Restoring waits for an edit or a
    // send to finish.
    val restored = remember(id) { mutableSetOf<String>() }
    val me = state.session.account?.id
    val returned = returnedMessages(chat, me, restored)
    LaunchedEffect(returned.map { it.id }, readOnly, composer.editing, state.busy) {
        val current = chat ?: return@LaunchedEffect
        if (returned.isEmpty() || readOnly || state.busy || current.lifecycle != "active")
            return@LaunchedEffect
        // The message being edited came back: the edit becomes an ordinary draft, which
        // already holds it, so only the returned copy is withdrawn.
        returned
            .find { it.id == composer.editing }
            ?.let { edited ->
                restored += edited.id
                composer.keepReturnedEdit(edited, current.goal)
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
        if (composer.editing != null) return@LaunchedEffect
        returned.forEach { restored += it.id }
        composer.restore(returned, knownProvider, current.goal)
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
            reviewingDraft ||
                !composer.isEmpty ||
                composer.editing != null ||
                active ||
                pending.isNotEmpty() ||
                delivery.sending.isNotEmpty()
        )
            return
        val sourceId = entry.proposalSourceId ?: return
        val revision = chat?.revision ?: return
        writing = true
        composer.planning = false
        send(
            "queue",
            plan = false,
            planApproval = PlanApproval(sourceId = sourceId, revision = revision),
        )
    }
    // Steering edits the queued message. A previous confirmation covered only its first send.
    var confirmingSteer by
        remember(id, chat?.agentId, chat?.projectId, pending, active, readOnly) {
            mutableStateOf<String?>(null)
        }
    fun steerQueued(message: ChatMessage, confirmed: Boolean = false) {
        if (readOnly || !active || state.busy) return
        val sensitive = sensitiveText.containsMatchIn(message.text)
        if (sensitive && !confirmed) {
            confirmingSteer = message.id
            return
        }
        if (sensitive) Analytics.secretReviewed("include")
        vm.perform {
            api.editChatMessage(
                EditChatMessageInput(
                    chatId = message.chatId.ifBlank { id.orEmpty() },
                    messageId = message.id,
                    message =
                        EditChatMessage(
                            text = message.text,
                            allowSensitiveText = true.takeIf { sensitive && confirmed },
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
    pending
        .firstOrNull { it.id == confirmingSteer }
        ?.let { message ->
            ConfirmSensitiveSteer(
                enabled = !state.busy,
                dismiss = { confirmingSteer = null },
                send = {
                    confirmingSteer = null
                    steerQueued(message, confirmed = true)
                },
            )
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
        positionReady && follow && !live.catchingUp,
        live.cursor,
        rendering,
        followGesture,
        lastContentIndex = timeline.lastIndex,
    )
    val agentName = chat?.agentName?.ifBlank { null } ?: selectedAgent?.name ?: "Agent"
    val canFoldComposer =
        !reviewingDraft &&
            chat != null &&
            timeline.isNotEmpty() &&
            !readOnly &&
            composer.editing == null &&
            !held &&
            pending.isEmpty() &&
            !active &&
            delivery.sending.isEmpty() &&
            quota == null &&
            chat.wakeup == null &&
            chat.execution?.stoppable != true &&
            !planRequested &&
            composer.attachments.isEmpty() &&
            composer.rejected.isEmpty() &&
            chat.codingAgentSwitch == null &&
            !showSkills
    val compact = canFoldComposer && !writing
    val bottomInset = LocalChatBottomInset.current
    val unfolding = rememberComposerArrival(newChat = id == null)
    val floating = chat != null && !readOnly
    var footerHeight by remember(id) { mutableIntStateOf(0) }
    val overlap =
        if (floating) with(LocalDensity.current) { footerHeight.toDp() } + bottomInset else 0.dp
    val usableAgents =
        remember(state.agents, state.usableAgents) {
            state.agents.filter { canUseAgent(state.usableAgents, it.id) }
        }
    val recents =
        remember(chats, usableAgents, state.projects, composer.agent, composer.project) {
            if (id != null) emptyList()
            else
                recentTargets(
                    chats.orEmpty(),
                    usableAgents,
                    state.projects,
                    state.usableAgents,
                    ConversationTarget(composer.agent, composer.project),
                )
        }
    val otherDrafts =
        remember(draftKey, usableAgents, vm.sendingDrafts) {
            if (id != null) emptyList()
            else otherNewDrafts(vm.chatDrafts - vm.sendingDrafts, draftKey, vm::hasComposerTools)
        }
    fun beginWriting() {
        if (compact && !writing) Analytics.track("conversation_composer_expanded")
        writing = true
    }
    val movedAt = chat?.fallback?.at
    LaunchedEffect(movedAt) {
        val fallback = chat?.fallback ?: return@LaunchedEffect
        val chosen = ChosenModel(chosenProvider, composer.model)
        composer.followFallback(fallback, chosen)
    }
    /** The next message goes back to the model the conversation left; writing it comes next. */
    fun returnToFirstModel(first: ChatFallback) {
        chooseProvider(first.provider)
        composer.model = first.model
        composer.reasoning = first.reasoning
        composer.speed = firstModelSpeed(first)
        Analytics.track(
            "conversation_fallback_left",
            mapOf("coding_agent" to first.provider),
        )
        beginWriting()
        composerFocus.requestFocus()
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
                    if (!canChangeDraft()) return@AttachmentReuse

                    try {
                        composer.attachments = reuseAttachment(composer.attachments, attachment)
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
            if (id == null) {
                val background = MaterialTheme.colorScheme.background
                Spacer(Modifier.fillMaxSize().then(unfolding.cover(background)))
                BlurredPage(visible = !launching && unfolding.shown)
            }
            Column(
                Modifier.fillMaxSize()
                    // The dock may still stand below a new conversation, which takes its place.
                    .then(
                        if (id == null)
                            Modifier.windowInsetsPadding(
                                WindowInsets.navigationBars.only(WindowInsetsSides.Bottom)
                            )
                        else Modifier.padding(bottom = bottomInset)
                    )
                    .testTag("conversation-surface")
                    .then(navigationGesture)
            ) {
                val panelProjectId = if (id == null) composer.project else chat?.projectId
                val panelProject = state.projects.find { it.id == panelProjectId }
                val comparisonAgent = selectedAgent?.takeIf {
                    it.access.delegation && panelProject != null && allows(it, panelProject.id)
                }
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
                val wakeup = scheduledWakeup(chat)

                fun openParent(parent: String) {
                    panelOpen = false
                    persistDraft()
                    openChat(parent)
                }
                ConversationHeader(
                    title = conversationTitle,
                    modifier = unfolding.surroundings,
                    diskWait = diskWait,
                    project = headerProject,
                    status =
                        when {
                            continuesGoal(wakeup) -> GOAL_CONTINUES
                            wakeup != null -> statusLabel("waiting")
                            else -> notableStatus
                        },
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
                                // The keyboard goes with the page.
                                focusManager.clearFocus()
                                leave()
                            })
                        else null,
                ) {
                    Box(Modifier.focusRequester(sideFocusFallback)) {
                        PanelAction(
                            agentName,
                            chat?.agentId ?: composer.agent,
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
                        error = state.error,
                        clearError = vm::clearMessage,
                    ) { dismiss ->
                        fun leave(go: () -> Unit) = dismiss {
                            persistDraft()
                            go()
                        }
                        ConversationList(
                            vm,
                            state,
                            conversations.state?.chats,
                            id,
                            conversations.error,
                            open = { target ->
                                if (target == id) dismiss {} else leave { openChat(target) }
                            },
                            create = { leave(create) },
                            navigate = { tab ->
                                leave { if (tab == "fil") back() else openTab(tab) }
                            },
                            openConnections = { leave(openConnections) },
                            project = filProject,
                            chooseProject = chooseFilProject,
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
                                chat?.projectName
                                    ?: state.projects.find { it.id == composer.project }?.name,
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
                            else if (wakeup != null) waitStatus(wakeup, rememberNow(wakeup.id))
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
                // A recovery the conversation opens with is already there. A change of coding agent
                // stops the turn: its card says so.
                if (quota == null && diskWait == null && chat?.codingAgentSwitch == null)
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
                if (github && chat?.lifecycle == "active" && !state.signingOut && !readOnly) {
                    key(vm.api, chat.id) {
                        ConversationGithubLinks(
                            vm.api,
                            chat,
                            pending.isEmpty() && questions.isEmpty(),
                        ) {
                            github = false
                        }
                    }
                }
                if (panelOpen && !side.open) {
                    // Every action below leaves the panel for its own surface.
                    fun leavePanel(go: () -> Unit) {
                        panelOpen = false
                        go()
                    }
                    val opening = id != null && chat == null
                    ConversationPanel(
                        title = conversationTitle,
                        status =
                            if (opening) "Chargement de la conversation…"
                            else
                            // What is happening comes first: the line may be cut short.
                            listOfNotNull(
                                        when {
                                            wakeup != null ->
                                                waitStatus(wakeup, rememberNow(wakeup.id))
                                            notableStatus != null -> notableStatus
                                            conversation.working -> "Au travail"
                                            else -> "Prêt"
                                        },
                                        agentName,
                                        headerProject,
                                    )
                                    .joinToString(" · "),
                        agent = agentName,
                        agentKey = chat?.agentId ?: composer.agent,
                        working = conversation.working && pendingWakeup == null,
                        failed = conversation.failed,
                        rename =
                            { leavePanel { renaming = true } }.takeIf {
                                chat?.lifecycle == "active"
                            },
                        timeline = timeline,
                        more = live.hasOlder,
                        loading = live.loadingOlder,
                        loadFailed = live.olderError != null,
                        oldest = live.oldest,
                        load = loadOlder,
                        ready = positionReady,
                        close = { panelOpen = false },
                        latest = { follow = true },
                        jump = { key ->
                            Analytics.track("conversation_prompt_selected")
                            followGesture.syncFollow(false)
                            follow = false
                            sideScope.launch {
                                withFrameNanos {}
                                listState.animateScrollToRow {
                                    currentTimeline.indexOfFirst { it.key == key }
                                }
                            }
                        },
                        error = state.error,
                        clearError = vm::clearMessage,
                        fileCount = publishedFiles.size,
                        files = {
                            key(id) {
                                ArtifactsPanel(
                                    vm,
                                    live.state?.artifacts.orEmpty(),
                                    delete =
                                        if (state.isOwner)
                                            { input -> vm.api.deleteChatArtifacts(input) }
                                        else null,
                                    sent = remember(timeline) { sentAttachments(timeline) },
                                )
                            }
                        },
                    ) {
                        chat?.requester?.let {
                            RequesterLink(it, ::openParent)
                            Spacer(Modifier.height(10.dp))
                        }
                        val alive = chat?.lifecycle == "active"
                        SignalTiles(
                            buildList {
                                if (alive && state.isOwner && chat?.isComparison != true)
                                    addTile("Partager", CairnIcons.Upload) {
                                        leavePanel { sharing = true }
                                    }
                                if (canFork)
                                    addTile("Forker", CairnIcons.Branch) {
                                        leavePanel {
                                            point = null
                                            forking = true
                                        }
                                    }
                                // Resuming needs access; reading and stopping do not. After a Stop
                                // or failure with nothing waiting, the next message resumes the
                                // conversation, as on the web.
                                if (
                                    chat != null &&
                                        chat.isComparison != true &&
                                        !(readOnly && chat.paused) &&
                                        !resumesOnSend
                                )
                                    addTile(
                                        if (chat.paused) "Reprendre" else "Pause",
                                        if (chat.paused) CairnIcons.Play else CairnIcons.Pause,
                                        enabled = !state.busy,
                                    ) {
                                        leavePanel { togglePause(chat) }
                                    }
                                if (chat != null && followed == chat.id)
                                    addTile("Ne plus suivre", CairnIcons.Bell) {
                                        leavePanel { FollowService.stop(context) }
                                    }
                                else if (chat != null && followable(chat))
                                    addTile("Suivre", CairnIcons.Bell) {
                                        leavePanel {
                                            if (notificationsAllowed(context)) follow(chat)
                                            else if (Build.VERSION.SDK_INT >= 33)
                                                followPermission.launch(
                                                    Manifest.permission.POST_NOTIFICATIONS
                                                )
                                            else
                                                vm.notify(
                                                    "Autorisez les notifications dans Android pour suivre un agent."
                                                )
                                        }
                                    }
                                if (
                                    chat != null &&
                                        (chat.execution?.stoppable == true || chat.wakeup != null)
                                )
                                    addTile(
                                        "Arrêter",
                                        CairnIcons.Stop,
                                        enabled = !state.busy,
                                        danger = true,
                                    ) {
                                        leavePanel { stopping = true }
                                    }
                            }
                        )
                        if (chat?.execution != null) {
                            Spacer(Modifier.height(10.dp))
                            PanelContext(
                                contextSummary(chat.contextUsage),
                                chat.compaction
                                    ?.takeIf { it.supported && alive && !readOnly }
                                    ?.let { compaction ->
                                        PanelCompaction(
                                            enabled = compaction.available,
                                            running = compaction.running,
                                            reason =
                                                compaction.reason?.takeIf { !compaction.running },
                                        ) {
                                            leavePanel { compacting = true }
                                        }
                                    },
                            )
                        }
                        if (subagentBar) {
                            SignalSection("Délégué", currentSubagents.size)
                            SubagentBar(
                                currentSubagents,
                                active,
                                groupable = canGroupSubagents(currentSubagents, subagentTeams),
                                open = openSubagent,
                            )
                        }
                        SignalSection("Exécution")
                        if (!headerProject.isNullOrBlank()) {
                            PanelProject(
                                headerProject,
                                panelProject?.origin?.let(::githubRepositoryUrl),
                            )
                            RowDivider()
                        }
                        if (alive && !readOnly && chat?.execution != null) {
                            SignalRow(
                                "PR et tickets GitHub",
                                leading = { RowMark(CairnIcons.Branch) },
                            ) {
                                leavePanel { github = true }
                            }
                            RowDivider()
                        }
                        conversationAssistant?.let { assistant ->
                            SignalRow(
                                assistant.model.ifBlank { providerLabel(assistant.provider) },
                                listOfNotNull(
                                        providerLabel(assistant.provider).takeIf {
                                            assistant.model.isNotBlank()
                                        },
                                        assistant.reasoning
                                            .ifBlank { null }
                                            ?.let { "Réflexion : ${effortLabel(it)}" },
                                    )
                                    .joinToString(" · "),
                                leading = { ProviderBrand(assistant.provider, 40.dp) },
                            )
                            RowDivider()
                        }
                        if (state.isOwner)
                            chat?.execution?.let {
                                NodePlacement(
                                    vm,
                                    it,
                                    showCurrent = it.nodeId != null,
                                    divider = true,
                                )
                            }
                        val route = connectionRoute(state.installation, state.transportRoute)
                        SignalRow(
                            "Connexion",
                            listOfNotNull(state.installation?.name, route.label)
                                .joinToString(" · "),
                            leading = {
                                Box(
                                    Modifier.size(40.dp)
                                        .background(
                                            MaterialTheme.colorScheme.surfaceContainerHigh,
                                            RoundedCornerShape(12.dp),
                                        ),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    ConnectionDot(route, description = null)
                                }
                            },
                        ) {
                            leavePanel { connection = true }
                        }
                        if (alive && state.isOwner && chat?.isComparison != true) {
                            RowDivider()
                            SignalRow(
                                "Sessions Live",
                                leading = { RowMark(CairnIcons.Expand) },
                            ) {
                                leavePanel { showLive = true }
                            }
                        }
                        SignalSection("Conversation")
                        if (alive && !readOnly) {
                            SignalRow("Revue de code", leading = { RowMark(CairnIcons.Code) }) {
                                leavePanel { reviewing = true }
                            }
                            RowDivider()
                        }
                        if (sideChat != null && sideStatus != null) {
                            SideQuestionButton(sideChat, side, status = sideStatus)
                            RowDivider()
                        }
                        SignalRow(
                            "Suivre les réponses",
                            modifier =
                                Modifier.toggleable(follow, role = Role.Switch) { follow = it },
                            leading = { RowMark(CairnIcons.Bottom) },
                            trailing = { Switch(follow, null) },
                        )
                        if (chat != null) {
                            RowDivider()
                            SignalRow(
                                "Détails de la conversation",
                                leading = { RowMark(CairnIcons.Log) },
                            ) {
                                leavePanel { details = true }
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
                } else if (chat?.isComparison == true) {
                    ComparisonResults(
                        vm,
                        state,
                        chat.id,
                        readOnly || comparisonAgent == null,
                        openCandidate,
                        Modifier.weight(1f)
                            .widthIn(max = 840.dp)
                            .align(Alignment.CenterHorizontally),
                    )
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
                                .then(unfolding.surroundings)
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
                                        .onReadingTap(
                                            besideControls = id == null,
                                            close = if (writing) ::closeComposer else null,
                                        ),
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
                                                composer.agent,
                                                projects,
                                                composer.project,
                                                state.projects,
                                                recents,
                                                otherDrafts,
                                                choosing = choosingTarget,
                                                agentsKnown = state.agentsLoaded,
                                                projectsKnown = state.knownProjects != null,
                                                unavailable = { rememberProjectsFailure(vm) },
                                                enabled = composer.createdId == null && !state.busy,
                                                canOpenDraft = !state.busy,
                                                chooseAgent = {
                                                    targetChosen()
                                                    composer.agentProposed = false
                                                    if (composer.agent != it) {
                                                        composer.changeAgent(it, state.agents)
                                                        composer.project =
                                                            allowedProject(
                                                                state.agents,
                                                                state.knownProjects,
                                                                it,
                                                                composer.project,
                                                            )
                                                    }
                                                },
                                                chooseProject = {
                                                    composer.project = it
                                                    targetChosen()
                                                },
                                                chooseRecent = {
                                                    composer.agentProposed = false
                                                    composer.changeAgent(it.agent, state.agents)
                                                    composer.project = it.project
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
                                                        !reviewingDraft &&
                                                            !readOnly &&
                                                            !state.busy &&
                                                            !active &&
                                                            pending.isEmpty() &&
                                                            delivery.sending.isEmpty() &&
                                                            composer.editing == null &&
                                                            composer.isEmpty,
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
                                                                                    composer.model,
                                                                                    savedAgent
                                                                                        .model,
                                                                                    chosenProvider,
                                                                                )
                                                                            val selectedModelChanged =
                                                                                composer.model
                                                                                    .isNotBlank() &&
                                                                                    composer
                                                                                        .model !=
                                                                                        savedAgent
                                                                                            .model
                                                                            val selectedReasoning =
                                                                                resumeSelectionReasoning(
                                                                                    currentResumeReasoningIntent,
                                                                                    composer
                                                                                        .reasoning,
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
                                                                                    composer.model,
                                                                                    savedAgent
                                                                                        .model,
                                                                                )
                                                                            val preserveModel =
                                                                                savedAgent.model
                                                                                    .isEmpty() &&
                                                                                    composer.model
                                                                                        .isBlank()
                                                                            val selectionModelName =
                                                                                if (preserveModel)
                                                                                    savedAgent.model
                                                                                else
                                                                                    selectedModelName
                                                                            val selectedDisplayedSpeed =
                                                                                pickerAppliedSpeed(
                                                                                    chosenProvider,
                                                                                    selectedRow,
                                                                                    composer.speed,
                                                                                    savedAgent
                                                                                        .speed,
                                                                                )
                                                                            val selectedSpeed =
                                                                                resumeSelectionSpeed(
                                                                                    chosenProvider,
                                                                                    selectedRow,
                                                                                    composer.speed,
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
                        if (chat != null && !comparisonTrial) {
                            ChatFollowups(
                                chat,
                                readOnly || noAgent,
                                state.busy,
                                followupEditor,
                                { followupEditor = it },
                            ) { input ->
                                val editing = followupEditor
                                val suggestion =
                                    chat.followups.orEmpty().any {
                                        it.id == input.id && it.suggestion
                                    }
                                vm.perform {
                                    api.updateChatFollowup(input)
                                    Analytics.track(
                                        "conversation_followup_updated",
                                        mapOf("action" to input.action, "suggestion" to suggestion),
                                    )
                                    if (
                                        editing != null &&
                                            editing.item == null &&
                                            composer.text == editing.draft &&
                                            composer.editing == null
                                    )
                                        composer.field.clearText()
                                    followupEditor = null
                                }
                            }
                        }
                        val goal = chat?.goal
                        val goalState = chat?.let(::goalState)
                        if (!comparisonTrial && goal != null && goalState != null)
                            GoalBar(goal, goalState, state.busy, !readOnly) { updateGoal(it) }
                        requestPlan?.let { PlanBar(it) }
                        val fallback = chat?.fallback
                        if (
                            fallback != null &&
                                quota == null &&
                                retryNotice(chat.execution) == null &&
                                chatWaitNotice(chat.execution) == null
                        ) {
                            val current =
                                ChosenModel(currentProvider, conversationAssistant?.model.orEmpty())
                            ChatFallbackBanner(
                                chatFallbackNotice(
                                    fallback,
                                    current,
                                    state.modelCatalog(fallback.provider).models,
                                ),
                                returning =
                                    returnsToFirstModel(
                                        fallback,
                                        current,
                                        ChosenModel(chosenProvider, composer.model),
                                    ),
                                enabled = composerEnabled && composer.editing == null,
                                goBack =
                                    if (readOnly) null
                                    else
                                        ({
                                            returnToFirstModel(fallback)
                                        }),
                            )
                        }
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
                        if (
                            state.isOwner && chat != null && !readOnly && chat.lifecycle == "active"
                        )
                            SecretRequestsBanner(vm.api, chat.id, active, chat.agentName)
                        // Questions the conversation opens with are already there.
                        QuestionBanner(questions, readOnly, isLive()) {
                            vm.dictations[draftKey]?.stop()
                            asking = it
                        }
                        if (noAgent)
                            Notice(
                                "Vous pouvez lire toutes les conversations de l’installation. Pour en démarrer une, demandez l’accès à un agent au propriétaire de l’installation.",
                                Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
                                    .then(unfolding.surroundings)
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
                        ComposerSurface(
                            unfolding,
                            Modifier.align(Alignment.CenterHorizontally)
                                .widthIn(max = if (compact) 668.dp else 804.dp)
                                .then(unfolding.surface)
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
                            outline = if (writing) 0.48f else 0.24f,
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
                                        chat?.comparisonTaskId,
                                        queueExpanded,
                                        { queueExpanded = !queueExpanded },
                                        busy = state.busy,
                                        canSteer = active && currentProvider != ACP,
                                        paused = chat?.paused == true,
                                        edit = ::edit,
                                        steer = { steerQueued(it) },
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
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        ComposerTarget(
                                            agentName,
                                            composer.agent,
                                            state.knownProjects,
                                            composer.project,
                                            open = choosingTarget,
                                            enabled = composer.createdId == null && !state.busy,
                                            focus = targetFocus::getValue,
                                            modifier = Modifier.weight(1f),
                                        ) {
                                            choosingTarget = it.takeIf { choosingTarget != it }
                                        }
                                        if (
                                            !dictating &&
                                                !reviewingDraft &&
                                                vm.receiptFor(draftKey, composer.submissionId) ==
                                                    null &&
                                                comparisonAgent != null &&
                                                comparisonAgent.provider in comparisonProviders &&
                                                chosenProvider in comparisonProviders &&
                                                comparisonAgent.access.sandbox != "read-only" &&
                                                panelProject != null &&
                                                composer.createdId == null &&
                                                composer.text.isNotBlank()
                                        ) {
                                            CompareModels(
                                                vm,
                                                state,
                                                comparisonAgent,
                                                panelProject,
                                                composer,
                                                chosenProvider,
                                                draftKey,
                                                open::get,
                                                openChat,
                                            )
                                        }
                                    }
                                val voice = vm.dictations[draftKey]
                                val voiceProject =
                                    dictationProject(id, chat, composer.project, voice)
                                if (
                                    readOnly ||
                                        noAgent ||
                                        composer.editing != null ||
                                        (voice != null &&
                                            (voice.editing != composer.editing ||
                                                voice.project != voiceProject))
                                ) {
                                    LaunchedEffect(draftKey) {
                                        vm.dictations.cancel(draftKey)
                                        dictating = false
                                    }
                                } else if (voiceProject == null) {
                                    if (dictating)
                                        AlertDialog(
                                            onDismissRequest = { dictating = false },
                                            title = { Text("Dictée en français") },
                                            text = { Text("Chargement de la conversation…") },
                                            confirmButton = {
                                                TextButton({ dictating = false }) { Text("Fermer") }
                                            },
                                        )
                                } else if (dictating || voice != null) {
                                    key(draftKey) {
                                        VoiceComposer(
                                            vm,
                                            draftKey,
                                            draftScope,
                                            composer,
                                            id.takeIf { state.isOwner },
                                            voiceProject,
                                            state.projects.find { it.id == voiceProject }?.name,
                                            composerEnabled && (id == null || chat != null),
                                            dictating,
                                        ) {
                                            dictating = it
                                        }
                                    }
                                }
                                if (visual == null && !readOnly && !noAgent)
                                    ForeignCaptureNotice(vm, draftKey, draftScope)
                                if (visual != null) {
                                    if (readOnly || noAgent || visual.editing != composer.editing) {
                                        LaunchedEffect(visual) {
                                            if (vm.visualDraft === visual) vm.visualDraft = null
                                        }
                                    } else
                                        key(draftKey) {
                                            VisualComposer(
                                                vm,
                                                visual,
                                                composer,
                                                draftScope,
                                                composerEnabled,
                                            )
                                        }
                                }
                                if (incompatibleAcp)
                                    TextButton(
                                        onClick = {
                                            composer.inheritAgentModel()
                                            setResumeReasoningIntent(
                                                ResumeReasoningIntent.Untouched
                                            )
                                        },
                                        enabled = composerEnabled,
                                    ) {
                                        Text(
                                            "Instance ACP incompatible. Reprendre le modèle de l’agent"
                                        )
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
                                if (
                                    composer.attachments.isNotEmpty() ||
                                        composer.rejected.isNotEmpty()
                                )
                                    ComposerAttachments(
                                        vm,
                                        composer.attachments,
                                        composer.rejected,
                                        composer.uploadProgress,
                                        composer.uploadErrors,
                                        enabled = draftEnabled,
                                        remove = { key ->
                                            if (!canChangeDraft()) return@ComposerAttachments
                                            if (
                                                visual?.originals?.any {
                                                    it.attachment.id == key
                                                } == true
                                            )
                                                vm.visualDraft = null
                                            composer.removeAttachment(vm.files, key)
                                        },
                                        dismiss = { key ->
                                            if (!canChangeDraft()) return@ComposerAttachments
                                            composer.rejected =
                                                composer.rejected.filter { it.id != key }
                                        },
                                    )
                                if (composer.attachments.isNotEmpty())
                                    DraftImageAction(
                                        vm,
                                        draftKey,
                                        draftScope,
                                        composer,
                                        composerEnabled,
                                    )
                                if (composer.editing != null)
                                    Row {
                                        Text(
                                            "Modifier le message en attente",
                                            Modifier.weight(1f),
                                        )
                                        TextButton(enabled = draftEnabled, onClick = ::clearDraft) {
                                            Text("Annuler")
                                        }
                                    }
                                if (composer.editing == null)
                                    goalHint(composer.text, chat?.goal != null, comparisonTrial)
                                        ?.let {
                                            Text(
                                                it,
                                                Modifier.padding(
                                                        horizontal = 12.dp,
                                                        vertical = 6.dp,
                                                    )
                                                    .testTag("goal-hint"),
                                                style = MaterialTheme.typography.labelSmall,
                                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            )
                                        }
                                SensitiveDraftReview(composer, composerEnabled)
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
                                        if (!canChangeDraft()) return@SkillSuggestions
                                        val inserted =
                                            insertSkill(
                                                TextFieldValue(
                                                    composer.text,
                                                    composer.field.selection,
                                                ),
                                                mention,
                                                skill.name,
                                            )
                                        composer.review.revoke()
                                        composer.field.edit {
                                            replace(0, length, inserted.text)
                                            selection = inserted.selection
                                        }
                                    }
                                // The app's own lifecycle: the keyboard opens with the page, not
                                // once the page behind has gone.
                                val lifecycle =
                                    (LocalActivity.current as? LifecycleOwner
                                            ?: LocalLifecycleOwner.current)
                                        .lifecycle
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
                                        composer.field,
                                        Modifier.fillMaxWidth()
                                            .padding(horizontal = if (compact) 48.dp else 0.dp)
                                            .focusRequester(composerFocus)
                                            .onFocusChanged { if (it.isFocused) beginWriting() }
                                            .contentReceiver { content ->
                                                val images = pastedImages(content)
                                                composer.attach(vm, images.uris, images.mediaType)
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
                                        inputTransformation =
                                            InputTransformation.maxLength(50000)
                                                .then(composer.review),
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
                                                if (composer.text.isEmpty())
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
                                    Row(
                                        Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        // Files and the assistant only go with a message, which
                                        // needs access to the agent.
                                        ActionIcon(
                                            "Joindre",
                                            CairnIcons.Plus,
                                            composerEnabled,
                                        ) {
                                            attaching = true
                                        }
                                        if (attaching)
                                            AttachSheet(
                                                remaining = 8 - composer.attachments.size,
                                                dictate =
                                                    composer.dictationAction {
                                                        beginWriting()
                                                        dictating = true
                                                    },
                                                annotate = visualPicker,
                                                hidePaste = { value ->
                                                    if (!canChangeDraft()) return@AttachSheet
                                                    if (value.isBlank() || value.length > 50000)
                                                        vm.notify(
                                                            "Copiez un texte de 50 000 caractères maximum."
                                                        )
                                                    else composer.review.hide(composer.field, value)
                                                },
                                                attach = { uris, staged ->
                                                    composer.attach(vm, uris, staged = staged)
                                                },
                                            ) {
                                                attaching = false
                                            }
                                        if (compact) Spacer(Modifier.weight(1f))
                                        else
                                            Box(Modifier.weight(1f).padding(end = 4.dp)) {
                                                ModelPicker(
                                                    state.modelCatalog(chosenProvider),
                                                    composer.model,
                                                    composer.reasoning,
                                                    defaultModel,
                                                    defaultReasoning,
                                                    inherit = inheritedAssistant != null,
                                                    conversationDefault = inheritConversation,
                                                    enabled = composerEnabled,
                                                    refresh = {
                                                        vm.refreshModels(chosenProvider)
                                                    },
                                                    provider = chosenProvider,
                                                    changeProvider =
                                                        if (
                                                            currentProvider == ACP ||
                                                                chosenProvider == ACP
                                                        )
                                                            null
                                                        else ::chooseProvider,
                                                    onOpen = { writing = true },
                                                    switching = switchingProvider,
                                                    speed = composer.speed,
                                                    defaultSpeed = defaultSpeed,
                                                    changeSpeed = {
                                                        composer.choose(
                                                            chosenProvider,
                                                            agentProvider = knownProvider,
                                                            speed = it,
                                                        )
                                                    },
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
                                                    composer.choose(
                                                        chosenProvider,
                                                        agentProvider = knownProvider,
                                                        model = m,
                                                        reasoning = r,
                                                    )
                                                }
                                            }
                                        if (!compact && (planAllowed || planRequested))
                                            FilterChip(
                                                planRequested,
                                                { composer.planning = !composer.planning },
                                                label = { Text("Plan") },
                                                modifier =
                                                    Modifier.padding(end = 4.dp)
                                                        .testTag("plan-toggle"),
                                                enabled =
                                                    composerEnabled &&
                                                        (planAvailable || composer.planning),
                                                leadingIcon = {
                                                    Icon(
                                                        CairnIcons.Tasks,
                                                        null,
                                                        Modifier.size(16.dp),
                                                    )
                                                },
                                            )
                                        val hasDraft =
                                            composer.text.isNotBlank() ||
                                                composer.attachments.isNotEmpty()
                                        val goalDraft =
                                            composer.editing == null &&
                                                goalCommand(composer.text) != null
                                        if (
                                            chat != null &&
                                                !comparisonTrial &&
                                                !compact &&
                                                composer.editing == null &&
                                                !readOnly &&
                                                !noAgent &&
                                                !planRequested &&
                                                composer.attachments.isEmpty() &&
                                                !composer.review.needsConfirmation(composer.text) &&
                                                !goalDraft
                                        )
                                            RoundAction(
                                                "Programmer un message",
                                                CairnIcons.Calendar,
                                                size = 40.dp,
                                                enabled =
                                                    !reviewingDraft &&
                                                        !state.busy &&
                                                        live.error == null,
                                            ) {
                                                followupEditor = FollowupEditor(composer.text)
                                            }
                                        val canSend =
                                            !(comparisonTrial && goalDraft) &&
                                                !reviewingDraft &&
                                                !planBlocked &&
                                                !incompatibleAcp &&
                                                composerEnabled &&
                                                composer.rejected.isEmpty() &&
                                                composer.uploadProgress.isEmpty() &&
                                                hasDraft &&
                                                composer.ready &&
                                                (id == null || chat != null) &&
                                                live.error == null
                                        // During a reply, sending joins the agent's turn; the
                                        // clock queues the message for the next one.
                                        if (
                                            steers &&
                                                composer.editing == null &&
                                                hasDraft &&
                                                !readOnly
                                        )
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
                                        // Without access a leftover draft cannot be sent, so
                                        // stopping stays offered.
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
                                                        if (composer.editing != null) editedMode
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
                                                            if (composer.editing != null)
                                                                Icons.Default.Check
                                                            else if (!steers && (active || held))
                                                                Icons.Default.Add
                                                            else CairnIcons.Up,
                                                            if (composer.editing != null) "Modifier"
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
            if (reviewing && chat != null && !readOnly && chat.lifecycle == "active") {
                CodeReviewScreen(vm.api, chat, live.entries, vm::report) { reviewing = false }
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
                key(chat.id) {
                    val editing = remember { composer.editing }
                    LiveSessions(
                        { vm.api },
                        chat.id,
                        capture =
                            if (composerEnabled)
                                { frame ->
                                    if (composer.editing == editing)
                                        vm.openCapture(draftKey, draftScope, editing, frame)
                                }
                            else null,
                    ) {
                        showLive = false
                    }
                }
            if (sharing && chat != null && state.isOwner)
                ConversationSharing(vm, chat.id) { sharing = false }
            if (forking && chat != null && !readOnly) {
                val points =
                    remember(live.entries) {
                        live.entries
                            .asReversed()
                            .filter { it.canForkHere() }
                            .map { card ->
                                val speaker = if (card.userMessage) "Vous" else "Agent"
                                val text = card.messageText()
                                val preview =
                                    (if (card.userMessage) reviewPreview(text) else text)
                                        .take(80)
                                        .ifBlank { "Pièce jointe" }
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
