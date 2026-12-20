@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.animation.core.animateFloatAsState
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.serialization.json.*

internal val LocalFocusMode = compositionLocalOf<(Boolean) -> Unit> { {} }

/** A pending send, with an explicit label for steering and account waits. */
internal data class SendingMessage(
    val message: ChatMessage,
    val label: String,
    val held: Boolean = false,
)

internal data class ChatDelivery(val sending: List<SendingMessage>, val queued: List<ChatMessage>)

/** [account] names the coding agent whose account the user must connect, reconnect or resume. */
internal data class ChatWaitNotice(val message: String, val account: String? = null)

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
    val provider = execution.accountRequired ?: return ChatWaitNotice(reason)
    return ChatWaitNotice(
        "Connectez ou réactivez un compte ${providerLabel(provider)} dans Connexions. Votre message est conservé et sera envoyé ensuite.",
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
    if (chat == null) return ConversationState(if (newChat) place else "", false)

    val execution = chat.execution?.status.orEmpty()
    val quota = chatQuota(chat.execution, emptyList())
    val working =
        execution == "running" && !chat.paused && !chat.exclusiveSuspended && quota == null
    val tasks = wait?.tasks?.size ?: 0
    val status =
        when {
            chat.paused -> "En pause"
            chat.exclusiveSuspended -> "Suspendue (exclusivité)"
            quota != null && quota.refusalTitle == null && !quota.requiresFollowUp ->
                "En attente de quota"
            // A turn waiting to start is the conversation's own business: its indicator explains a
            // lasting wait.
            scheduledWakeup(chat) != null -> waitStatus(chat.wakeup!!, now)
            // The turn that scheduled a ready wait shows no progress: it blocks the resume.
            execution == "running" && chat.waitResume?.state == "blocked" -> "Attente bloquée"
            execution in listOf("failed", "interrupted") ->
                return ConversationState(statusLabel(execution), working = false, failed = true)
            // The agent waits rather than works: say so.
            working && tasks == 1 -> "Tâche en arrière-plan"
            working && tasks > 1 -> "$tasks tâches en arrière-plan"
            else -> place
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
                val notice =
                    if (chat?.execution?.status == "queued") chatWaitNotice(chat.execution)
                    else null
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

/**
 * One compact bar: back, the conversation and its project, then the few actions that matter. It
 * names a status only when it needs a look; the avatar's ring shows work. Secondary information
 * belongs in the menu and the details sheet.
 */
@Composable
internal fun ConversationHeader(
    title: String,
    agent: String,
    agentKey: String,
    status: String,
    working: Boolean,
    /** The coding agent of the latest turn, marked on the avatar. */
    harness: String? = null,
    failed: Boolean = false,
    route: ConnectionRoute,
    /** Names the installation the connection dot describes. */
    installation: String? = null,
    /**
     * The subtitle is a status rather than the project or agent, so it reads as the button's state.
     */
    notable: Boolean = true,
    back: () -> Unit,
    choose: () -> Unit,
    /** A scheduled wait: its status counts down here, without recomposing the whole page. */
    wakeup: ChatWakeup? = null,
    /** The conversation that delegated this one, opened from the header. */
    requester: ChatRequester? = null,
    openRequester: (String) -> Unit = {},
    actions: @Composable RowScope.() -> Unit,
) {
    val status = wakeup?.let { waitStatus(it, rememberNow(it.id)) } ?: status
    Surface(Modifier.testTag("conversation-header"), color = MaterialTheme.colorScheme.background) {
        Column {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 2.dp, end = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                ActionIcon("Retour", CairnIcons.Back, onClick = back)
                Surface(
                    onClick = choose,
                    modifier =
                        Modifier.weight(1f).semantics {
                            contentDescription =
                                listOfNotNull(
                                        "Changer de conversation : $title",
                                        harness?.let { "Dernier harness : ${providerLabel(it)}" },
                                    )
                                    .joinToString(" · ")
                            // The subtitle's status is read with the button, not only on sight; a
                            // countdown would be re-read every minute, so it reads as a scheduled
                            // wait.
                            if (status.isNotBlank() && (notable || wakeup != null))
                                stateDescription =
                                    if (wakeup != null) statusLabel("waiting") else status
                        },
                    color = MaterialTheme.colorScheme.background,
                    shape = RoundedCornerShape(12.dp),
                ) {
                    Row(
                        Modifier.padding(vertical = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        // The comet ring turns while the agent is running this conversation.
                        if (working) WorkingAvatar(agent, agentKey, 36.dp, harness)
                        else AgentAvatar(agent, agentKey, 36.dp, harness = harness)
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(
                                    title,
                                    Modifier.weight(1f, fill = false),
                                    style = MaterialTheme.typography.titleMedium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Icon(
                                    CairnIcons.Down,
                                    null,
                                    Modifier.padding(start = 2.dp).size(16.dp),
                                )
                            }
                            if (status.isNotBlank())
                                Row(
                                    Modifier.padding(top = 2.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    ConnectionDot(
                                        route,
                                        description =
                                            "Connexion : ${listOfNotNull(installation, route.label).joinToString(" · ")}",
                                    )
                                    Spacer(Modifier.width(6.dp))
                                    Text(
                                        status,
                                        style = MaterialTheme.typography.labelMedium,
                                        color =
                                            if (failed) MaterialTheme.colorScheme.error
                                            else MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                        }
                    }
                }
                actions()
            }
            if (requester != null)
                Text(
                    "↳ Délégué par ${requester.title.ifBlank { "Nouvelle conversation" }}",
                    Modifier.padding(start = 56.dp, end = 16.dp, bottom = 6.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .clickable { openRequester(requester.chatId) }
                        .testTag("chat-requester"),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.primary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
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
 * the oldest one. A plan request stays one, so a returned plan never changes files.
 */
internal fun restoredComposer(returned: List<ChatMessage>, draft: String): RestoredComposer {
    val first = returned.firstOrNull()
    // A restore repeated after a reload does not add a block the draft already holds whole.
    val blocks = draft.split("\n\n").map { it.trim() }.toSet()
    val texts = returned.map { it.text.trim() }.filter { it.isNotEmpty() && it !in blocks }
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
