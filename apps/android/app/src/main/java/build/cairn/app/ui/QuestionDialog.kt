@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package build.cairn.app.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.AnswerChatQuestionInput
import build.cairn.contracts.ChatInput
import build.cairn.contracts.ChatQuestionInput
import build.cairn.contracts.QuestionAnswerInput
import build.cairn.contracts.answerChatQuestion
import build.cairn.contracts.cancelChatQuestion
import build.cairn.contracts.getChat
import java.util.UUID
import kotlinx.serialization.json.*

@Composable
internal fun QuestionDialog(
    vm: CairnViewModel,
    state: Workspace,
    question: ChatQuestion,
    questions: List<ChatQuestion>,
    select: (ChatQuestion) -> Unit,
    close: () -> Unit,
) {
    val supported = question.fields.isNotEmpty() && question.fields.all { it.supportsAnswers }
    // Private answers never enter SavedState or on-disk drafts.
    val review = LocalQuestionReview.current
    var answers by
        remember(question.id, review) {
            mutableStateOf(review?.let { mapOf(it.field to it.text) } ?: emptyMap<String, String>())
        }
    var outcome by remember(review) { mutableStateOf("") }
    var selected by remember(question.id) { mutableStateOf<Map<String, List<String>>>(emptyMap()) }
    var submission by remember(question.id) { mutableStateOf("") }
    var submissionKey by remember(question.id) { mutableStateOf("") }
    Dialog(
        onDismissRequest = { if (!state.busy) close() },
        properties =
            DialogProperties(
                usePlatformDefaultWidth = false,
                securePolicy =
                    if (question.fields.any { it.secret }) SecureFlagPolicy.SecureOn
                    else SecureFlagPolicy.Inherit,
            ),
    ) {
        Scaffold(
            modifier = Modifier.imePadding(),
            topBar = { TopAppBar(title = { Text("Votre réponse") }) },
        ) { padding ->
            Column(Modifier.padding(padding).fillMaxSize()) {
                ConnectionFeedbackNotice()
                Box(Modifier.weight(1f)) {
                    Page {
                        Text(
                            if (LocalDecisionChat.current?.chat?.exclusiveSuspended == true)
                                "Suspendue (exclusivité)"
                            else if (question.blocking) "L’agent attend votre réponse."
                            else "Répondez quand vous êtes prêt."
                        )
                        if (review != null)
                            Text("Cairn · ${review.destination} · Vérifiez avant d’envoyer")
                        if (questions.size > 1)
                            Choice(
                                "Question",
                                question.id,
                                questions.map {
                                    it.id to it.fields.firstOrNull()?.title.orEmpty().take(100)
                                },
                            ) { key ->
                                select(questions.first { it.id == key })
                            }
                        if (!supported)
                            Text(
                                "Cette question utilise un format non pris en charge. Mettez à jour l’installation Cairn, puis demandez à l’agent de reposer la question. Vous pouvez retirer cette demande ci-dessous.",
                                color = MaterialTheme.colorScheme.error,
                            )
                        if (supported)
                            question.fields.forEach { field ->
                                Text(field.title, style = MaterialTheme.typography.titleMedium)
                                field.options.forEach { option ->
                                    val checked = selected[field.id].orEmpty().contains(option.id)
                                    val toggle = {
                                        val current = selected[field.id].orEmpty()
                                        val next =
                                            if (field.mode == "single") listOf(option.id)
                                            else if (checked) current - option.id
                                            else current + option.id
                                        selected = selected + (field.id to next)
                                    }
                                    OutlinedCard(
                                        onClick = toggle,
                                        modifier = Modifier.fillMaxWidth(),
                                        colors =
                                            CardDefaults.outlinedCardColors(
                                                containerColor =
                                                    if (checked)
                                                        MaterialTheme.colorScheme.secondaryContainer
                                                    else MaterialTheme.colorScheme.surface
                                            ),
                                    ) {
                                        Row(
                                            Modifier.padding(12.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            if (field.mode == "multiple")
                                                Checkbox(checked, { toggle() })
                                            else RadioButton(checked, toggle)
                                            Column {
                                                Text(option.label)
                                                if (option.recommended)
                                                    Text(
                                                        "Recommandé",
                                                        color = MaterialTheme.colorScheme.primary,
                                                    )
                                                if (option.description.isNotBlank())
                                                    Text(
                                                        option.description,
                                                        style = MaterialTheme.typography.bodySmall,
                                                    )
                                            }
                                        }
                                    }
                                }
                                if (field.options.isNotEmpty()) {
                                    val minimum = field.minChoices ?: 1
                                    val maximum =
                                        if (field.mode == "single") 1
                                        else field.maxChoices ?: field.options.size
                                    val range =
                                        if (minimum == maximum) "$minimum"
                                        else "$minimum à $maximum"
                                    Text(
                                        if (field.mode == "multiple")
                                            "Choisissez $range options, ou répondez en texte libre."
                                        else "Choisissez une option, ou répondez en texte libre.",
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                    if (field.mode == "multiple") {
                                        val count = selected[field.id].orEmpty().size
                                        val detail =
                                            when {
                                                count > maximum ->
                                                    " · Retirez ${count - maximum} choix"
                                                count in 1 until minimum ->
                                                    " · Encore ${minimum - count} choix"
                                                else -> ""
                                            }
                                        Text(
                                            "Choix sélectionnés : $count$detail",
                                            style = MaterialTheme.typography.bodySmall,
                                            color =
                                                if (detail.isNotEmpty())
                                                    MaterialTheme.colorScheme.error
                                                else MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    }
                                    if (selected[field.id].orEmpty().isNotEmpty())
                                        TextButton(
                                            onClick = {
                                                selected = selected + (field.id to emptyList())
                                            }
                                        ) {
                                            Text("Effacer les choix")
                                        }
                                }
                                if (field.secret)
                                    OutlinedTextField(
                                        answers[field.id].orEmpty(),
                                        { answers = answers + (field.id to it.take(10000)) },
                                        Modifier.fillMaxWidth(),
                                        label = { Text("Réponse privée") },
                                        visualTransformation = PasswordVisualTransformation(),
                                        keyboardOptions = InputKeyboards.Password,
                                    )
                                else
                                    Field(
                                        if (field.options.isEmpty()) "Réponse"
                                        else "Commentaire ou réponse libre",
                                        answers[field.id].orEmpty(),
                                        { answers = answers + (field.id to it.take(10000)) },
                                        2,
                                    )
                            }
                        if (outcome.isNotBlank()) Text(outcome)
                        state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                        TextButton(
                            onClick = {
                                vm.perform {
                                    val cancelled =
                                        api.cancelChatQuestion(
                                            ChatQuestionInput(
                                                chatId = question.chatId,
                                                questionId = question.id,
                                            )
                                        )
                                    if (cancelled.status == "cancelled")
                                        countReplyEvent("cancelled")
                                    answers = emptyMap()
                                    selected = emptyMap()
                                    close()
                                }
                            },
                            enabled = !state.busy,
                        ) {
                            Text("Ce n’est plus utile")
                        }
                    }
                }
                Row(
                    Modifier.fillMaxWidth().padding(16.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    TextButton(onClick = close, enabled = !state.busy) { Text("Plus tard") }
                    Button(
                        onClick = {
                            vm.perform {
                                val values =
                                    wireJson.encodeToJsonElement(
                                        question.fields.associate { field ->
                                            field.id to
                                                QuestionAnswer(
                                                    selected =
                                                        field.options
                                                            .filter {
                                                                selected[field.id]
                                                                    .orEmpty()
                                                                    .contains(it.id)
                                                            }
                                                            .map { it.id },
                                                    comment = answers[field.id].orEmpty().trim(),
                                                )
                                        }
                                    )
                                if (submissionKey != values.toString()) {
                                    submissionKey = values.toString()
                                    submission = UUID.randomUUID().toString()
                                }
                                try {
                                    if (review != null) {
                                        outcome = "Vérification en cours…"
                                        val chat = api.getChat(ChatInput(question.chatId))
                                        if (!review.current) {
                                            countReplyEvent("stale")
                                            return@perform
                                        }
                                        val latest = chat.questions.find { it.id == question.id }
                                        if (latest?.messageId == submission) {
                                            review.report(latest, submission)
                                            close()
                                            return@perform
                                        }
                                        if (
                                            chat.id != question.chatId ||
                                                chat.lifecycle != "active" ||
                                                latest?.status != "pending" ||
                                                chat.agentId != review.agentId ||
                                                chat.replyDestination() != review.destination
                                        ) {
                                            countReplyEvent("stale")
                                            outcome =
                                                "Refusée · Destination modifiée. Vérifiez la conversation."
                                            return@perform
                                        }
                                        outcome = "Envoi en cours…"
                                    }
                                    val response =
                                        api.answerChatQuestion(
                                            AnswerChatQuestionInput(
                                                chatId = question.chatId,
                                                questionId = question.id,
                                                answer =
                                                    QuestionAnswerInput(
                                                        id = submission,
                                                        answers =
                                                            wireJson.decodeFromJsonElement(values),
                                                    ),
                                            )
                                        )
                                    Analytics.track(
                                        "conversation_question_answered",
                                        mapOf(
                                            "question_count" to question.fields.size,
                                            "has_comment" to answers.values.any { it.isNotBlank() },
                                        ),
                                    )
                                    review?.report(response, submission)
                                } catch (e: Exception) {
                                    if (review != null) {
                                        val rejected =
                                            e is ApiException &&
                                                e.status in 400..499 &&
                                                e.status != 408
                                        countReplyEvent(if (rejected) "rejected" else "pending")
                                        outcome =
                                            if (rejected) "Réponse refusée."
                                            else
                                                "Résultat inconnu. Réessayez pour vérifier avant un nouvel envoi."
                                    }
                                    throw e
                                }
                                answers = emptyMap()
                                selected = emptyMap()
                                close()
                            }
                        },
                        enabled =
                            !state.busy &&
                                supported &&
                                question.fields.all {
                                    it.accepts(selected[it.id].orEmpty(), answers[it.id].orEmpty())
                                },
                    ) {
                        Text("Envoyer la réponse")
                    }
                }
            }
        }
    }
}

/** Who and where, chosen directly on screen instead of through drop-down menus. */

/**
 * The pending questions of a conversation, above the composer. The banner opens when a question
 * arrives [live] and closes once none is left; its count crossfades. What the conversation opens
 * with is already there.
 */
@Composable
internal fun QuestionBanner(
    questions: List<ChatQuestion>,
    readOnly: Boolean,
    live: Boolean,
    answer: (ChatQuestion) -> Unit,
) {
    // A leaving banner keeps its last count while it closes.
    val count = rememberLast(questions.size.takeIf { it > 0 }) ?: 0
    val moving = live && !animationsOff()
    Moment(questions.isNotEmpty(), live) {
        if (readOnly)
            Notice(
                "$count ${if (count == 1) "question attend" else "questions attendent"} une personne ayant accès à cet agent.",
                Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                icon = CairnIcons.Hourglass,
            )
        else
            Surface(
                onClick = { questions.firstOrNull()?.let(answer) },
                modifier =
                    Modifier.fillMaxWidth()
                        .padding(horizontal = 12.dp, vertical = 4.dp)
                        .testTag("question-banner"),
                shape = RoundedCornerShape(18.dp),
                color = signal.attentionSoft,
            ) {
                Row(
                    Modifier.heightIn(min = 48.dp).padding(horizontal = 16.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(Modifier.size(8.dp).clip(CircleShape).background(signal.attention))
                    Spacer(Modifier.width(10.dp))
                    AnimatedContent(
                        count,
                        transitionSpec = {
                            if (moving)
                                fadeIn(tween(MOMENT_QUICK_MS, easing = ArrivalEasing)) togetherWith
                                    fadeOut(tween(MOMENT_QUICK_MS, easing = ArrivalEasing))
                            else (EnterTransition.None togetherWith ExitTransition.None).using(null)
                        },
                        label = "question count",
                    ) { shown ->
                        Text(
                            "$shown ${if (shown == 1) "question" else "questions"} · Répondre",
                            style = MaterialTheme.typography.titleSmall,
                            color = MaterialTheme.colorScheme.onSurface,
                        )
                    }
                }
            }
    }
}
