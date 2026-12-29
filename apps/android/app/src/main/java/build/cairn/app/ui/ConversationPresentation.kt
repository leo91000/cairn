@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import androidx.compose.ui.zIndex
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.DiskWait
import kotlinx.serialization.json.*

internal val LocalFocusMode = compositionLocalOf<(Boolean) -> Unit> { {} }

/** Hides the dock below a page opened inside a tab. The rail of wide windows stays. */
internal val LocalPageOpen = compositionLocalOf<(Boolean) -> Unit> { {} }

/** A pending send, with an explicit label for steering and account waits. */
internal data class SendingMessage(
    val message: ChatMessage,
    val label: String,
    val held: Boolean = false,
)

internal data class ChatDelivery(val sending: List<SendingMessage>, val queued: List<ChatMessage>)

/** [account] names the coding agent whose account the user must connect, reconnect or resume. */
internal data class ChatWaitNotice(val message: String, val account: String? = null)

internal fun ConversationExecution.diskAdmissionWait(): DiskWait? = diskWait?.takeIf {
    (status == "queued" || status == "running") &&
        cancelRequestedAt == null &&
        accountRequired == null
}

@Composable
private fun DiskWaitDropdown(wait: DiskWait, dismiss: () -> Unit) {
    Popup(
        alignment = Alignment.TopCenter,
        onDismissRequest = dismiss,
        properties = PopupProperties(focusable = true),
    ) {
        Surface(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp).width(248.dp),
            shape = RoundedCornerShape(18.dp),
            color = MaterialTheme.colorScheme.surface,
            border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            shadowElevation = 4.dp,
        ) {
            Row(
                Modifier.padding(start = 12.dp, end = 16.dp, top = 11.dp, bottom = 11.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(9.dp),
            ) {
                Icon(
                    CairnIcons.Server,
                    null,
                    Modifier.size(32.dp)
                        .background(signal.warningSoft, RoundedCornerShape(10.dp))
                        .padding(7.dp),
                    tint = signal.warning,
                )
                wait.nodeName?.let {
                    Text(it, Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
                }
                Text(
                    wait.shortfallGb?.let { "Il manque ${it.replace('.', ',')} Go" }
                        ?: if (wait.checking) "Calcul en cours…" else "Espace insuffisant",
                    Modifier.widthIn(max = 136.dp),
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.End,
                )
            }
        }
    }
}

private val DiskWait.label: String
    get() = if (checking) "Vérification du disque…" else "En attente d’espace disque"

/** The wait a finished turn scheduled; the header counts it down, as [waitStatus] words it. */
internal fun scheduledWakeup(chat: Chat?): ChatWakeup? {
    val wakeup = chat?.wakeup ?: return null
    if (chat.paused || chat.lifecycle != "active" || chat.execution?.status != "succeeded")
        return null
    return wakeup
}

internal fun chatWaitNotice(
    execution: ConversationExecution?,
    now: Long = System.currentTimeMillis(),
): ChatWaitNotice? {
    execution?.diskAdmissionWait()?.let {
        return ChatWaitNotice(it.label)
    }
    if (execution?.status != "queued") return null
    if (execution.cancelRequestedAt != null)
        return ChatWaitNotice("Arrêt demandé. En attente de la fin de l’exécution.")
    retryNotice(execution, now)?.let {
        return ChatWaitNotice(it)
    }
    if (
        execution.nodeState == "waiting-for-node" &&
            (execution.accountWaitReason.isNullOrBlank() ||
                (execution.recoveryPending && execution.accountRequired == null))
    ) {
        val next =
            execution.accountWaitReason?.trim()?.takeUnless {
                it.isBlank() || it == "Waiting for the previous VM to stop."
            }
                ?: "Cairn réessaiera automatiquement au retour de la machine si le délai et l’état du message le permettent."
        return ChatWaitNotice("Machine indisponible. $next")
    }
    val reason = execution.accountWaitReason?.trim()?.takeIf { it.isNotEmpty() } ?: return null
    val provider = execution.accountRequired ?: return ChatWaitNotice(translatedFallback(reason))
    return ChatWaitNotice(
        listOfNotNull(
                "Connectez ou réactivez un compte ${providerLabel(provider)} dans Connexions.",
                fallbackUnavailable(reason),
                "Votre message est conservé et sera envoyé ensuite.",
            )
            .joinToString(" "),
        providerLabel(provider),
    )
}

/**
 * What the conversation header says. It speaks only when the [status] says more than the avatar: a
 * wait, a pause, a background task or a [failed] response; otherwise it names the project, or the
 * agent without one. [working] turns the avatar's ring while the agent runs.
 */
internal data class ConversationState(
    val status: String,
    val working: Boolean,
    val failed: Boolean = false,
    val isPlace: Boolean = false,
)

internal fun conversationState(
    chat: Chat?,
    agentName: String,
    wait: BackgroundWait?,
    project: String? = null,
    /**
     * A conversation not created yet still names its project or agent; a loading one stays quiet.
     */
    newChat: Boolean = false,
    now: Long = System.currentTimeMillis(),
): ConversationState {
    val place = project?.takeIf { it.isNotBlank() } ?: agentName
    if (chat == null) return ConversationState(if (newChat) place else "", false, isPlace = true)

    val execution = chat.execution?.status.orEmpty()
    val quota = chatQuota(chat.execution, emptyList())
    val diskWait = chat.execution?.diskAdmissionWait()
    val working =
        diskWait == null &&
            execution == "running" &&
            !chat.paused &&
            !chat.exclusiveSuspended &&
            quota == null
    val tasks = wait?.tasks?.size ?: 0
    val status =
        when {
            chat.paused -> "En pause"
            chat.exclusiveSuspended -> "Suspendue (exclusivité)"
            quota != null && quota.refusalTitle == null && !quota.requiresFollowUp ->
                "En attente de quota"
            diskWait != null -> diskWait.label
            execution == "queued" -> statusLabel("queued")
            scheduledWakeup(chat) != null -> waitStatus(chat.wakeup!!, now)
            // The turn that scheduled a ready wait shows no progress: it blocks the resume.
            execution == "running" && chat.waitResume?.state == "blocked" -> "Attente bloquée"
            execution in listOf("failed", "interrupted") ->
                return ConversationState(statusLabel(execution), working = false, failed = true)
            // The agent waits rather than works: say so.
            working && tasks == 1 -> "Tâche en arrière-plan"
            working && tasks > 1 -> "$tasks tâches en arrière-plan"
            else -> return ConversationState(place, working, isPlace = true)
        }
    return ConversationState(status, working)
}

/** The error shown above the conversation, including a response that stopped before finishing. */
internal fun conversationError(chat: Chat?, readOnly: Boolean = false): String? {
    val own = chat?.error?.takeIf { it.isNotBlank() }
    if (own != null) return own

    val execution = chat?.execution?.takeIf { it.status == "failed" } ?: return null
    // Someone without access to the agent cannot continue: they are told nothing to do.
    val reason =
        execution.error?.trim()?.ifEmpty { null }
            ?: if (readOnly) "La réponse s’est arrêtée avant la fin."
            else "La réponse s’est arrêtée avant la fin. Envoyez un message pour continuer."
    // A held queue is resumed: a message written now would wait behind it (ADR-0091).
    val held = !readOnly && chat.paused && chat.messages.any { it.status == "queued" }
    if (!held) return reason
    return reason.removeSuffix("Envoyez un message pour continuer.").trimEnd() +
        " Reprenez la file pour continuer."
}

/** The conversation already shows a failed turn's reason as its failure notice. */
internal fun failureShown(chat: Chat?, cards: List<TimelineCard>): Boolean {
    if (!chat?.error.isNullOrBlank()) return false
    val execution = chat?.execution?.takeIf { it.status == "failed" } ?: return false
    val error = execution.error?.takeIf { it.isNotBlank() } ?: return false
    // The server hides usage-limit bookkeeping and the adapter's stop echoes: they show nothing.
    return cards.any { card ->
        val notice = (card.content as? build.cairn.contracts.TimelineContent.C)?.notice
        card.chatId == execution.chatId &&
            notice?.code == "failure" &&
            notice.prominent &&
            sameReason(notice.detail.orEmpty(), error)
    }
}

@Composable
internal fun ChatWaitingNotice(
    notice: ChatWaitNotice,
    openConnections: () -> Unit,
    canManage: Boolean = true,
) {
    Notice(
        if (notice.account != null && !canManage)
            "Demandez au propriétaire de reconnecter le compte. Votre message est conservé."
        else notice.message,
        Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        if (notice.account != null) NoticeTone.WARNING else NoticeTone.INFO,
        title = notice.account?.let { "Compte $it requis" } ?: "Conversation en attente",
        icon = if (notice.account != null) CairnIcons.Key else CairnIcons.Hourglass,
        maxLines = 3,
        action =
            if (notice.account != null && canManage)
                ({ TextButton(onClick = openConnections) { Text("Ouvrir les connexions") } })
            else null,
    )
}

/**
 * A second device can resolve a message while we miss its cancellation. Once the server owns it,
 * never restore it from an optimistic local copy.
 */
internal fun optimisticMessage(
    outgoing: ChatMessage?,
    chat: Chat?,
    cards: List<TimelineCard> = emptyList(),
): ChatMessage? = outgoing?.takeUnless { pending ->
    pending.id in chat?.resolvedDeliveryIds.orEmpty() ||
        chat?.messages.orEmpty().any { it.id == pending.id } ||
        cards.any {
            (it.content as? build.cairn.contracts.TimelineContent.A)?.messageId == pending.id
        }
}

/** The server's durable dispatch queue is not necessarily a waiting user message. */
internal fun chatDelivery(
    chat: Chat?,
    cards: List<TimelineCard>,
    outgoing: ChatMessage? = null,
    foregroundSubagent: Boolean = false,
): ChatDelivery {
    val acknowledged =
        cards
            .mapNotNull { (it.content as? build.cairn.contracts.TimelineContent.A)?.messageId }
            .toSet()
    val messages =
        chat?.messages.orEmpty().filter { it.status in setOf("queued", "sending") }.toMutableList()
    optimisticMessage(outgoing, chat)?.let { messages.add(it) }
    val active = chat?.execution?.active == true
    // A scheduled wait resumes the task before queued follow-ups start, unless a person queued one:
    // that one replaces the wait once the turn ends. After a turn that failed
    // or stopped, the next message starts a new one: what it never delivered came back unsent.
    val wakeup = chat?.wakeup
    val resume = chat?.waitResume
    val heldByWait =
        wakeup != null &&
            resume != null &&
            resume.wakeupId == wakeup.id &&
            (resume.state == "stopping" || resume.state == "environment_lost")
    val canStart = chat?.paused != true && !active && scheduledWakeup(chat) == null && !heldByWait
    val sending = mutableListOf<SendingMessage>()
    val queued = mutableListOf<ChatMessage>()
    messages.forEachIndexed { index, message ->
        if (message.id in acknowledged) return@forEachIndexed
        val local =
            message.id == outgoing?.id && chat?.messages.orEmpty().none { it.id == message.id }
        val starting = active && chat?.execution?.chatExecution?.messageId == message.id
        val steering =
            active &&
                message.mode == "steer" &&
                (chat?.paused != true || message.questionId != null)
        if (local || starting || steering || (canStart && index == 0)) {
            // Private/question responses are rendered only from the server transcript.
            if (message.questionId == null) {
                val notice = chatWaitNotice(chat?.execution)
                val provider =
                    chat?.execution?.provider
                        ?: message.provider.ifBlank { chat?.provider.orEmpty() }
                val label =
                    when {
                        notice?.account != null -> "En attente d’un compte ${notice.account}"
                        notice != null || local || message.mode != "steer" -> ""
                        foregroundSubagent && provider == "claude" && !starting ->
                            "En attente de Claude Code · un sous-agent travaille encore"
                        provider.isBlank() -> "En attente de l’agent"
                        else -> "En attente de ${providerLabel(provider)}"
                    }
                sending.add(
                    SendingMessage(
                        message,
                        label,
                        held = notice != null,
                    )
                )
            }
        } else queued.add(message)
    }
    return ChatDelivery(sending, queued)
}

internal fun outcomeLabel(outcome: TaskOutcome) =
    when (outcome.status) {
        "blocked" -> "Tâche bloquée"
        else -> "Votre réponse est nécessaire"
    }

/**
 * Completion is implicit: only a succeeded turn's outcome that needs attention appears beneath the
 * reply.
 */
internal fun visibleOutcome(execution: ConversationExecution?) =
    execution?.takeIf { it.status == "succeeded" }?.outcome?.takeIf { it.status != "completed" }

@Composable
internal fun AttentionOutcome(
    outcome: TaskOutcome,
    agent: String,
    actions: (@Composable () -> Unit)? = null,
    /** The card appeared while the conversation was open, so its warning settles once. */
    arriving: Boolean = false,
) {
    var expanded by
        rememberSaveable(outcome.messageId, outcome.reportedAt) { mutableStateOf(false) }
    val turn by animateFloatAsState(if (expanded) 90f else 0f, momentSpec(), label = "evidence")
    val color = MaterialTheme.colorScheme.error
    Surface(
        modifier = Modifier.fillMaxWidth(),
        color = MaterialTheme.colorScheme.errorContainer,
        shape = RoundedCornerShape(16.dp),
    ) {
        Column(Modifier.padding(horizontal = 12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    Icons.Default.Info,
                    null,
                    Modifier.size(16.dp).markArrival(arriving).testTag("outcome-mark"),
                    tint = color,
                )
                Spacer(Modifier.width(8.dp))
                Text(
                    outcomeLabel(outcome),
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.labelMedium,
                    color = color,
                )
                TextButton(onClick = { expanded = !expanded }) {
                    Text(if (expanded) "Masquer" else "Détails")
                    Icon(
                        CairnIcons.Right,
                        null,
                        Modifier.size(16.dp).rotate(turn).testTag("outcome-chevron"),
                    )
                }
            }
            Markdown(outcome.reason)
            actions?.invoke()
            // The reader opens and closes the evidence, so it always moves unless animations are
            // off.
            Moment(expanded, live = true) {
                Column {
                    outcome.evidence.forEach { evidence ->
                        HorizontalDivider(Modifier.padding(vertical = 12.dp))
                        Markdown(evidence)
                    }
                    Text(
                        "Rapporté par $agent · ${date(outcome.reportedAt)}",
                        Modifier.padding(vertical = 12.dp),
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@Composable
internal fun ConversationHeader(
    title: String,
    project: String?,
    status: String?,
    harness: String? = null,
    headerBounds: (Int, Int) -> Unit = { _, _ -> },
    choose: () -> Unit,
    requester: ChatRequester? = null,
    openRequester: (String) -> Unit = {},
    diskWait: DiskWait? = null,
    modifier: Modifier = Modifier,
    /** A page opened over another one closes instead of listing the conversations. */
    leave: (() -> Unit)? = null,
    actions: @Composable RowScope.() -> Unit,
) {
    var preview by remember { mutableStateOf(false) }
    var diskOpen by remember(diskWait != null) { mutableStateOf(false) }
    Row(
        modifier
            .fillMaxWidth()
            .zIndex(2f)
            .onGloballyPositioned { headerBounds(it.positionInRoot().y.toInt(), it.size.height) }
            .testTag("conversation-header")
            .padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        val container = MaterialTheme.colorScheme.surface.copy(alpha = .93f)
        if (leave != null)
            RoundAction(
                "Fermer",
                CairnIcons.Close,
                container = container,
                outlined = true,
                onClick = leave,
            )
        else
            FilNavigationBadge(LocalFilAttention.current) {
                RoundAction(
                    "Conversations",
                    SignalIcons.List,
                    container = container,
                    outlined = true,
                    onClick = choose,
                )
            }
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            Surface(
                modifier = Modifier.widthIn(max = 540.dp),
                color = MaterialTheme.colorScheme.surface.copy(alpha = .94f),
                shape = RoundedCornerShape(24.dp),
                shadowElevation = 2.dp,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            ) {
                // Sibling targets let Compose resolve touch expansion independently
                // for the title and the status below it.
                Column(Modifier.width(IntrinsicSize.Max)) {
                    Row(
                        Modifier.fillMaxWidth()
                            .heightIn(min = if (diskWait == null) 48.dp else 24.dp)
                            .clickable {
                                preview = true
                                Analytics.track("conversation_title_opened")
                            }
                            .semantics {
                                contentDescription =
                                    listOfNotNull(
                                            "Titre de la conversation : $title",
                                            harness?.let {
                                                "Dernier harness : ${providerLabel(it)}"
                                            },
                                        )
                                        .joinToString(" · ")
                                if (diskWait != null) stateDescription = diskWait.label
                                else if (!status.isNullOrBlank()) stateDescription = status
                            }
                            .padding(horizontal = 14.dp)
                            .padding(top = 5.dp, bottom = if (diskWait == null) 5.dp else 0.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement =
                            Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                    ) {
                        if (requester != null)
                            Text(
                                "↳",
                                color = signal.answer,
                                style = MaterialTheme.typography.titleMedium,
                            )
                        else if (!project.isNullOrBlank())
                            Icon(
                                CairnIcons.Folder,
                                "Projet : $project",
                                Modifier.size(16.dp),
                                tint = MaterialTheme.colorScheme.primary,
                            )
                        Text(
                            title,
                            Modifier.weight(1f, fill = false),
                            style = MaterialTheme.typography.titleSmall,
                            maxLines = if (diskWait == null) 2 else 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (diskWait != null) {
                        Row(
                            Modifier.fillMaxWidth()
                                .heightIn(min = 24.dp)
                                .clickable(onClickLabel = "Espace disque requis") {
                                    diskOpen = true
                                    Analytics.track("conversation_disk_wait_opened")
                                }
                                .padding(start = 14.dp, end = 14.dp, bottom = 5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement =
                                Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally),
                        ) {
                            Text(
                                diskWait.label,
                                Modifier.weight(1f, fill = false),
                                color = signal.warning,
                                style = MaterialTheme.typography.labelSmall,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Icon(
                                CairnIcons.Down,
                                null,
                                Modifier.size(14.dp).rotate(if (diskOpen) 180f else 0f),
                                tint = signal.warning,
                            )
                        }
                    }
                }
            }
            if (diskOpen && diskWait != null) {
                Box(Modifier.align(Alignment.BottomCenter)) {
                    DiskWaitDropdown(diskWait) { diskOpen = false }
                }
            }
            DropdownMenu(
                expanded = preview,
                onDismissRequest = { preview = false },
                modifier = Modifier.widthIn(max = 360.dp),
            ) {
                Column(
                    Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        if (requester != null) "Tâche déléguée" else "Conversation",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.primary,
                    )
                    Text(title, style = MaterialTheme.typography.titleMedium)
                    if (requester != null)
                        RequesterLink(requester) {
                            preview = false
                            openRequester(it)
                        }
                    if (!project.isNullOrBlank())
                        Text("Projet · $project", style = MaterialTheme.typography.bodyMedium)
                }
                DropdownMenuItem(
                    text = { Text("Changer de conversation") },
                    leadingIcon = { Icon(Icons.Default.List, null) },
                    onClick = {
                        preview = false
                        choose()
                    },
                )
            }
        }
        actions()
    }
}

/** The agent opens its conversation's panel, and shows whether it is working. */
@Composable
internal fun PanelAction(
    agentName: String,
    agentId: String,
    working: Boolean,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        modifier =
            Modifier.size(48.dp).semantics {
                contentDescription = "Panneau de la conversation"
                if (working) stateDescription = "$agentName travaille"
            },
        color = androidx.compose.ui.graphics.Color.Transparent,
        shape = RoundedCornerShape(16.dp),
    ) {
        Box(contentAlignment = Alignment.Center) {
            if (working) WorkingAvatar(agentName, agentId, 38.dp)
            else AgentAvatar(agentName, agentId, 40.dp)
        }
    }
}

@Composable
internal fun RequesterLink(requester: ChatRequester, open: (String) -> Unit) {
    Surface(
        onClick = { open(requester.chatId) },
        modifier = Modifier.fillMaxWidth().testTag("chat-requester"),
        shape = RoundedCornerShape(14.dp),
        color = MaterialTheme.colorScheme.surfaceVariant,
    ) {
        Column(Modifier.padding(12.dp)) {
            Text(
                "↳ Délégué par",
                color = signal.answer,
                style = MaterialTheme.typography.labelMedium,
            )
            Text(
                requester.title.ifBlank { "Nouvelle conversation" },
                style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
}

@Composable
internal fun DetailSheet(
    title: String,
    close: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        Row(
            Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(title, Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
            ActionIcon("Fermer $title", Icons.Default.Close, onClick = close)
        }
        Box(Modifier.fillMaxHeight(0.85f)) { Page(content = content) }
    }
}

/** Messages a failed or stopped turn returned to this person, oldest first, not yet restored. */
internal fun returnedMessages(
    chat: Chat?,
    account: String?,
    restored: Set<String> = emptySet(),
): List<ChatMessage> =
    if (chat == null || account.isNullOrEmpty()) emptyList()
    else
        chat.messages.filter {
            it.status == "cancelled" && it.returnedTo == account && it.id !in restored
        }

internal data class RestoredComposer(
    val text: String,
    val attachments: List<build.cairn.contracts.ChatAttachment>,
    val provider: String,
    val model: String,
    val reasoning: String,
    val speed: String,
    val plan: Boolean,
)

/**
 * The composer state returned messages restore: their text ahead of the draft, and the choices of
 * the oldest one. A plan request stays one, so a returned plan never changes files, and a returned
 * goal stays a command, which must come first.
 */
internal fun restoredComposer(
    returned: List<ChatMessage>,
    draft: String,
    goal: build.cairn.contracts.ChatGoal? = null,
    review: SensitiveDraft = SensitiveDraft(),
): RestoredComposer {
    val first = returned.firstOrNull()
    // A restore repeated after a reload does not add a block the draft already holds whole.
    val paragraphs = draft.split("\n\n").map { it.trim() }.toSet()
    val boundedDraft = "\n\n${draft.trim()}\n\n"
    fun alreadyRestored(text: String) =
        if ("\n\n" in text) "\n\n$text\n\n" in boundedDraft else text in paragraphs

    val texts =
        returned
            .mapNotNull { message ->
                val text = commandText(message.text, goal)
                if (text.isEmpty() || alreadyRestored(text)) null
                else review.captureReturned(message.id, text, ::alreadyRestored)
            }
            .sortedBy { goalCommand(it) == null }
    return RestoredComposer(
        text = (texts + draft.trim()).filter { it.isNotEmpty() }.joinToString("\n\n"),
        attachments = returned.flatMap { it.attachments },
        provider = first?.provider.orEmpty(),
        model = first?.model.orEmpty(),
        reasoning = first?.reasoning.orEmpty(),
        speed = first?.speed.orEmpty(),
        plan = returned.any { it.plan == true },
    )
}

/**
 * After a Stop, even one still settling, or a failed turn, the next message resumes an empty paused
 * queue.
 */
internal fun resumesOnSend(chat: Chat?, queued: Int): Boolean {
    val stopped =
        chat?.execution?.status in setOf("failed", "interrupted", "cancelled") ||
            chat?.execution?.cancelRequestedAt != null
    // A turn message still unacknowledged when it stopped, or steering already claimed by it,
    // may be held for a replay first.
    val turn = chat?.execution?.chatExecution?.messageId
    val starting =
        chat?.messages.orEmpty().any {
            it.status == "sending" || (it.id == turn && it.status == "queued")
        }
    return chat?.paused == true && queued == 0 && stopped && !starting
}
