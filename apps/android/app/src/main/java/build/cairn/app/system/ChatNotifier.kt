package build.cairn.app.system

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.core.net.toUri
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringSetPreferencesKey
import build.cairn.app.MainActivity
import build.cairn.app.R
import build.cairn.app.data.Chat
import build.cairn.app.data.ChatQuestion
import build.cairn.app.data.EXECUTION_CHANNEL
import build.cairn.app.data.QUESTION_CHANNEL
import build.cairn.app.data.TURN_CHANNEL
import build.cairn.app.data.dataStore
import build.cairn.app.data.segment
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

internal const val QUESTION_NOTIFICATION = 1
internal const val EXECUTION_NOTIFICATION = 2
internal const val TURN_NOTIFICATION = 3

internal val nativeSeenKey = stringSetPreferencesKey("native_push_seen")

/** A push and a followed conversation may announce the same thing at the same moment. */
private val announcing = Mutex()

/** The conversation a notification is about, and the account and installation it belongs to. */
internal data class ChatAddress(
    val origin: String,
    val account: String,
    val installation: String,
    val chat: String,
) {
    val tag = "$account:$installation:$chat"
    val cacheScope = "$origin$installation"

    /** Each question has its own notification: settling one leaves the others in place. */
    fun tag(question: String) = "$account:$installation:$question:$chat"
}

/** The conversation on screen: what happens in it needs no notification. */
internal object OpenConversation {
    @Volatile var chatId: String? = null
}

/** How a turn ended, in the server's words. */
internal enum class TurnEnd(val value: String) {
    FINISHED("finished"),
    FAILED("failed"),
    BLOCKED("blocked"),
}

/** How the conversation's last turn ended; null while it works, waits or was stopped. */
internal fun turnEnd(chat: Chat): TurnEnd? {
    // The next turn could not even start: the last execution still says how the previous ended.
    if (chat.error != null && chat.paused) return TurnEnd.FAILED
    val execution = chat.execution ?: return null
    return when (execution.status) {
        "failed",
        "interrupted" -> TurnEnd.FAILED
        "succeeded" ->
            when {
                execution.outcome?.status == "blocked" -> TurnEnd.BLOCKED
                // It resumes by itself.
                chat.wakeup != null -> null
                else -> TurnEnd.FINISHED
            }
        else -> null
    }
}

/**
 * Which turn ended, as the server names it. A turn that could not start leaves the previous
 * execution's own end unchanged.
 */
internal fun turnEndedAt(chat: Chat): Long =
    maxOf(chat.execution?.finishedAt ?: 0, chat.readAt ?: 0)

/**
 * Whoever wrote again already moved on, as on the server: the next turn may only be slow to start.
 * A paused queue starts nothing but the answer to a question, unless a Stop holds it or the turn
 * before it failed. A turn that failed holds or returns what was written before.
 */
internal fun writtenAgain(chat: Chat): Boolean {
    val status = chat.execution?.status
    val failed = status == "failed" || status == "interrupted"
    return chat.messages.any {
        (it.status == "queued" || it.status == "sending") &&
            when {
                chat.paused ->
                    it.questionId != null &&
                        chat.answersHeld != true &&
                        chat.error == null &&
                        status == "succeeded"
                failed -> it.createdAt > turnEndedAt(chat)
                else -> true
            }
    }
}

/** How close to the end of a turn a question still stands for that end, as on the server. */
private const val FINAL_QUESTION_MS = 60_000L

/**
 * The question an agent stops on has its own notification. One it asked earlier and worked past, or
 * left open by a previous turn, says nothing about how this one ended.
 */
internal fun stoppedOnQuestion(chat: Chat): Boolean {
    val finishedAt = chat.execution?.finishedAt ?: return false
    // Absent for a conversation's first turn, which no question precedes.
    val since = maxOf(chat.execution.turnStartedAt ?: 0, finishedAt - FINAL_QUESTION_MS)
    return chat.questions.any { it.status == "pending" && (it.createdAt ?: 0) >= since }
}

/** What a notification says once unlocked: read from Cairn by this device, never from a push. */
internal data class ChatNotice(val title: String, val text: String)

internal fun chatNoticeTitle(chat: Chat): String =
    listOf(chat.agentName, chat.title)
        .filter { it.isNotBlank() }
        .joinToString(" · ")
        .ifEmpty { "Cairn" }

internal fun questionNotice(chat: Chat, question: ChatQuestion): ChatNotice {
    val field = question.fields.first()
    val text = buildList {
        add(plainPreview(field.title))
        // Choices that do not fit as buttons are still worth reading before opening.
        if (question.fields.size == 1 && directOptions(question).isEmpty())
            field.options.forEach { add("• ${it.label}") }
        val others = question.fields.size - 1
        if (others == 1) add("Et une autre question.")
        if (others > 1) add("Et $others autres questions.")
    }
    return ChatNotice(chatNoticeTitle(chat), text.joinToString("\n"))
}

internal fun turnNotice(chat: Chat, end: TurnEnd): ChatNotice {
    val execution = chat.execution
    val text =
        when (end) {
            TurnEnd.FINISHED ->
                plainPreview(execution?.summary.orEmpty()).ifEmpty { "L’agent a terminé." }
            TurnEnd.FAILED ->
                (chat.error ?: execution?.error)
                    ?.let(::plainPreview)
                    ?.ifEmpty { null }
                    ?.let { "Arrêt sur une erreur : $it" } ?: "L’agent s’est arrêté sur une erreur."
            TurnEnd.BLOCKED ->
                execution
                    ?.outcome
                    ?.reason
                    ?.let(::plainPreview)
                    ?.ifEmpty { null }
                    ?.let {
                        "Bloqué : $it"
                    } ?: "L’agent est bloqué et a besoin de vous."
        }
    return ChatNotice(chatNoticeTitle(chat), text)
}

/** The opening of a Markdown message as plain text. */
internal fun plainPreview(source: String, limit: Int = 400): String {
    var code = false
    val lines =
        source.lineSequence().mapNotNull { raw ->
            val line = raw.trim()
            if (line.startsWith("```")) {
                code = !code
                return@mapNotNull null
            }
            if (code || line.isEmpty() || line.startsWith("|") || line.all { it == '-' })
                return@mapNotNull null
            line
                .replace(Regex("^#{1,6}\\s+|^>\\s*"), "")
                .replace(Regex("^[-*+]\\s+"), "• ")
                .replace(Regex("!?\\[([^\\]]*)]\\([^)]*\\)"), "$1")
                .replace(Regex("\\*\\*|__|`"), "")
        }
    val text = StringBuilder()
    for (line in lines) {
        if (text.isNotEmpty()) text.append('\n')
        text.append(line)
        if (text.length > limit) return text.take(limit).trimEnd().toString() + "…"
    }
    return text.toString()
}

/** Shows what one conversation has to say, once per event whatever path announced it. */
internal class ChatNotifier(private val context: Context, val address: ChatAddress) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    /**
     * A null [chat] could not be read: the notification then only says that a question waits. Any
     * member reads a conversation, but not everyone [mayAnswer].
     */
    suspend fun question(id: String, chat: Chat?, mayAnswer: Boolean = true): Boolean =
        announce("${address.account}:${address.installation}:$id") {
            val question = chat?.questions?.find { it.id == id }
            val notice =
                if (question == null || question.fields.isEmpty()) null
                else questionNotice(chat, question)
            val builder =
                builder(
                    channel(QUESTION_CHANNEL, "Questions des agents"),
                    notice,
                    "Cairn attend votre réponse",
                    "Une question vous attend dans une conversation.",
                )
            if (question != null && mayAnswer)
                questionActions(context, address, question).forEach(builder::addAction)
            post(QUESTION_NOTIFICATION, builder.build(), address.tag(id))
        }

    suspend fun attention(alert: String, chat: Chat?): Boolean =
        announce("${address.account}:${address.installation}:$alert") {
            val title = "Une conversation requiert votre attention"
            val body = "Consultez son état dans Cairn."
            val notice = chat?.let { ChatNotice(chatNoticeTitle(it), title) }
            val builder =
                builder(
                    channel(EXECUTION_CHANNEL, "Exécution des conversations"),
                    notice,
                    title,
                    body,
                )
            post(EXECUTION_NOTIFICATION, builder.build())
        }

    /**
     * The same end is told once, whether the push or the followed conversation tells it first. One
     * said finished can still fail while its environment is put away. A null [chat] could not be
     * read.
     */
    suspend fun turn(end: TurnEnd, chat: Chat?, endedAt: Long): Boolean =
        announce(
            "${address.account}:${address.installation}:turn:${address.chat}:$endedAt:${end.value}"
        ) {
            val title =
                when (end) {
                    TurnEnd.FINISHED -> "Un agent a terminé"
                    TurnEnd.FAILED -> "Un agent s’est arrêté sur une erreur"
                    TurnEnd.BLOCKED -> "Un agent est bloqué"
                }
            val builder =
                builder(
                    channel(TURN_CHANNEL, "Fin des conversations"),
                    chat?.let { turnNotice(it, end) },
                    title,
                    "Ouvrez la conversation pour lire sa réponse.",
                )
            post(TURN_NOTIFICATION, builder.build())
        }

    private suspend fun announce(receipt: String, show: () -> Unit): Boolean = announcing.withLock {
        if (OpenConversation.chatId == address.chat) return false
        if (receipt in context.dataStore.data.first()[nativeSeenKey].orEmpty()) return false
        show()
        context.dataStore.edit {
            it[nativeSeenKey] =
                (it[nativeSeenKey].orEmpty().toList() + receipt).takeLast(512).toSet()
        }
        true
    }

    private fun channel(id: String, name: String): String {
        manager.createNotificationChannel(
            NotificationChannel(id, name, NotificationManager.IMPORTANCE_DEFAULT)
        )
        return id
    }

    /**
     * The lock screen shows [title] and [body]; what Cairn says needs the device unlocked, unless
     * the person set Android to show all notification content there.
     */
    private fun builder(channel: String, notice: ChatNotice?, title: String, body: String) =
        NotificationCompat.Builder(context, channel)
            .setSmallIcon(R.drawable.ic_cairn_monochrome)
            .setContentTitle(notice?.title ?: title)
            .setContentText(notice?.text ?: body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(notice?.text ?: body))
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(
                NotificationCompat.Builder(context, channel)
                    .setSmallIcon(R.drawable.ic_cairn_monochrome)
                    .setContentTitle(title)
                    .setContentText(body)
                    .build()
            )
            .setContentIntent(openChat(context, address))
            .setAutoCancel(true)

    private fun post(id: Int, notification: Notification, tag: String = address.tag) =
        manager.notify(tag, id, notification)
}

/** Opens the conversation, in its own installation. */
internal fun openChat(context: Context, address: ChatAddress): PendingIntent {
    val scope = address.cacheScope
    return PendingIntent.getActivity(
        context,
        0,
        Intent(context, MainActivity::class.java)
            .setAction("build.cairn.app.OPEN_CHAT")
            .setData(
                "cairn-manager://chat/${segment(address.chat)}?origin=${segment(scope)}&account=${segment(address.account)}"
                    .toUri()
            )
            .putExtra("chat", address.chat)
            .putExtra("origin", scope)
            .putExtra("account", address.account)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
}

/** An open conversation has said what its notifications announced, except an unsent answer. */
internal fun clearChatNotifications(context: Context, chatId: String) {
    val manager = context.getSystemService(NotificationManager::class.java)
    manager.activeNotifications
        .filter {
            it.tag?.endsWith(":$chatId") == true && !it.notification.extras.getBoolean(UNSENT_REPLY)
        }
        .forEach { manager.cancel(it.tag, it.id) }
}
