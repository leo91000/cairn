package build.cairn.app.system

import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import androidx.core.net.toUri
import androidx.work.*
import build.cairn.app.BuildConfig
import build.cairn.app.R
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.ApiException
import build.cairn.app.data.CairnApi
import build.cairn.app.data.ChatQuestion
import build.cairn.app.data.KeystoreSessionVault
import build.cairn.app.data.QUESTION_CHANNEL
import build.cairn.app.data.QuestionAnswer
import build.cairn.app.data.QuestionOption
import build.cairn.app.data.Session
import build.cairn.app.data.SessionVault
import build.cairn.app.data.applyAnalyticsChoice
import build.cairn.app.data.defaultBeaconOrigin
import build.cairn.app.data.segment
import build.cairn.app.data.serverOrigin
import build.cairn.app.data.supportsAnswers
import build.cairn.contracts.AnswerChatQuestionInput
import build.cairn.contracts.Answers
import build.cairn.contracts.QuestionAnswerInput
import build.cairn.contracts.answerChatQuestion
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private const val REPLY_TEXT = "reply"
private const val REPLY_WORK = "cairn-question-reply"
private const val REPLIES_KEY = "cairn.replies.v1"
private const val MAX_BUTTONS = 3
private const val MAX_ATTEMPTS = 6

/** The choices a notification can offer as buttons; empty when it cannot show them all. */
internal fun directOptions(question: ChatQuestion): List<QuestionOption> {
    val field = question.fields.singleOrNull() ?: return emptyList()
    if (!field.supportsAnswers || field.secret || field.mode != "single") return emptyList()
    return field.options.takeIf { it.size <= MAX_BUTTONS }.orEmpty()
}

/**
 * Answers sent without opening Cairn: one tap for a short choice, else typed text. Several
 * questions, or a private one, are answered in the conversation.
 */
internal fun questionActions(
    context: Context,
    address: ChatAddress,
    question: ChatQuestion,
): List<NotificationCompat.Action> {
    val field = question.fields.singleOrNull() ?: return emptyList()
    if (question.status != "pending" || !field.supportsAnswers || field.secret) return emptyList()

    fun intent(option: String?): PendingIntent {
        val answer =
            Intent(context, QuestionReplyReceiver::class.java)
                .setData(
                    "cairn-manager://answer/${segment(address.chat)}/${segment(question.id)}?option=${segment(option.orEmpty())}"
                        .toUri()
                )
                .putExtra("origin", address.origin)
                .putExtra("account", address.account)
                .putExtra("installation", address.installation)
                .putExtra("chat", address.chat)
                .putExtra("question", question.id)
                .putExtra("field", field.id)
                .putExtra("option", option)
                // Sent again after a lost answer, the same identity is the same answer.
                .putExtra("answer", UUID.randomUUID().toString())
        // Android writes the typed text into the intent.
        val mutability =
            if (option != null) PendingIntent.FLAG_IMMUTABLE
            else if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
        return PendingIntent.getBroadcast(
            context,
            0,
            answer,
            PendingIntent.FLAG_UPDATE_CURRENT or mutability,
        )
    }

    fun action(label: String, option: String?) =
        NotificationCompat.Action.Builder(0, label, intent(option))
            // Anyone may hold a locked phone: only its owner answers.
            .setAuthenticationRequired(true)
            .setAllowGeneratedReplies(false)

    val options = directOptions(question)
    return options.map { action(it.label, it.id).build() } +
        listOfNotNull(
            action(if (options.isEmpty()) "Répondre" else "Autre réponse", null)
                .addRemoteInput(RemoteInput.Builder(REPLY_TEXT).setLabel("Votre réponse").build())
                .build()
                .takeIf { options.size < MAX_BUTTONS }
        )
}

class QuestionReplyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = receive(context, intent)

    internal fun receive(
        context: Context,
        intent: Intent,
        cipher: DeviceCipher = DeviceCipher(REPLIES_KEY),
    ) {
        fun extra(name: String) = intent.getStringExtra(name).orEmpty()
        val address =
            ChatAddress(extra("origin"), extra("account"), extra("installation"), extra("chat"))
        val question = extra("question")
        if (intent.action == COPY_ACTION) {
            context
                .getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(ClipData.newPlainText("Cairn", extra("text")))
            context
                .getSystemService(NotificationManager::class.java)
                .cancel(address.tag(question), QUESTION_NOTIFICATION)
            // Android says it itself from version 13.
            if (Build.VERSION.SDK_INT < 33)
                Toast.makeText(context, "Texte copié", Toast.LENGTH_SHORT).show()
            return
        }
        // Android enforces the unlock its buttons ask for only from version 12.
        if (
            Build.VERSION.SDK_INT < 31 &&
                context.getSystemService(KeyguardManager::class.java).isDeviceLocked
        )
            return
        val option = intent.getStringExtra("option")
        val text =
            RemoteInput.getResultsFromIntent(intent)
                ?.getCharSequence(REPLY_TEXT)
                ?.toString()
                ?.trim()
                .orEmpty()
        if (option == null && text.isEmpty()) return
        if (build.cairn.app.data.sensitiveText.containsMatchIn(text)) {
            showReply(
                context,
                address,
                question,
                "Secret détecté. Réponse non envoyée. Ouvrez Cairn.",
            )
            return
        }

        val data =
            try {
                workDataOf(
                    "origin" to address.origin,
                    "account" to address.account,
                    "installation" to address.installation,
                    "chat" to address.chat,
                    "question" to extra("question"),
                    "field" to extra("field"),
                    "answer" to extra("answer"),
                    "option" to option,
                    "text" to text.ifEmpty { null }?.let { cipher.sealText(it, extra("question")) },
                )
            } catch (_: Exception) {
                // WorkManager holds about 10 KB, and a device may refuse its key.
                showReply(context, address, question, failure(text, null), unsent = text)
                return
            }
        showReply(context, address, question, "Envoi de votre réponse…", ongoing = true)
        val request =
            OneTimeWorkRequestBuilder<QuestionReplyWorker>()
                .setInputData(data)
                .setConstraints(
                    Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                )
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 10, TimeUnit.SECONDS)
                .addTag(REPLY_WORK)
        if (Build.VERSION.SDK_INT >= 31)
            request.setExpedited(OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST)
        // A second tap while the first answer is leaving changes nothing.
        WorkManager.getInstance(context)
            .enqueueUniqueWork(
                "$REPLY_WORK-${extra("question")}",
                ExistingWorkPolicy.KEEP,
                request.build(),
            )
    }
}

/** Answers waiting for the network leave with the session they were written in. */
internal fun cancelQuestionReplies(context: Context) {
    WorkManager.getInstance(context).cancelAllWorkByTag(REPLY_WORK)
}

class QuestionReplyWorker
internal constructor(
    context: Context,
    parameters: WorkerParameters,
    private val cipher: DeviceCipher,
    private val reply: (ChatAddress) -> QuestionReply,
) : CoroutineWorker(context, parameters) {
    /** The one WorkManager calls. */
    constructor(
        context: Context,
        parameters: WorkerParameters,
    ) : this(context, parameters, DeviceCipher(REPLIES_KEY), { QuestionReply(context, it) })

    override suspend fun doWork(): Result {
        val address =
            ChatAddress(
                input("origin"),
                input("account"),
                input("installation"),
                input("chat"),
            )
        val text =
            try {
                inputData.getString("text")?.let { cipher.openText(it, input("question")) }
            } catch (_: Exception) {
                showReply(applicationContext, address, input("question"), failure("", null))
                return Result.success()
            }
        val result =
            reply(address)
                .send(
                    input("question"),
                    input("field"),
                    input("answer"),
                    inputData.getString("option"),
                    text.orEmpty(),
                    lastAttempt = runAttemptCount + 1 >= MAX_ATTEMPTS,
                )
        return if (result) Result.success() else Result.retry()
    }

    private fun input(name: String) = inputData.getString(name).orEmpty()
}

internal class QuestionReply(
    private val context: Context,
    private val address: ChatAddress,
    private val vault: SessionVault = KeystoreSessionVault(context),
    private val beaconOrigin: String = defaultBeaconOrigin,
) {
    /** Nothing has opened the app in this process, which may end with this work. */
    private suspend fun measure(api: CairnApi, session: Session, hasComment: Boolean) {
        if (!Analytics.isConfigured) {
            Analytics.configure(api.origin, session.posthog, api.http)
            session.account?.let { Analytics.identify(it.id, it.email) }
        }
        Analytics.track(
            "conversation_question_answered",
            mapOf(
                "question_count" to 1,
                "has_comment" to hasComment,
                "source" to "notification",
            ),
        )
        withContext(Dispatchers.IO) { Analytics.flushNow() }
    }

    /** Returns whether the answer needs no other attempt, sent or not. */
    suspend fun send(
        question: String,
        field: String,
        answer: String,
        option: String?,
        text: String,
        lastAttempt: Boolean,
    ): Boolean {
        try {
            applyAnalyticsChoice(context)
            val origin = serverOrigin(beaconOrigin, BuildConfig.DEBUG)
            val session = CairnApi(origin, vault).get<Session>("/account/session")
            val mine =
                origin.toString() == address.origin &&
                    session.authenticated &&
                    session.account?.id == address.account &&
                    session.installations.any { it.id == address.installation }
            if (!mine) {
                showReply(context, address, question, failure(text, null), unsent = text)
                return true
            }

            val api = CairnApi(origin, vault, installationId = address.installation)
            api.csrf = session.csrf.orEmpty()
            api.answerChatQuestion(
                AnswerChatQuestionInput(
                    chatId = address.chat,
                    questionId = question,
                    answer =
                        QuestionAnswerInput(
                            id = answer,
                            answers =
                                Answers(
                                    mapOf(field to QuestionAnswer(text, listOfNotNull(option)))
                                ),
                        ),
                )
            )
            showReply(context, address, question, "Réponse envoyée", fades = true)
            // The answer has left: measuring it can neither fail nor repeat it.
            runCatching { measure(api, session, hasComment = text.isNotEmpty()) }
            return true
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            val refused = error is ApiException && error.status in 400..499 && error.status != 429
            if (!refused && !lastAttempt) return false
            showReply(
                context,
                address,
                question,
                failure(text, (error as? ApiException)?.status),
                unsent = text,
            )
            return true
        }
    }
}

/** The typed text stays readable: nothing else keeps an answer that could not leave. */
private fun failure(text: String, status: Int?): String {
    val reason =
        if (status == 409) "Cette question n’attend plus de réponse."
        else "Votre réponse n’a pas été envoyée. Ouvrez la conversation pour répondre."
    return if (text.isEmpty()) reason else "$reason\nVous aviez écrit : $text"
}

private const val COPY_ACTION = "build.cairn.app.COPY_REPLY"

/** Marks a notification holding a typed answer that could not leave. */
internal const val UNSENT_REPLY = "build.cairn.app.unsent"

/** Says what became of an answer, in place of its question. */
internal fun showReply(
    context: Context,
    address: ChatAddress,
    question: String,
    text: String,
    ongoing: Boolean = false,
    fades: Boolean = false,
    unsent: String = "",
) {
    val manager = context.getSystemService(NotificationManager::class.java)
    val shown =
        manager.activeNotifications.find {
            it.tag == address.tag(question) && it.id == QUESTION_NOTIFICATION
        }
    val title = shown?.notification?.extras?.getString(Notification.EXTRA_TITLE) ?: "Cairn"
    val builder =
        NotificationCompat.Builder(context, QUESTION_CHANNEL)
            .setSmallIcon(R.drawable.ic_cairn_monochrome)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setContentIntent(openChat(context, address))
            .setAutoCancel(true)
            .setSilent(true)
    if (ongoing) builder.setProgress(0, 0, true)
    if (fades) builder.setTimeoutAfter(4_000)
    if (unsent.isNotEmpty())
        // Opening the conversation leaves it there: the text exists nowhere else.
        builder
            .setAutoCancel(false)
            .addExtras(Bundle().apply { putBoolean(UNSENT_REPLY, true) })
            .addAction(
                NotificationCompat.Action.Builder(
                        0,
                        "Copier le texte",
                        PendingIntent.getBroadcast(
                            context,
                            0,
                            Intent(context, QuestionReplyReceiver::class.java)
                                .setAction(COPY_ACTION)
                                .setData(
                                    "cairn-manager://unsent/${segment(address.chat)}/${segment(question)}"
                                        .toUri()
                                )
                                .putExtra("origin", address.origin)
                                .putExtra("account", address.account)
                                .putExtra("installation", address.installation)
                                .putExtra("chat", address.chat)
                                .putExtra("question", question)
                                .putExtra("text", unsent),
                            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                        ),
                    )
                    .setAuthenticationRequired(true)
                    .build()
            )
    manager.notify(address.tag(question), QUESTION_NOTIFICATION, builder.build())
}
