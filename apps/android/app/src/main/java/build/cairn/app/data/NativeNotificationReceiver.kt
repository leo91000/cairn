package build.cairn.app.data

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.core.net.toUri
import androidx.datastore.preferences.core.edit
import build.cairn.app.BuildConfig
import build.cairn.app.MainActivity
import build.cairn.app.R
import build.cairn.app.system.ChatAddress
import build.cairn.app.system.ChatNotifier
import build.cairn.app.system.TurnEnd
import build.cairn.app.system.nativeSeenKey
import build.cairn.app.system.turnEnd
import build.cairn.app.system.turnEndedAt
import build.cairn.app.system.writtenAgain
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*

/** Data-only push is authorized again before displaying it; no provider text is trusted. */
class NativeNotificationReceiver(
    private val context: Context,
    private val vault: SessionVault = KeystoreSessionVault(context),
    private val beaconOrigin: String = defaultBeaconOrigin,
) {
    suspend fun receive(data: Map<String, String>): Boolean {
        val account = data["accountId"] ?: return false
        val installationId = data["installationId"] ?: return false
        val rule =
            data["ruleId"]?.takeIf {
                runCatching { UUID.fromString(it).toString() == it }.getOrDefault(false)
            }
        if (data.containsKey("ruleId") && rule == null) return false
        val chat = data["chatId"].orEmpty()
        if (
            (listOf(account, installationId) + if (rule == null) listOf(chat) else emptyList())
                .any {
                    runCatching { UUID.fromString(it).toString() == it }.getOrDefault(false).not()
                }
        )
            return false
        val question = data["questionId"]?.takeIf { Regex("[a-f0-9]{64}").matches(it) }
        val alert =
            (data["alertId"] ?: data["turnId"])?.takeIf {
                runCatching { UUID.fromString(it).toString() == it }.getOrDefault(false)
            }
        if ((question == null) == (alert == null) || (rule != null && alert == null)) return false
        val turn = data["turn"]?.let { value -> TurnEnd.entries.find { it.value == value } }
        if (data.containsKey("turn") != data.containsKey("turnId")) return false
        if (data.containsKey("turn") && (turn == null || alert == null || rule != null))
            return false
        val endedAt = data["turnEndedAt"]?.toLongOrNull() ?: 0
        if (turn != null && endedAt <= 0) return false
        if (beaconOrigin.isBlank()) return false
        val preferences = NotificationPreferences(context)
        if (!preferences.enabled.first() || !notificationsAllowed(context)) return false
        applyAnalyticsChoice(context)
        val origin = serverOrigin(beaconOrigin, BuildConfig.DEBUG)
        val originalCookie = vault.read(origin.toString()) ?: return false
        val api = CairnApi(origin, vault)
        val session = api.get<Session>("/account/session")
        if (!session.authenticated || session.account?.id != account) return false
        val installation = session.installations.find { it.id == installationId } ?: return false
        // Alerts about the installation are its owner's; a turn's end is whoever asked for it.
        if (
            alert != null &&
                rule == null &&
                turn == null &&
                installation.role != InstallationRole.Owner
        )
            return false
        if (rule != null) {
            val ruleApi = CairnApi(origin, vault, installationId = installationId)
            val current = ruleApi.get<JsonObject>("/hook-rules/${segment(rule)}")
            val mine = current["creatorAccountId"]?.jsonPrimitive?.contentOrNull == account
            val exhausted =
                (current["blocks"] as? JsonArray).orEmpty().any {
                    (it as? JsonObject)?.get("kind")?.jsonPrimitive?.contentOrNull ==
                        "budgetExhausted"
                }
            if (!mine || !exhausted) return false
        }
        val address = ChatAddress(origin.toString(), account, installationId, chat)
        val detail =
            if (rule != null) null
            else
                try {
                    CairnApi(origin, vault, installationId = installationId)
                        .get<Chat>("/chats/${segment(chat)}")
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    if (error is ApiException && error.status == 404) return false
                    // Said without its content rather than late.
                    null
                }
        if (
            !preferences.enabled.first() ||
                !notificationsAllowed(context) ||
                vault.read(origin.toString()) != originalCookie
        )
            return false

        if (rule != null) return notifyRule(address, rule, checkNotNull(alert))
        val notifier = ChatNotifier(context, address)
        if (question != null) {
            // Answered or withdrawn while the push was on its way.
            if (detail != null && detail.questions.none { it.id == question && it.pending })
                return false
            return notifier.question(question, detail)
        }
        if (turn == null) return notifier.attention(checkNotNull(alert), detail)
        if (detail == null) return notifier.turn(turn, null, endedAt)
        // A compaction hides the reply it follows until it ends, and nobody would tell it then.
        val running = detail.execution?.takeIf { it.active }?.chatExecution
        if (running?.operation != null)
            return running.previous?.finishedAt == endedAt && notifier.turn(turn, null, endedAt)
        // A push can arrive an hour late: read elsewhere or working again since. A newer turn has
        // its own push, for whoever asked for it.
        val end = turnEnd(detail)
        return detail.unread &&
            turnEndedAt(detail) == endedAt &&
            !writtenAgain(detail) &&
            end != null &&
            notifier.turn(end, detail, endedAt)
    }

    private suspend fun notifyRule(address: ChatAddress, rule: String, alert: String): Boolean {
        val receipt = "${address.account}:${address.installation}:$alert"
        if (receipt in context.dataStore.data.first()[nativeSeenKey].orEmpty()) return false
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(
                EXECUTION_CHANNEL,
                "Exécution des conversations",
                NotificationManager.IMPORTANCE_DEFAULT,
            )
        )
        val intent =
            Intent(context, MainActivity::class.java)
                .setAction("build.cairn.app.OPEN_INSTALLATION")
                .setData(
                    "cairn-manager://installation/${segment(address.installation)}?origin=${segment(address.cacheScope)}&account=${segment(address.account)}&rule=${segment(rule)}"
                        .toUri()
                )
                .putExtra("chat", "")
                .putExtra("origin", address.cacheScope)
                .putExtra("account", address.account)
                .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val notification =
            NotificationCompat.Builder(context, EXECUTION_CHANNEL)
                .setSmallIcon(R.drawable.ic_cairn_monochrome)
                .setContentTitle("Une règle a atteint sa limite horaire")
                .setContentText("Ouvrez Cairn pour consulter ses règles.")
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setContentIntent(
                    PendingIntent.getActivity(
                        context,
                        0,
                        intent,
                        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                    )
                )
                .setAutoCancel(true)
                .build()
        manager.notify("${address.account}:${address.installation}:rule:$rule", 2, notification)
        context.dataStore.edit {
            it[nativeSeenKey] =
                (it[nativeSeenKey].orEmpty().toList() + receipt).takeLast(512).toSet()
        }
        return true
    }
}

private val ChatQuestion.pending
    get() = status == "pending"
