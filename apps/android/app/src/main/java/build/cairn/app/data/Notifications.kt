package build.cairn.app.data

import android.Manifest
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.stringSetPreferencesKey
import androidx.work.WorkManager
import build.cairn.app.system.UNSENT_REPLY
import java.util.UUID
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

const val QUESTION_CHANNEL = "cairn-questions"
const val EXECUTION_CHANNEL = "cairn-execution"
const val TURN_CHANNEL = "cairn-turns"
const val INSTALLATION_NOTIFICATION_TARGET = "@installation"
const val RULE_NOTIFICATION_TARGET_PREFIX = "@rule/"
/** A conversation to start: where it was asked for, then its agent when a shortcut names one. */
const val NEW_CHAT_TARGET = "@new/"
const val NEW_CHAT_ACTION = "build.cairn.app.NEW_CHAT"

internal fun notificationTarget(intent: Intent): String? =
    when (intent.action) {
        "build.cairn.app.OPEN_INSTALLATION" -> {
            val rule =
                intent.data
                    ?.takeIf { it.isHierarchical }
                    ?.getQueryParameter("rule")
                    ?.takeIf { runCatching { UUID.fromString(it) }.isSuccess }
            if (rule == null) INSTALLATION_NOTIFICATION_TARGET
            else RULE_NOTIFICATION_TARGET_PREFIX + rule
        }
        "build.cairn.app.OPEN_CHAT" ->
            intent
                .getStringExtra("chat")
                .orEmpty()
                .takeIf { runCatching { UUID.fromString(it) }.isSuccess }
                .orEmpty()
        NEW_CHAT_ACTION ->
            NEW_CHAT_TARGET +
                (if (intent.getStringExtra("source") == "widget") "widget/" else "shortcut/") +
                intent
                    .getStringExtra("agent")
                    ?.takeIf { runCatching { UUID.fromString(it) }.isSuccess }
                    .orEmpty()
        else -> null
    }

internal fun notificationRoute(target: String): String =
    when {
        target.startsWith(RULE_NOTIFICATION_TARGET_PREFIX) ->
            "rules?rule=${segment(target.removePrefix(RULE_NOTIFICATION_TARGET_PREFIX))}"
        target == INSTALLATION_NOTIFICATION_TARGET -> "fil"
        else -> "chat/${segment(target)}"
    }

const val NATIVE_PUSH_REENROLLMENT_MESSAGE =
    "Les notifications push ont été désactivées. Confirmez votre identité par e-mail ou passkey dans les réglages du compte, puis réactivez-les."
private val enabledKey = booleanPreferencesKey("notifications")
private val nativeReenrollmentKey = booleanPreferencesKey("native_push_reenrollment_required")
private val seenKey = stringSetPreferencesKey("notified_questions")
private val scopeKey = stringPreferencesKey("notification_installation_scope")
private val alertsKey = longPreferencesKey("notified_node_alerts_until")

class NotificationPreferences(private val context: Context) {
    val enabled = context.dataStore.data.map { it[enabledKey] ?: false }
    val nativeReenrollmentRequired =
        context.dataStore.data.map { it[nativeReenrollmentKey] ?: false }

    suspend fun setEnabled(value: Boolean) {
        context.dataStore.edit {
            it[enabledKey] = value
            it.remove(nativeReenrollmentKey)
            it[nativeRegistrationRevisionKey] = UUID.randomUUID().toString()
        }
        schedule(context, value)
        if (!value) clearNotifications(context)
    }

    internal suspend fun requireNativeReenrollment(expectedRevision: String?) {
        var refused = false
        context.dataStore.edit {
            // A newer registration or explicit preference change wins over an old refusal.
            if (it[nativeRegistrationRevisionKey] != expectedRevision) return@edit

            it[enabledKey] = false
            it[nativeReenrollmentKey] = true
            it.remove(nativeRegistrationKey)
            it.remove(nativeRegistrationScopeKey)
            refused = true
        }

        // Do not cancel the renewal worker itself: it still has to finish handling its 403.
        if (refused) NotificationManagerCompat.from(context).cancelAll()
    }

    suspend fun selectScope(scope: String): Boolean {
        var changed = false
        context.dataStore.edit {
            if (it[scopeKey] != scope) {
                it[scopeKey] = scope
                it.remove(seenKey)
                it.remove(alertsKey)
                changed = true
            }
        }
        return changed
    }

    suspend fun seen() = context.dataStore.data.first()[seenKey].orEmpty()

    suspend fun setSeen(ids: Set<String>) {
        context.dataStore.edit { it[seenKey] = ids }
    }

    /** Creation time of the newest node alert already shown; null before the first check. */
    suspend fun alertsUntil() = context.dataStore.data.first()[alertsKey]

    suspend fun setAlertsUntil(value: Long) {
        context.dataStore.edit { it[alertsKey] = value }
    }
}

fun notificationsAllowed(context: Context): Boolean =
    (Build.VERSION.SDK_INT < 33 ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED) &&
        NotificationManagerCompat.from(context).areNotificationsEnabled()

fun schedule(context: Context, enabled: Boolean) {
    val manager = WorkManager.getInstance(context)
    // Runs at every opening: with pushes off, a followed conversation still has things to say.
    if (enabled) enqueueNativeDevice(context) else manager.cancelUniqueWork("cairn-native-device")
}

/** The person turned notifications off. A typed answer that could not leave stays readable. */
private fun clearNotifications(context: Context) {
    val manager = context.getSystemService(NotificationManager::class.java)
    manager.activeNotifications
        .filterNot { it.notification.extras.getBoolean(UNSENT_REPLY) }
        .forEach { manager.cancel(it.tag, it.id) }
}
