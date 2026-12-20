package build.cairn.app.ui

import androidx.compose.material3.*
import androidx.compose.runtime.*
import build.cairn.app.data.*
import kotlinx.serialization.json.JsonObject

internal class ForkProposal(val text: String) {
    var current by mutableStateOf(true)
}

internal data class DecisionChat(
    val vm: CairnViewModel,
    val state: Workspace,
    val chat: Chat,
    val composerProvider: String,
    val steers: Boolean,
    val resumes: Boolean,
    val canReview: Boolean,
    val source: Long?,
    val fork: (Long, ForkProposal) -> Unit,
)

internal val LocalDecisionChat = compositionLocalOf<DecisionChat?> { null }

internal fun ChatQuestion.acceptsReceipt(requestId: String): Boolean =
    messageId == requestId && (status == "answering" || status == "answered")

internal class QuestionReview(
    val field: String,
    val text: String,
    val destination: String,
    val agentId: String,
    val receipt: (String) -> Unit,
) {
    var current = true

    fun report(response: ChatQuestion, requestId: String) {
        val accepted = response.acceptsReceipt(requestId)
        countReplyEvent(if (accepted) "accepted" else "pending")
        receipt(if (accepted) "Acceptée · $requestId" else "Livraison non confirmée · $requestId")
    }
}

internal val LocalQuestionReview = compositionLocalOf<QuestionReview?> { null }

internal fun Chat.replyDestination(targetProvider: String? = provider) =
    listOfNotNull(title, agentName, targetProvider).filter { it.isNotBlank() }.joinToString(" · ")

internal fun Chat.replyRoute(resumes: Boolean = false, steers: Boolean = false) =
    when {
        exclusiveSuspended || (paused && !resumes) ->
            if (wakeup != null)
                "L’envoi remplace l’attente programmée. Mise en file jusqu’à la reprise."
            else "Mise en file jusqu’à la reprise."
        resumes ->
            if (wakeup != null) "L’envoi remplace l’attente programmée et relance la conversation."
            else "L’envoi relance la conversation."
        wakeup != null -> "L’envoi remplace l’attente programmée."
        execution?.status == "running" && steers ->
            "Oriente le travail en cours si possible, sinon lance un tour ensuite."
        execution?.status in listOf("waiting", "queued", "running") ->
            "Mise en file jusqu’à la disponibilité de l’agent."
        else -> "L’envoi lance un tour."
    }

@Composable
internal fun ReplyDecision(result: JsonObject, payload: String) {
    val context = LocalDecisionChat.current ?: return
    val chat = context.chat
    val destination = chat.replyDestination()
    val style = MaterialTheme.typography.labelMedium
    val palette = replyPalette()
    val composer = chat.replyDestination(context.composerProvider)
    Text(
        "Cairn · $composer · Message · ${chat.replyRoute(context.resumes, context.steers)}",
        style = style,
        color = palette.muted,
    )
    if (context.canReview && context.source != null && payload.isNotBlank()) {
        val proposal =
            remember(chat.id, chat.agentId, context.source, payload) { ForkProposal(payload) }
        DisposableEffect(proposal) { onDispose { proposal.current = false } }
        ReplyButton(
            "Brouillon dans un fork",
            { context.fork(context.source, proposal) },
            icon = "🌿",
            enabled = !context.state.busy,
        )
    }
    val id =
        result.string("questionId").ifEmpty {
            return
        }
    val question = chat.questions.find { it.id == id && it.chatId == chat.id }
    val active = chat.execution?.status == "running"
    var receipt by remember(chat.id, id) { mutableStateOf("") }
    val status =
        when (question?.status) {
            "cancelled" -> if (question.messageId != null) "Livraison non confirmée" else "Retirée"
            "answered" -> "Réponse envoyée"
            "answering" -> "Acceptée · En attente de livraison"
            "pending" ->
                when {
                    receipt.isNotBlank() -> receipt
                    chat.exclusiveSuspended -> "En attente · Suspendue (exclusivité)"
                    active && question.blocking -> "En attente · L’agent attend votre réponse"
                    active -> "En attente · L’agent peut continuer"
                    else -> "En attente · Répondez à votre rythme"
                }
            else -> "Expirée ou indisponible"
        }
    val tone =
        when (question?.status) {
            "answered" -> palette.mint
            "pending",
            "answering" -> palette.sun
            else -> palette.peach
        }
    ReplyPill("Question · $status ${question?.messageId.orEmpty()}", tone, icon = "💬")
    if (question?.status != "pending" || receipt.isNotBlank()) return
    val target = result.string("questionField")
    val field =
        if (target.isBlank()) question.fields.singleOrNull()
        else question.fields.find { it.id == target }
    if (field == null || field.secret || payload.length > 10000) {
        Text(
            "Utilisez le formulaire de la conversation pour répondre.",
            style = style,
            color = palette.muted,
        )
        return
    }
    if (!context.canReview || payload.isBlank()) return
    var review by
        remember(chat.id, chat.agentId, id, field.id, destination, payload) {
            mutableStateOf<QuestionReview?>(null)
        }
    Text(field.title)
    ReplyButton(
        "Vérifier la réponse à la question",
        { review = QuestionReview(field.id, payload, destination, chat.agentId) { receipt = it } },
        style = ReplyButtonStyle.Primary,
        icon = "✅",
        enabled = !context.state.busy,
    )
    review?.let { check ->
        DisposableEffect(check) { onDispose { check.current = false } }
        CompositionLocalProvider(LocalQuestionReview provides check) {
            QuestionDialog(context.vm, context.state, question, listOf(question), {}) {
                review = null
            }
        }
    }
}
