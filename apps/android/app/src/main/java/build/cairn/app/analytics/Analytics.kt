package build.cairn.app.analytics

import android.os.Build
import build.cairn.app.BuildConfig
import build.cairn.contracts.ChatEvent
import build.cairn.contracts.ConversationExecution
import build.cairn.contracts.TimelineContent
import build.cairn.contracts.TimelineEntry
import java.time.Instant
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put
import okhttp3.HttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody

@Serializable
data class PostHogOptions(
    val apiKey: String = "",
    val host: String = "/api/account/analytics/posthog",
)

data class AnalyticsContext(
    val installationRole: String = "none",
    val transportRoute: String = "none",
)

private const val MAX_QUEUE_SIZE = 256
private const val BATCH_SIZE = 20
private const val FLUSH_INTERVAL_MS = 15_000L

/** Normalizes Compose navigation routes to closed screen names without IDs, slugs or queries. */
fun normalizeAndroidScreen(route: String?): String {
    val clean = route?.substringBefore('?')?.trim('/') ?: return "other"
    return when {
        clean.isEmpty() || clean == "fil" -> "fil"
        clean == "chats" || clean == "new-chat" -> "chats"
        clean.startsWith("chats/") || clean.startsWith("chat/") -> "chat"
        clean == "agents" -> "agents"
        clean.startsWith("agents/") && clean.contains("/configuration/") -> "coding_agent_config"
        clean.startsWith("agents/") -> "agent_detail"
        clean.startsWith("coding-agents/") ||
            clean.startsWith("coding-agent-configuration/") ||
            clean.startsWith("settings/coding-agents/") -> "coding_agent_config"
        clean == "projects" -> "projects"
        clean == "skills" || clean.startsWith("skills/") -> "skills"
        clean == "connections" -> "connections"
        clean == "nodes" -> "nodes"
        clean == "plugins" -> "plugins"
        clean.startsWith("plugins/") -> "plugin_detail"
        clean == "mcps" -> "mcps"
        clean.startsWith("mcps/") -> "mcp_detail"
        clean == "rules" -> "rules"
        clean.startsWith("rules/") -> "rule_editor"
        clean == "account" || clean == "settings/account" -> "settings_account"
        clean == "installation" || clean == "settings/installation" -> "settings_installation"
        clean == "diagnostics" ||
            clean == "settings" ||
            clean.startsWith("settings/") ||
            clean == "atelier" -> "settings"
        clean == "search" -> "other"
        clean == "authorize" -> "authorize"
        clean == "sign_in" -> "sign_in"
        else -> "other"
    }
}

class PostHogClient(
    private val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.IO),
    private val deviceProperties: () -> Map<String, Any> = ::defaultDeviceProperties,
    private val nowIso: () -> String = { Instant.now().toString() },
) {
    private data class RequestTime(val position: Long, val source: Long, val sentAt: Long)

    private data class Turn(
        val chatId: String,
        var finished: Boolean = false,
        var request: RequestTime? = null,
        val textTimes: MutableMap<Long, Long> = mutableMapOf(),
        var planAt: Long? = null,
    )

    private val lock = Any()
    private val turns = linkedMapOf<String, Turn>()
    private var endpoint: HttpUrl? = null
    private var originHeader: String = ""
    private var apiKey: String = ""
    private var httpClient: OkHttpClient? = null
    private var anonymousId: String = UUID.randomUUID().toString()
    private var identifiedAccountId: String? = null
    private var pendingIdentity: Pair<String, String>? = null
    private var context = AnalyticsContext()
    private var lastScreen: String? = null
    private val queue = ArrayDeque<JsonObject>()
    private var flushLoop: Job? = null

    private val enabledFlag = AtomicBoolean(true)

    val enabled: Boolean
        get() = enabledFlag.get()

    val isConfigured: Boolean
        get() = synchronized(lock) { apiKey.isNotEmpty() && endpoint != null }

    fun configure(origin: HttpUrl, options: PostHogOptions?, client: OkHttpClient) {
        val key = options?.apiKey?.trim().orEmpty()
        if (key.isEmpty()) return
        val path =
            options?.host?.trim()?.ifEmpty { "/api/account/analytics/posthog" }
                ?: "/api/account/analytics/posthog"
        val target =
            if (path.startsWith("/")) {
                origin
                    .newBuilder()
                    .encodedPath(path.trimEnd('/') + "/batch/")
                    .encodedQuery(null)
                    .fragment(null)
                    .build()
            } else {
                return
            }

        synchronized(lock) {
            apiKey = key
            endpoint = target
            originHeader = origin.toString().removeSuffix("/")
            httpClient = client
            if (enabled && flushLoop == null) {
                startFlushLoopLocked()
            }
        }
        enqueuePendingIdentityIfReady()
    }

    private fun startFlushLoopLocked() {
        flushLoop = scope.launch {
            while (isActive) {
                delay(FLUSH_INTERVAL_MS)
                flushNow()
            }
        }
    }

    fun setEnabled(next: Boolean, recordChange: Boolean = true) {
        val previous = enabledFlag.getAndSet(next)
        if (previous == next) return
        if (!next) {
            val jobToCancel: Job?
            synchronized(lock) {
                jobToCancel = flushLoop
                flushLoop = null
                queue.clear()
                turns.clear()
            }
            jobToCancel?.cancel()
            if (recordChange && isConfigured) {
                enqueueEvent(
                    "analytics_preference_changed",
                    mapOf("enabled" to false),
                    bypassEnabled = true,
                )
                scope.launch { flushNow() }
            }
            synchronized(lock) { identifiedAccountId = null }
        } else {
            synchronized(lock) {
                if (apiKey.isNotEmpty() && endpoint != null && flushLoop == null) {
                    startFlushLoopLocked()
                }
            }
            enqueuePendingIdentityIfReady()
            if (recordChange && isConfigured) {
                track("analytics_preference_changed", mapOf("enabled" to true))
            }
        }
    }

    fun setContext(installationRole: String? = null, transportRoute: String? = null) {
        synchronized(lock) {
            context =
                context.copy(
                    installationRole = installationRole ?: context.installationRole,
                    transportRoute = transportRoute ?: context.transportRoute,
                )
        }
    }

    fun identify(accountId: String, email: String) {
        if (accountId.isBlank()) return
        synchronized(lock) {
            val previousAccount = identifiedAccountId ?: pendingIdentity?.first
            if (previousAccount != null && previousAccount != accountId) {
                identifiedAccountId = null
                anonymousId = UUID.randomUUID().toString()
                lastScreen = null
                queue.clear()
                turns.clear()
            }
            pendingIdentity = accountId to email
        }
        enqueuePendingIdentityIfReady()
    }

    private fun enqueuePendingIdentityIfReady() {
        if (!enabled) return
        val accountId: String
        val email: String
        val previousAnon: String
        synchronized(lock) {
            if (apiKey.isEmpty() || endpoint == null) return
            val target = pendingIdentity ?: return
            if (identifiedAccountId == target.first) return
            accountId = target.first
            email = target.second
            previousAnon = anonymousId
            identifiedAccountId = accountId
        }
        val personSet = buildJsonObject {
            if (email.isNotBlank()) put("email", email)
        }
        val props = buildJsonObject {
            putAllBaseProperties()
            put("\$anon_distinct_id", previousAnon)
            put("\$set", personSet)
        }
        enqueueRaw(
            buildJsonObject {
                put("event", "\$identify")
                put("distinct_id", accountId)
                put("properties", props)
                put("timestamp", nowIso())
            }
        )
    }

    fun reset() {
        synchronized(lock) {
            identifiedAccountId = null
            pendingIdentity = null
            anonymousId = UUID.randomUUID().toString()
            lastScreen = null
            queue.clear()
            turns.clear()
        }
    }

    fun track(event: String, properties: Map<String, Any?> = emptyMap()) {
        if (!enabled) return
        enqueueEvent(event, properties, bypassEnabled = false)
    }

    // Correlation lives only in this client. Neither ID goes into the event.
    internal fun turnSent(chatId: String, messageId: String) {
        synchronized(lock) {
            if (!enabled || !isConfigured || messageId.isEmpty() || messageId in turns) return
            if (turns.size >= 128) turns.remove(turns.keys.first())
            turns[messageId] = Turn(chatId)
        }
    }

    internal fun observeTurn(
        run: ConversationExecution,
        cards: List<TimelineEntry>,
        events: List<ChatEvent> = emptyList(),
    ) {
        val messageId = run.chatExecution?.messageId ?: return
        synchronized(lock) {
            val turn = turns[messageId] ?: return
            if (turn.finished || turn.chatId != run.chatId) return

            // Retain finished IDs in case the same send is acknowledged twice.
            turn.finished = run.status in listOf("succeeded", "failed", "cancelled", "interrupted")
            val latency = observeReply(turn, messageId, cards, events)
            if (!turn.finished) return

            val provider = run.provider ?: run.snapshot?.agent?.provider ?: "unknown"
            if (latency != null) {
                track(
                    "conversation_first_response_received",
                    mapOf("coding_agent" to provider, "latency_ms" to latency),
                )
            }
            track(
                "conversation_run_finished",
                mapOf(
                    "coding_agent" to provider,
                    "status" to run.status,
                    "responded" to (latency != null),
                ),
            )
        }
    }

    private fun observeReply(
        turn: Turn,
        messageId: String,
        cards: List<TimelineEntry>,
        events: List<ChatEvent>,
    ): Long? {
        // A reconnect can replace the timeline with a window that omits the request.
        val chatId = turn.chatId
        val request =
            turn.request
                ?: run {
                    val card =
                        cards.lastOrNull {
                            it.chatId == chatId &&
                                (it.content as? TimelineContent.A)?.messageId == messageId
                        } ?: return null
                    val sentAt = (card.content as TimelineContent.A).sentAt
                    if (sentAt <= 0) return null
                    RequestTime(card.position, card.source, sentAt).also { turn.request = it }
                }

        // Retain first text timestamps across revisions, excluding any reply
        // reclassified as a failure echo while a retry streams a new one.
        for (card in cards) {
            if (
                card.chatId != chatId ||
                    card.position <= request.position ||
                    card.updatedAt < request.sentAt
            )
                continue
            val content = card.content as? TimelineContent.B ?: continue
            if (content.echo == true || content.text.isBlank()) turn.textTimes.remove(card.position)
            else if (turn.textTimes.size < 128)
                turn.textTimes.putIfAbsent(card.position, card.updatedAt)
        }

        // A plan can be the entire response. It lives in activity events.
        for (event in events) {
            if (
                event.chatId != chatId ||
                    event.id <= request.source ||
                    event.type != "item.completed" ||
                    event.createdAt < request.sentAt
            )
                continue
            val item = event.payload?.get("item") as? JsonObject ?: continue
            fun field(key: String) = (item[key] as? JsonPrimitive)?.contentOrNull
            if (
                field("type") == "proposed_plan" &&
                    field("parent_id").isNullOrEmpty() &&
                    field("request_id") == messageId &&
                    !field("text").isNullOrBlank()
            )
                turn.planAt = minOf(turn.planAt ?: event.createdAt, event.createdAt)
        }

        if (!turn.finished) return null
        val first = listOfNotNull(turn.planAt, turn.textTimes.values.minOrNull()).minOrNull()
        turn.textTimes.clear()
        return first?.minus(request.sentAt)
    }

    fun trackScreen(route: String?, properties: Map<String, Any?> = emptyMap()) {
        if (!enabled) return
        val screen = normalizeAndroidScreen(route)
        synchronized(lock) {
            if (lastScreen == screen) return
            lastScreen = screen
        }
        val merged =
            buildMap<String, Any?> {
                putAll(properties)
                put("\$screen_name", screen)
                put("screen", screen)
            }
        enqueueEvent("\$screen", merged, bypassEnabled = false)
    }

    fun flushAsync() {
        scope.launch { flushNow() }
    }

    fun close() {
        val job: Job?
        synchronized(lock) {
            job = flushLoop
            flushLoop = null
            apiKey = ""
            endpoint = null
            originHeader = ""
            httpClient = null
            queue.clear()
            turns.clear()
        }
        job?.cancel()
    }

    internal fun flushNow() {
        val targetEndpoint: HttpUrl
        val targetOrigin: String
        val targetKey: String
        val targetClient: OkHttpClient
        val batch: List<JsonObject>
        synchronized(lock) {
            if (queue.isEmpty() || endpoint == null || apiKey.isEmpty() || httpClient == null) {
                return
            }
            targetEndpoint = endpoint!!
            targetOrigin = originHeader
            targetKey = apiKey
            targetClient = httpClient!!
            batch =
                buildList(minOf(BATCH_SIZE, queue.size)) {
                    repeat(minOf(BATCH_SIZE, queue.size)) {
                        queue.removeFirstOrNull()?.let(::add)
                    }
                }
        }
        if (batch.isEmpty()) return

        val payload = buildJsonObject {
            put("api_key", targetKey)
            put("batch", JsonArray(batch))
        }
        val request =
            Request.Builder()
                .url(targetEndpoint)
                .header("Origin", targetOrigin)
                .header("Accept", "application/json")
                .post(payload.toString().toRequestBody("application/json".toMediaType()))
                .build()
        runCatching { targetClient.newCall(request).execute().use { /* Ignore upstream status */ } }
    }

    private fun enqueueEvent(
        event: String,
        properties: Map<String, Any?>,
        bypassEnabled: Boolean,
    ) {
        if (!bypassEnabled && !enabled) return
        val distinctId = synchronized(lock) { identifiedAccountId ?: anonymousId }
        val props = buildJsonObject {
            putAllBaseProperties()
            for ((key, value) in properties) {
                when (value) {
                    is String -> put(key, value)
                    is Number -> put(key, value)
                    is Boolean -> put(key, value)
                }
            }
        }
        enqueueRaw(
            buildJsonObject {
                put("event", event)
                put("distinct_id", distinctId)
                put("properties", props)
                put("timestamp", nowIso())
            }
        )
    }

    private fun enqueueRaw(item: JsonObject) {
        val shouldFlush: Boolean
        synchronized(lock) {
            if (apiKey.isEmpty() || endpoint == null) return
            while (queue.size >= MAX_QUEUE_SIZE) queue.removeFirstOrNull()
            queue.addLast(item)
            shouldFlush = queue.size >= BATCH_SIZE
        }
        if (shouldFlush) flushAsync()
    }

    private fun kotlinx.serialization.json.JsonObjectBuilder.putAllBaseProperties() {
        val currentContext = synchronized(lock) { context }
        put("platform", "android")
        put("\$lib", "cairn-android")
        put("installation_role", currentContext.installationRole)
        put("transport_route", currentContext.transportRoute)
        for ((key, value) in deviceProperties()) {
            when (value) {
                is String -> put(key, value)
                is Number -> put(key, value)
                is Boolean -> put(key, value)
            }
        }
    }
}

private fun defaultDeviceProperties(): Map<String, Any> =
    mapOf(
        "\$app_version" to BuildConfig.VERSION_NAME,
        "\$os" to "Android",
        "\$os_version" to (Build.VERSION.RELEASE ?: ""),
        "\$device_manufacturer" to (Build.MANUFACTURER ?: ""),
        "\$device_model" to (Build.MODEL ?: ""),
    )

object Analytics {
    val client = PostHogClient()

    val enabled: Boolean
        get() = client.enabled

    fun configure(origin: HttpUrl, options: PostHogOptions?, httpClient: OkHttpClient) {
        client.configure(origin, options, httpClient)
    }

    fun setEnabled(enabled: Boolean, recordChange: Boolean = true) {
        client.setEnabled(enabled, recordChange)
    }

    fun setContext(installationRole: String? = null, transportRoute: String? = null) {
        client.setContext(installationRole, transportRoute)
    }

    fun identify(accountId: String, email: String) {
        client.identify(accountId, email)
    }

    fun reset() {
        client.reset()
    }

    fun track(event: String, properties: Map<String, Any?> = emptyMap()) {
        client.track(event, properties)
    }

    fun trackScreen(route: String?, properties: Map<String, Any?> = emptyMap()) {
        client.trackScreen(route, properties)
    }

    fun flushAsync() {
        client.flushAsync()
    }
}
