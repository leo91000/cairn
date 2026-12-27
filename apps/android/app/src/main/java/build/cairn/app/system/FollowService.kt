package build.cairn.app.system

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import build.cairn.app.BuildConfig
import build.cairn.app.R
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.ApiException
import build.cairn.app.data.CairnApi
import build.cairn.app.data.Chat
import build.cairn.app.data.KeystoreSessionVault
import build.cairn.app.data.LiveSnapshot
import build.cairn.app.data.Session
import build.cairn.app.data.active
import build.cairn.app.data.compacts
import build.cairn.app.data.live
import build.cairn.app.data.segment
import build.cairn.app.data.serverOrigin
import build.cairn.app.data.withChatExecution
import build.cairn.app.ui.backgroundWait
import build.cairn.app.ui.conversationState
import build.cairn.app.ui.scheduledWakeup
import build.cairn.app.ui.waitDeadline
import build.cairn.app.ui.workingStep
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val FOLLOW_CHANNEL = "cairn-follow"
private const val FOLLOW_NOTIFICATION = 4
private const val STOP_ACTION = "build.cairn.app.STOP_FOLLOWING"

/** What following a conversation shows, from what its live stream says. */
internal sealed interface Following {
    data class Working(val title: String, val text: String, val detail: String, val since: Long?) :
        Following

    data class Ended(val chat: Chat) : Following

    /** The conversation, or the access to it, is gone. */
    data object Lost : Following
}

/**
 * A turn, or the wait before the next one. A compaction is neither: it only hides the last reply.
 */
internal fun followable(chat: Chat): Boolean {
    val works =
        chat.codingAgentSwitch != null || chat.execution?.let { it.active && !it.compacts } == true
    return works || (scheduledWakeup(chat) != null && turnEnd(chat) == null)
}

/** Null while the stream has yet to confirm the conversation: what was shown stays. */
internal fun following(live: LiveSnapshot): Following? {
    if (live.httpStatus in setOf(401, 403, 404)) return Following.Lost
    if (!live.synced) return null
    val chat = live.state?.withChatExecution()?.chat ?: return null
    if (chat.lifecycle != "active") return Following.Lost
    val active = chat.execution?.active == true
    // The turn stops on one coding agent to go on with another: it has not ended.
    if (!active && chat.codingAgentSwitch != null)
        return Following.Working(chatNoticeTitle(chat), "Changement d’assistant", "", null)
    if (!active) {
        if (writtenAgain(chat))
            return Following.Working(chatNoticeTitle(chat), "En attente", "", null)
        val wakeup = scheduledWakeup(chat)
        // A turn that ended blocked has its end to tell, even if it also resumes by itself.
        if (wakeup == null || turnEnd(chat) != null) return Following.Ended(chat)
        return Following.Working(chatNoticeTitle(chat), waitDeadline(wakeup), "", null)
    }

    val wait = backgroundWait(live.entries)
    val state = conversationState(chat, chat.agentName, wait)
    val since = chat.execution?.turnStartedAt ?: chat.execution?.startedAt
    if (!state.isPlace)
        return Following.Working(
            chatNoticeTitle(chat),
            state.status,
            wait?.tasks.orEmpty().joinToString(" · "),
            since,
        )
    val step = workingStep(live.events, chat.agentName, since, live.entries)
    return Following.Working(chatNoticeTitle(chat), step.title, step.detail, step.since)
}

/**
 * Keeps one working conversation in the notifications until its turn ends. The person starts it
 * from the conversation and can stop it from the notification; nothing starts it on its own.
 */
class FollowService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var job: Job? = null
    private var started = 0

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        started = startId
        if (intent == null || intent.action == STOP_ACTION) {
            finish()
            return START_NOT_STICKY
        }
        fun extra(name: String) = intent.getStringExtra(name).orEmpty()
        val address =
            ChatAddress(extra("origin"), extra("account"), extra("installation"), extra("chat"))
        ServiceCompat.startForeground(
            this,
            FOLLOW_NOTIFICATION,
            notification(address, Following.Working(extra("title"), "Connexion…", "", null)),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
        )
        current.value = address.chat
        job?.cancel()
        val mayAnswer = intent.getBooleanExtra("mayAnswer", false)
        job = scope.launch { follow(address, mayAnswer) }
        return START_NOT_STICKY
    }

    /** The session [address] belongs to; null once it is over or someone else's. */
    private suspend fun session(address: ChatAddress): Session? {
        val account =
            withContext(Dispatchers.IO) {
                CairnApi(
                    serverOrigin(address.origin, BuildConfig.DEBUG),
                    KeystoreSessionVault(applicationContext),
                )
            }
        var pause = 1_000L
        while (true) {
            try {
                return account.get<Session>("/account/session").takeIf {
                    it.authenticated && it.account?.id == address.account
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (error is ApiException && error.status in setOf(401, 403)) return null
                delay(pause)
                pause = (pause * 2).coerceAtMost(30_000)
            }
        }
    }

    private suspend fun follow(address: ChatAddress, mayAnswer: Boolean) {
        val session = session(address) ?: return finish()
        val api =
            withContext(Dispatchers.IO) {
                CairnApi(
                    serverOrigin(address.origin, BuildConfig.DEBUG),
                    KeystoreSessionVault(applicationContext),
                    installationId = address.installation,
                )
            }
        // The stream fetches its largest contents on their own, with requests that need it.
        api.csrf = session.csrf.orEmpty()
        val manager = getSystemService(NotificationManager::class.java)
        val notifier = ChatNotifier(applicationContext, address)
        try {
            var shown: Following? = null
            var waiting: Long? = null
            val end =
                api.live("/chats/${segment(address.chat)}/stream")
                    .map { live ->
                        // A question asked meanwhile is told here too: pushes may be off.
                        val chat = live.state?.withChatExecution()?.chat?.takeIf { live.synced }
                        val pending = chat?.questions.orEmpty().filter { it.status == "pending" }
                        pending.forEach { notifier.question(it.id, chat, mayAnswer) }
                        if (chat != null && scheduledWakeup(chat) != null && turnEnd(chat) == null)
                            waiting = turnEndedAt(chat)

                        val next = following(live)
                        if (next is Following.Working && next != shown) {
                            manager.notify(FOLLOW_NOTIFICATION, notification(address, next))
                            shown = next
                            // Android drops notifications updated more often than this.
                            delay(1_000)
                        }
                        next
                    }
                    .first { it is Following.Ended || it is Following.Lost }
            val chat = (end as? Following.Ended)?.chat
            val outcome = chat?.let(::turnEnd)
            // Not an end of its own: a question has its notification, a compaction that succeeds
            // brings back the reply before it, and a wait without its resume was called off.
            val said =
                outcome != TurnEnd.FAILED &&
                    chat != null &&
                    (stoppedOnQuestion(chat) ||
                        chat.execution?.compacts == true ||
                        turnEndedAt(chat) == waiting)
            if (outcome != null && !said) notifier.turn(outcome, chat, turnEndedAt(chat))
        } finally {
            api.closeStreams()
        }
        finish()
    }

    private fun notification(address: ChatAddress, state: Following.Working) =
        NotificationCompat.Builder(this, channel())
            .setSmallIcon(R.drawable.ic_cairn_monochrome)
            .setContentTitle(state.title.ifEmpty { "Cairn" })
            .setContentText(state.text)
            .setStyle(
                NotificationCompat.BigTextStyle()
                    .bigText(
                        listOf(state.text, state.detail)
                            .filter { it.isNotBlank() }
                            .joinToString("\n")
                    )
            )
            .apply {
                if (state.since != null) setWhen(state.since).setUsesChronometer(true)
                else setShowWhen(false)
            }
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .setOngoing(true)
            .setSilent(true)
            // Android 16 keeps it in sight as a live update, status bar included.
            .setRequestPromotedOngoing(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(
                NotificationCompat.Builder(this, channel())
                    .setSmallIcon(R.drawable.ic_cairn_monochrome)
                    .setContentTitle("Un agent travaille")
                    .build()
            )
            .setContentIntent(openChat(this, address))
            .setDeleteIntent(stopIntent())
            .addAction(0, "Ne plus suivre", stopIntent())
            .build()

    private fun stopIntent() =
        PendingIntent.getService(
            this,
            0,
            Intent(this, FollowService::class.java).setAction(STOP_ACTION),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

    private fun channel(): String {
        getSystemService(NotificationManager::class.java)
            .createNotificationChannel(
                NotificationChannel(
                    FOLLOW_CHANNEL,
                    "Suivi en direct",
                    NotificationManager.IMPORTANCE_LOW,
                )
            )
        return FOLLOW_CHANNEL
    }

    private fun finish() {
        job?.cancel()
        current.value = null
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        // Another follow asked for meanwhile keeps the service: Android expects it to start.
        stopSelf(started)
    }

    /** Android bounds how long such a service may run in a day; the agent itself continues. */
    override fun onTimeout(startId: Int, fgsType: Int) = finish()

    override fun onDestroy() {
        current.value = null
        scope.cancel()
        super.onDestroy()
    }

    companion object {
        private val current = MutableStateFlow<String?>(null)

        /** The conversation followed now, if any: following another one replaces it. */
        internal val followed = current.asStateFlow()

        internal fun start(
            context: Context,
            address: ChatAddress,
            title: String,
            mayAnswer: Boolean,
        ) {
            ContextCompat.startForegroundService(
                context,
                Intent(context, FollowService::class.java)
                    .putExtra("origin", address.origin)
                    .putExtra("account", address.account)
                    .putExtra("installation", address.installation)
                    .putExtra("chat", address.chat)
                    .putExtra("title", title)
                    .putExtra("mayAnswer", mayAnswer),
            )
            Analytics.track("conversation_follow_started")
        }

        internal fun stop(context: Context) {
            context.stopService(Intent(context, FollowService::class.java))
        }
    }
}
