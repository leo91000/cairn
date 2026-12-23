package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Chat
import build.cairn.app.data.ChatSideQuestion
import build.cairn.app.data.TimelineCard
import build.cairn.app.data.Workspace
import build.cairn.contracts.AskChatSideQuestionInput
import build.cairn.contracts.ChatSideQuestionInput
import build.cairn.contracts.SideQuestionInput
import build.cairn.contracts.SideQuestionUnavailable
import build.cairn.contracts.TimelineContent
import build.cairn.contracts.askChatSideQuestion
import build.cairn.contracts.cancelChatSideQuestion
import java.util.UUID

/**
 * What a reply can do with side questions: ask about it while the agent works, or show those asked
 * about it. Provided around the conversation; replies elsewhere offer neither.
 */
internal class SideQuestionActions(
    val canAsk: Boolean,
    val counts: Map<String, Int>,
    val ask: (itemId: String, quote: String, replyEventId: Long?) -> Unit,
    val show: (itemId: String, replyEventId: Long?, lastEventId: Long?) -> Unit,
)

internal val LocalSideQuestions = compositionLocalOf<SideQuestionActions?> { null }

/**
 * Lays out an action without adding to its line's height: its touch target overflows the line,
 * centred on it. Actions that appear and disappear then never move the history.
 */
internal fun Modifier.withoutLineHeight() = layout { measurable, constraints ->
    val placeable = measurable.measure(constraints.copy(minHeight = 0))
    layout(placeable.width, 0) { placeable.place(0, -placeable.height / 2) }
}

/** Asks about the passage selected in a reply, from its text selection menu. */
internal val LocalSideQuestionAsk = compositionLocalOf<((String) -> Unit)?> { null }

internal data class SideQuestionDraft(
    val text: String,
    val quote: String,
    val itemId: String,
    val replyEventId: Long?,
    val revision: Long,
)

/** At most [count] code points, as the server counts them, never cutting an emoji. */
internal fun String.takeCodePoints(count: Int): String =
    substring(0, offsetByCodePoints(0, minOf(count, codePointCount(0, length))))

/** The side questions of one conversation, and the answers its user has already read. */
@Stable
internal class SideQuestionState {
    var open by mutableStateOf(false)
    var itemId by mutableStateOf("")
    var replyEventId by mutableStateOf<Long?>(null)
    var quote by mutableStateOf("")
    var text by mutableStateOf("")
    /** Shows only the side questions about one reply. */
    var focus by mutableStateOf("")
    var focusEventId by mutableStateOf<Long?>(null)
    var focusLastEventId by mutableStateOf<Long?>(null)
    /** Why « Voir la réponse » could not show the reply. */
    var notice by mutableStateOf("")
    private var seen by mutableStateOf<Set<String>?>(null)
    private var submission = ""
    private var submissionKey = ""
    private var revision = 0L

    fun draft() = SideQuestionDraft(text, quote, itemId, replyEventId, revision)

    fun editText(value: String) {
        if (text != value) revision++
        text = value
    }

    fun clearQuote() {
        if (quote.isNotEmpty()) revision++
        quote = ""
    }

    fun showAll() {
        if (focus.isNotEmpty()) revision++
        focus = ""
    }

    fun ask(itemId: String, quote: String, replyEventId: Long? = null) {
        revision++
        this.itemId = itemId
        this.replyEventId = replyEventId
        this.quote = quote.trim().takeCodePoints(4000)
        focus = ""
        focusEventId = null
        focusLastEventId = null
        notice = ""
        open = true
    }

    /** Opens the screen, on the side questions about one reply when [itemId] is given. */
    fun show(itemId: String = "", replyEventId: Long? = null, lastEventId: Long? = replyEventId) {
        revision++
        // Questions asked from a reply's sheet are about that reply.
        if (itemId.isNotEmpty() && (itemId != this.itemId || replyEventId != this.replyEventId)) {
            this.itemId = itemId
            quote = ""
        }
        if (itemId.isNotEmpty()) this.replyEventId = replyEventId
        focus = itemId
        focusEventId = replyEventId
        focusLastEventId = lastEventId
        notice = ""
        open = true
    }

    /** Reopens the screen when the reply a question is about is not loaded. */
    fun unreachable(itemId: String, replyEventId: Long?) {
        show(itemId, replyEventId)
        notice =
            "Cette réponse n’est pas dans la conversation chargée. Remontez pour charger les messages précédents, puis réessayez."
    }

    /** Keeps the focused reply's range current as streaming or older pages extend it. */
    fun follow(cards: List<TimelineCard>) {
        if (focus.isEmpty()) return
        val anchor = focusEventId ?: return
        val card =
            cards.firstOrNull {
                (it.content as? build.cairn.contracts.TimelineContent.B)?.itemId == focus &&
                    anchor in it.position..it.source
            } ?: return
        focusEventId = card.position
        focusLastEventId = card.source
    }

    /**
     * Remembers the answers the user has seen: those already settled when the conversation opened,
     * and every answer once the sheet shows them. Call it outside composition.
     */
    fun observe(questions: List<ChatSideQuestion>) {
        val settled =
            questions
                .filter { it.status != "pending" && (seen == null || shows(it)) }
                .map { it.id }
                .toSet()
        val known = seen
        if (known == null || (open && !known.containsAll(settled))) seen = known.orEmpty() + settled
    }

    /** Answers that arrived since the conversation opened, until the sheet shows them. */
    fun unread(questions: List<ChatSideQuestion>): List<ChatSideQuestion> {
        val known = seen ?: return emptyList()
        return questions.filter { it.status in setOf("answered", "failed") && it.id !in known }
    }

    /** The idempotency key of a submission, renewed only when its content changes. */
    fun submissionId(content: String): String {
        if (submissionKey != content) {
            submissionKey = content
            submission = UUID.randomUUID().toString()
        }
        return submission
    }

    /** Asked: the next question remains about the focused reply, if any. */
    fun submitted(sent: SideQuestionDraft, id: String) {
        if (submission == id) submissionKey = ""
        if (draft() != sent) return
        text = ""
        quote = ""
        itemId = focus
        if (focus.isEmpty()) replyEventId = null
    }

    fun shows(question: ChatSideQuestion): Boolean {
        if (focus.isEmpty()) return true
        if (question.itemId != focus) return false
        if (question.replyEventId.isEmpty()) return true
        val id = question.replyEventId.toLongOrNull()
        val first = focusEventId
        val last = focusLastEventId
        return id != null && first != null && last != null && id in first..last
    }
}

private fun engine(provider: String?) =
    when (provider) {
        "claude" -> "Claude Code"
        "codex" -> "Codex"
        "opencode" -> "OpenCode"
        "antigravity" -> "Antigravity"
        else -> "L’agent"
    }

internal fun hasSideQuestionAction(chat: Chat?): Boolean =
    chat != null && (chat.canAskSideQuestion || chat.sideQuestions.isNotEmpty())

internal class SideQuestionStatus(chat: Chat, side: SideQuestionState) {
    val pending = chat.sideQuestions.any { it.status == "pending" }
    private val unread = side.unread(chat.sideQuestions)
    val answers = unread.count { it.status == "answered" }
    val failures = unread.count { it.status == "failed" }
    val announcement =
        listOfNotNull(
                if (pending) "${engine(chat.provider)} répond" else null,
                if (answers > 0) "Réponse prête ($answers)" else null,
                if (failures > 0) "Sans réponse ($failures)" else null,
            )
            .joinToString(" · ")
            .takeIf { it.isNotEmpty() }
            ?.let { "Question à côté · $it" }
}

/** Keep announcements available while the working row is scrolled out of the history. */
@Composable
internal fun SideQuestionAnnouncement(status: SideQuestionStatus?) {
    Box(
        Modifier.size(1.dp).testTag("side-question-status").semantics {
            contentDescription = status?.announcement.orEmpty()
            liveRegion = LiveRegionMode.Polite
        }
    )
}

@Composable
internal fun SideQuestionButton(
    chat: Chat,
    side: SideQuestionState,
    status: SideQuestionStatus = SideQuestionStatus(chat, side),
) {
    val hasQuestions = chat.sideQuestions.isNotEmpty()
    if (!hasQuestions && !chat.canAskSideQuestion) return

    val isPending = status.pending
    val answers = status.answers
    val hasUnreadAnswer = answers > 0
    val hasUnreadFailure = !hasUnreadAnswer && status.failures > 0
    val label =
        status.announcement
            ?: if (hasQuestions) "Questions à côté · Enregistrées (${chat.sideQuestions.size})"
            else "Poser une question à côté"

    val colors = MaterialTheme.colorScheme
    SignalRow(
        "Questions à côté",
        modifier =
            Modifier.testTag("side-question-button").semantics { contentDescription = label },
        leading = { DrawerMark(CairnIcons.SideQuestion, signal.answer) },
        trailing = {
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (isPending) CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
                if (hasUnreadAnswer || hasUnreadFailure) {
                    Badge(containerColor = if (hasUnreadFailure) colors.error else colors.primary) {
                        Text(if (hasUnreadFailure) "!" else answers.toString())
                    }
                } else if (hasQuestions && !isPending) {
                    Text(chat.sideQuestions.size.toString(), color = colors.onSurfaceVariant)
                }
                Icon(
                    CairnIcons.Right,
                    null,
                    Modifier.size(18.dp),
                    tint = colors.onSurfaceVariant,
                )
            }
        },
    ) {
        if (hasQuestions) side.show() else side.ask("", "")
    }
}

@Composable
internal fun SideQuestionScreen(
    vm: CairnViewModel,
    state: Workspace,
    chat: Chat,
    side: SideQuestionState,
    timeline: List<TimelineCard>,
    fromPanel: Boolean,
    closePanel: () -> Unit,
    reveal: (String, Long?) -> Unit,
) {
    Dialog(
        onDismissRequest = { side.open = false },
        properties =
            DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        Surface(Modifier.fillMaxSize().testTag("side-question-screen")) {
            Column(Modifier.safeDrawingPadding()) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (fromPanel)
                        ActionIcon("Retour au panneau", CairnIcons.Back) { side.open = false }
                    else Icon(CairnIcons.SideQuestion, null, Modifier.padding(12.dp).size(20.dp))
                    Text(
                        "Questions à côté",
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.titleMedium,
                    )
                    ActionIcon("Fermer les questions à côté", CairnIcons.Close) {
                        side.open = false
                        closePanel()
                    }
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                Box(
                    Modifier.fillMaxWidth().weight(1f).padding(horizontal = 16.dp, vertical = 8.dp)
                ) {
                    SideQuestionPanel(vm, state, chat, side, timeline, reveal)
                }
            }
        }
    }
}

/** Keep the field above the keyboard even in landscape or a split window. */
@Composable
internal fun SideQuestionPanel(
    vm: CairnViewModel,
    state: Workspace,
    chat: Chat,
    side: SideQuestionState,
    timeline: List<TimelineCard> = emptyList(),
    reveal: (String, Long?) -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val compact = maxHeight < 280.dp
        Column(
            Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(if (compact) 2.dp else 10.dp),
        ) {
            SideQuestionContent(vm, state, chat, side, timeline, compact, reveal)
        }
    }
}

@Composable
private fun ColumnScope.SideQuestionContent(
    vm: CairnViewModel,
    state: Workspace,
    chat: Chat,
    side: SideQuestionState,
    timeline: List<TimelineCard>,
    compact: Boolean,
    reveal: (String, Long?) -> Unit,
) {
    val shown = chat.sideQuestions.filter(side::shows).asReversed()
    val focusManager = LocalFocusManager.current
    var explain by remember { mutableStateOf(false) }
    val history = rememberScrollState()
    LaunchedEffect(side.focus, shown.firstOrNull()?.id) { history.scrollTo(0) }

    Column(
        Modifier.weight(1f).verticalScroll(history),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (compact && chat.canAskSideQuestion) SideQuestionContext(side)
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(
                "Cet échange reste séparé du fil principal.",
                Modifier.weight(1f),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            ActionIcon("Fonctionnement des questions à côté", Icons.Default.Info) {
                explain = !explain
            }
        }
        if (explain) {
            Text(
                "${engine(chat.provider)} répond à partir de la conversation en refusant les outils demandés, pendant qu’il continue son travail. Une question à côté ne modifie ni la réponse en cours ni l’historique.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (chat.provider == "claude")
                Text(
                    "Claude refuse les outils demandés, mais les hooks de politique gérée par l’opérateur peuvent s’exécuter avant ce refus et produire des effets. Retirer une question ne peut pas annuler les effets déjà produits.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            else if (chat.provider == "antigravity")
                Text(
                    "Antigravity répond à partir de la conversation enregistrée jusqu’à sa dernière étape terminée, pas de l’étape en cours.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            else if (chat.provider == "codex")
                Text(
                    "Codex répond en un seul message. S’il tente d’exécuter un outil, comme une commande, l’outil ne s’exécute pas et la question échoue. Une recherche web activée pour l’agent peut quand même s’exécuter sur les serveurs d’OpenAI pendant ce message ; elle est en lecture seule.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
        }
        if (!chat.canAskSideQuestion)
            Notice(
                // The server's reason, worded in French.
                when (chat.sideQuestionUnavailable) {
                    SideQuestionUnavailable.BETWEEN_REPLIES ->
                        "Les questions à côté sont possibles pendant que l’agent travaille sur une réponse. Envoyez plutôt un message."
                    SideQuestionUnavailable.CODEX_RELEASE ->
                        "Cette version de Codex ne peut pas répondre aux questions à côté dans Cairn : il faut une version stable, 0.172.0 ou plus récente. Posez-la dans la conversation."
                    SideQuestionUnavailable.OPENCODE ->
                        "OpenCode ne peut pas encore répondre aux questions à côté dans Cairn. Posez-la dans la conversation."
                    SideQuestionUnavailable.UNKNOWN_AGENT ->
                        "Cet agent ne peut pas répondre aux questions à côté dans Cairn. Posez-la dans la conversation."
                    SideQuestionUnavailable.STOPPING ->
                        "La réponse s’arrête. Posez-la dans la conversation quand elle reprend."
                    SideQuestionUnavailable.COMPACTING ->
                        "La conversation compacte son contexte. Réessayez une fois la compaction terminée."
                    SideQuestionUnavailable.CLAUDE_RELEASE ->
                        "Cette version de Claude Code ne peut pas répondre aux questions à côté dans Cairn : il faut une version stable, 2.1.308 ou plus récente. Posez-la dans la conversation."
                    SideQuestionUnavailable.NOT_OFFERED ->
                        "${engine(chat.provider)} n’a pas encore proposé de questions à côté pour cette réponse. Réessayez dans un instant ; s’il ne le fait jamais, son runtime doit peut-être être mis à jour."
                    null ->
                        chat.sideQuestionReason
                            ?: "Les questions à côté ne sont pas disponibles pour cette réponse."
                },
                icon = CairnIcons.SideQuestion,
                maxLines = 4,
            )
        state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (side.notice.isNotEmpty()) Text(side.notice, color = MaterialTheme.colorScheme.error)
        if (side.focus.isNotEmpty())
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "À propos d’une réponse",
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                TextButton(onClick = { side.showAll() }) { Text("Tout afficher") }
            }
        if (shown.isEmpty() && chat.canAskSideQuestion)
            Column(
                Modifier.fillMaxWidth().padding(vertical = 12.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(
                    CairnIcons.SideQuestion,
                    null,
                    Modifier.size(28.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
                Text("Une question en passant ?", style = MaterialTheme.typography.titleSmall)
                Text(
                    "${engine(chat.provider)} continue son travail.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        shown.forEach { question ->
            val preview =
                remember(question, timeline) {
                    val anchor = question.replyEventId.toLongOrNull()
                    question.quote.ifBlank {
                        if (question.itemId.isEmpty()) return@remember ""
                        val source = timeline.firstOrNull { card ->
                            (card.content as? TimelineContent.B)?.itemId == question.itemId &&
                                (anchor == null || anchor in card.position..card.source)
                        }
                        source?.messageText().orEmpty().trim().takeCodePoints(240).ifEmpty {
                            "Message d’origine"
                        }
                    }
                }
            SideQuestionRow(vm, state, question, preview) {
                side.open = false
                reveal(question.itemId, question.replyEventId.toLongOrNull())
            }
        }
    }
    if (chat.canAskSideQuestion) {
        if (!compact) SideQuestionContext(side)
        OutlinedTextField(
            value = side.text,
            onValueChange = { side.editText(it.takeCodePoints(4000)) },
            enabled = !state.busy,
            maxLines = if (compact) 1 else 4,
            shape = RoundedCornerShape(20.dp),
            modifier = Modifier.fillMaxWidth(),
            label = {
                Text(
                    when {
                        side.quote.isNotEmpty() -> "Votre question sur ce passage"
                        side.itemId.isNotEmpty() -> "Votre question sur cette réponse"
                        else -> "Votre question"
                    }
                )
            },
            trailingIcon = {
                FilledIconButton(
                    onClick = {
                        val draft = side.draft()
                        val question = draft.text.trim()
                        val content =
                            listOf(chat.id, question, draft.quote, draft.itemId, draft.replyEventId)
                                .joinToString("\u0000")
                        val id = side.submissionId(content)
                        // Close the keyboard so the answer appears in view.
                        focusManager.clearFocus()
                        vm.perform {
                            api.askChatSideQuestion(
                                AskChatSideQuestionInput(
                                    chatId = chat.id,
                                    question =
                                        SideQuestionInput(
                                            id = id,
                                            text = question,
                                            quote = draft.quote,
                                            itemId = draft.itemId,
                                            replyEventId = draft.replyEventId?.toString().orEmpty(),
                                        ),
                                )
                            )
                            Analytics.track(
                                "conversation_side_question_asked",
                                mapOf(
                                    "coding_agent" to chat.provider,
                                    "has_selection" to draft.quote.isNotEmpty(),
                                ),
                            )
                            side.submitted(draft, id)
                        }
                    },
                    enabled = !state.busy && side.text.isNotBlank(),
                    modifier = Modifier.padding(end = 4.dp),
                ) {
                    Icon(Icons.Default.KeyboardArrowUp, "Demander")
                }
            },
        )
    }
}

@Composable
private fun SideQuestionContext(side: SideQuestionState) {
    if (side.itemId.isNotEmpty())
        TextButton(onClick = { side.ask("", "") }) { Text("Poser une question générale") }
    if (side.quote.isNotEmpty())
        Surface(
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            shape = RoundedCornerShape(12.dp),
        ) {
            Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.Top) {
                Text(
                    side.quote,
                    Modifier.weight(1f).padding(vertical = 10.dp),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                ActionIcon("Retirer le passage cité", CairnIcons.Close) {
                    side.clearQuote()
                }
            }
        }
}

@Composable
private fun SideQuestionRow(
    vm: CairnViewModel,
    state: Workspace,
    question: ChatSideQuestion,
    preview: String,
    reveal: () -> Unit,
) {
    Column(
        Modifier.fillMaxWidth().testTag("side-question").padding(vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val colors = MaterialTheme.colorScheme
        val linked = question.itemId.isNotEmpty()
        Column(
            Modifier.align(Alignment.End)
                .fillMaxWidth(.94f)
                .wrapContentWidth(Alignment.End)
                .background(
                    colors.secondaryContainer,
                    RoundedCornerShape(18.dp, 18.dp, 4.dp, 18.dp),
                )
                .padding(6.dp)
        ) {
            if (preview.isNotEmpty()) {
                Row(
                    Modifier.clip(RoundedCornerShape(12.dp, 12.dp, 6.dp, 6.dp))
                        .background(colors.surface.copy(alpha = .7f))
                        .then(
                            if (linked)
                                Modifier.clickable(
                                    role = Role.Button,
                                    onClickLabel = "Revenir au message d’origine",
                                    onClick = reveal,
                                )
                            else Modifier
                        )
                        .heightIn(min = 48.dp)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    Spacer(
                        Modifier.width(2.dp)
                            .height(28.dp)
                            .background(colors.primary.copy(alpha = .65f))
                    )
                    Text(
                        preview,
                        Modifier.weight(1f),
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodySmall,
                        color = colors.onSurfaceVariant,
                    )
                    if (linked)
                        Icon(
                            CairnIcons.External,
                            "Revenir au message d’origine",
                            Modifier.size(16.dp),
                            tint = colors.primary,
                        )
                }
            }
            Text(
                question.text,
                modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
                color = colors.onSecondaryContainer,
                style = MaterialTheme.typography.bodyMedium,
            )
        }
        // One persistent status per question, announced when the answer arrives: the
        // Markdown answer itself renders outside the Compose semantics tree.
        Row(
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (question.status == "pending") {
                Box(
                    Modifier.size(6.dp)
                        .clip(CircleShape)
                        .background(MaterialTheme.colorScheme.primary)
                )
                Spacer(Modifier.width(8.dp))
            }
            Text(
                when (question.status) {
                    "pending" -> "Réponse en cours…"
                    "answered" -> "${engine(question.provider)} · Répondue"
                    "failed" -> "Sans réponse"
                    else -> "Retirée"
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        when (question.status) {
            "answered" ->
                Box(Modifier.testTag("side-question-answer")) {
                    Markdown(question.answer.orEmpty())
                }
            "failed" ->
                Text(
                    question.error.orEmpty(),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
        }
        if (question.status == "pending")
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextButton(
                    onClick = {
                        vm.perform {
                            api.cancelChatSideQuestion(
                                ChatSideQuestionInput(
                                    chatId = question.chatId,
                                    sideQuestionId = question.id,
                                )
                            )
                        }
                    },
                    enabled = !state.busy,
                ) {
                    Text("Retirer")
                }
            }
    }
}
