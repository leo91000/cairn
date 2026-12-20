package build.cairn.app.data

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

/** The block fields the workspace program reads, taken from the block's local state. */
internal data class ReplyWorkspaceBlock(
    val id: String,
    val revision: String,
    val source: String,
    val values: JsonObject,
    val scenarios: JsonArray,
    val anchor: String,
    val draft: String,
    val valid: Boolean,
) {
    fun json() = buildJsonObject {
        put("id", id)
        put("revision", revision)
        put("source", source)
        put("values", values)
        put("scenarios", scenarios)
        put("anchor", anchor)
        put("draft", draft)
        put("valid", valid)
    }
}

/**
 * What the workspace program may ask of the app for one conversation. [evaluate] runs the fixed
 * program; [call] reaches `read_reply_workspace` or `manage_reply_workspace` and returns their
 * `data`. Snapshots go to [cache] under [scope] (installation and account), when both are known.
 */
internal class ReplyWorkspaceHost(
    val chat: String,
    val owner: Boolean,
    val fr: Boolean,
    val evaluate: suspend (JsonObject) -> JsonObject?,
    val call: suspend (manage: Boolean, args: JsonObject) -> JsonObject,
    val copyLink: (String) -> Unit,
    val cache: ReplyWorkspaceCache? = null,
    val scope: String? = null,
    val now: () -> Long = System::currentTimeMillis,
    val uuid: () -> String = { java.util.UUID.randomUUID().toString() },
    val io: kotlin.coroutines.CoroutineContext = Dispatchers.IO,
)

/**
 * The failure the workspace program receives. A Cairn error keeps its HTTP status. A transport
 * failure, a relay that could not confirm delivery or an unreadable answer has an unknown outcome
 * and carries no status, so the program reconciles before retrying a write.
 */
internal fun replyWorkspaceFailure(error: Throwable): JsonObject = buildJsonObject {
    val status = (error as? ApiException)?.takeUnless { isConnectionFailure(it) }?.status
    if (status != null) {
        put("status", status)
        put("message", error.message?.trim()?.ifEmpty { null } ?: "La demande a échoué. Réessayez.")
    } else put("message", "Connexion indisponible. Le résultat est inconnu.")
}

/**
 * One block's workspace model and effects. It lives in the view model, so it survives
 * recomposition, scrolling, expanding the reply and configuration changes. Events are evaluated one
 * at a time in order; while a request is in flight, actions and ticks are refused. A tick is
 * skipped while anything evaluates, and a person's action arriving during a tick or the opening
 * waits for it (and for the request it starts), so a tap is never lost to an evaluation it could
 * not see.
 */
internal class ReplyWorkspaceState(
    val key: ReplyDrafts.Key,
    val revision: String,
    private val parent: CoroutineScope,
) {
    // An agent may repeat a block id in a later message: each message keeps its own snapshot.
    private val cacheBlock = "${key.card}\u0000${key.block}"

    var open by mutableStateOf(false)
    /** Panels composed for this model now. */
    var attached = 0
    var model by mutableStateOf(JsonObject(emptyMap()))
        private set

    var view by mutableStateOf<List<JsonObject>>(emptyList())
        private set

    /**
     * Milliseconds before the next tick, or 0. A panel that neither autosaves nor follows a
     * subscription still ticks once a minute: a quiet redraw that sends no request.
     */
    var delay by mutableLongStateOf(0L)
        private set

    var requesting by mutableStateOf(false)
        private set

    // An event being evaluated: refuses a second action without showing a wait.
    private var acting by mutableStateOf(false)
    // Whether that event is a person's action; only then is a second tap refused.
    private var actingForUser = false
    // A person's action that arrived while a tick or the opening was evaluated.
    private var queued: String? = null
    var unavailable by mutableStateOf(false)
        private set

    /** The conversation left the list: the model only says so, read-only, and never acts again. */
    var gone by mutableStateOf(false)
        private set

    val busy
        get() = requesting || acting || queued != null

    private val job = SupervisorJob(parent.coroutineContext[kotlinx.coroutines.Job])
    private val scope = CoroutineScope(parent.coroutineContext + job)
    private val lock = Mutex()
    private var started = false
    private var renderQueued = false
    private var rendering = false
    @Volatile private var discarded = false
    // Field edits made while an event is evaluated; they win over the program's copy.
    private val typed = linkedMapOf<String, String>()
    private var block: ReplyWorkspaceBlock? = null
    private var host: ReplyWorkspaceHost? = null
    private var restore: (suspend (JsonObject, JsonArray) -> Unit)? = null
    private var revoked = false

    fun bind(
        block: ReplyWorkspaceBlock,
        host: ReplyWorkspaceHost,
        restore: suspend (JsonObject, JsonArray) -> Unit,
    ) {
        this.block = block
        this.host = host
        this.restore = restore
    }

    fun form(name: String): String =
        ((model["form"] as? JsonObject)?.get(name) as? JsonPrimitive)?.contentOrNull.orEmpty()

    /**
     * Opens the panel: from the saved snapshot the first time, then by asking for the list. A
     * reopened panel asks again while its copy is stale, missing or revoked, as on the web.
     */
    fun show() {
        if (discarded) return
        val loaded = "book" in model && !model.flag("stale") && !revoked && !unavailable
        if (started && (loaded || busy)) {
            render()
            return
        }
        revoked = false
        started = true
        acting = true
        actingForUser = false
        scope.launch {
            try {
                lock.withLock {
                    val host = host ?: return@withLock
                    val block = block ?: return@withLock
                    val cached =
                        if ("book" !in model && host.cache != null && host.scope != null)
                            withContext(host.io) {
                                host.cache.read(host.scope, host.chat, cacheBlock, revision)
                            }
                        else null
                    if (cached != null)
                        model = JsonObject(cached + ("stale" to JsonPrimitive(true)))
                    perform("open")
                }
            } finally {
                acting = false
                runQueued()
            }
        }
    }

    /**
     * A button or a tick. A tick is skipped while anything is in progress. An action is refused
     * while a request is in flight or another action evaluates; during a tick or the opening it is
     * queued once and runs right after.
     */
    fun act(event: String): Boolean {
        if (!started || discarded) return false
        if (event == "tick") {
            if (busy || rendering || renderQueued) return false
            evaluate(event, user = false)
            return true
        }
        if (requesting || queued != null || (acting && actingForUser)) return false
        if (acting) queued = event else evaluate(event, user = true)
        return true
    }

    private fun evaluate(event: String, user: Boolean) {
        acting = true
        actingForUser = user
        scope.launch {
            try {
                lock.withLock { perform(event) }
            } finally {
                acting = false
                actingForUser = false
                runQueued()
            }
        }
    }

    /** Runs the queued action once nothing evaluates and no request started meanwhile waits. */
    private fun runQueued() {
        val event = queued ?: return
        if (discarded || unavailable) {
            queued = null
            return
        }
        if (acting || requesting) return
        queued = null
        // Drop a queued tap if the settled evaluation hid or revoked its button (unknown outcome,
        // conflict, revocation, tab change).
        if (view.none { (it["action"] as? JsonPrimitive)?.contentOrNull == event }) return
        evaluate(event, user = true)
    }

    fun edit(name: String, value: String) {
        val form = (model["form"] as? JsonObject).orEmpty() + (name to JsonPrimitive(value))
        model = JsonObject(model + ("form" to JsonObject(form)))
        typed[name] = value
        render()
    }

    fun render() {
        // Skip passive block-edit re-renders while revoked or unavailable: explicit retry or
        // reopening re-evaluates the program.
        if (renderQueued || !started || discarded || revoked || unavailable) return
        renderQueued = true
        scope.launch {
            lock.withLock {
                renderQueued = false
                rendering = true
                try {
                    perform("render")
                } finally {
                    rendering = false
                }
            }
        }
    }

    /**
     * Stops the model for good. It is marked discarded before its work is cancelled, so a write in
     * flight leaves no unknown-outcome marker: closing the app or the conversation is no failure.
     */
    fun discard(purge: Boolean = false) {
        discarded = true
        job.cancel()
        val host = host
        val block = block
        if (purge && host?.cache != null && host.scope != null && block != null)
            parent.launch(host.io) {
                host.cache.remove(host.scope, host.chat, cacheBlock, onlyRevision = revision)
            }
    }

    /**
     * The conversation is no longer available (deleted or no longer listed): stops like [discard]
     * and keeps an open panel saying why, with no action, field or request left, as the web.
     */
    fun leave() {
        discard()
        val notice =
            if (host?.fr == false) "This conversation is no longer available."
            else "Cette conversation n’est plus disponible."
        model = buildJsonObject {
            put("message", notice)
            put("alert", notice)
        }
        view =
            listOf(
                buildJsonObject {
                    put("text", notice)
                    put("style", "callout")
                    put("tone", "danger")
                    put("icon", "⛔")
                }
            )
        delay = 0
        requesting = false
        acting = false
        queued = null
        unavailable = false
        gone = true
    }

    /** Evaluates one event and starts the request it asks for. Called with [lock] held. */
    private suspend fun perform(
        event: String,
        response: JsonObject? = null,
        failure: JsonObject? = null,
    ): Boolean {
        if (discarded) return false
        val host = host ?: return false
        val block = block ?: return false
        typed.clear()
        val input = buildJsonObject {
            put("event", event)
            put("model", model)
            put("block", block.json())
            put("owner", host.owner)
            put("chat", host.chat)
            put("uuid", host.uuid())
            put("now", host.now())
            put("fr", host.fr)
            if (response != null) put("response", response)
            if (failure != null) put("failure", failure)
        }
        val output = host.evaluate(input)
        if (discarded) return false
        if (output == null) {
            unavailable = true
            // No tick re-runs a failed program, and no stale button stays, as on the web.
            delay = 0
            view = emptyList()
            // The answer arrived, so nothing waits any more. A write already sent keeps its
            // unknown outcome to check. Only writes with a requestId replay and settle that
            // marker; receipts and the policy recover by their own checks, as on the web.
            val pending = model["waiting"] as? JsonObject
            val replayable = (pending?.get("requestId") as? JsonPrimitive)?.isString == true
            val settled = event == "received" || event == "failed"
            if (settled && pending != null && !replayable) model = JsonObject(model - "waiting")
            if (settled && pending != null && replayable) {
                model = JsonObject(model - "waiting" + ("retry" to pending))
                val cache = host.cache
                val partition = host.scope
                if (cache != null && partition != null)
                    withContext(host.io) {
                        cache.write(
                            partition,
                            host.chat,
                            cacheBlock,
                            revision,
                            JsonObject(model - transient),
                        ) {
                            !discarded
                        }
                    }
            }
            return false
        }
        unavailable = false

        var next = output["model"] as? JsonObject ?: JsonObject(emptyMap())
        if (typed.isNotEmpty()) {
            val form =
                (next["form"] as? JsonObject).orEmpty() +
                    typed.mapValues { JsonPrimitive(it.value) }
            next = JsonObject(next + ("form" to JsonObject(form)))
            typed.clear()
        }
        val ended = next.flag("revoked")
        revoked = ended
        // Access ended or the block is gone: keep only the explanation and alert flag, as on the
        // web, so no later answer finds `revoked` and wipes a snapshot saved after access returned.
        model =
            if (ended) JsonObject(next.filterKeys { it == "message" || it == "alert" }) else next
        view = (output["view"] as? JsonArray).orEmpty().mapNotNull { it as? JsonObject }
        delay = (output["delay"] as? JsonPrimitive)?.doubleOrNull?.toLong()?.coerceAtLeast(0) ?: 0

        val cache = host.cache
        val partition = host.scope
        if (cache != null && partition != null) {
            if (ended) withContext(host.io) { cache.remove(partition, host.chat, cacheBlock) }
            // Every answer is kept, so a write checked or settled since never comes back.
            else if (event == "received" || event == "failed") {
                // Pending dialogs and requests belong to this session only.
                val kept = JsonObject(next - transient)
                withContext(host.io) {
                    cache.write(partition, host.chat, cacheBlock, revision, kept) { !discarded }
                }
            }
        }

        (output["copyLink"] as? JsonPrimitive)?.contentOrNull?.let(host.copyLink)
        (output["restore"] as? JsonObject)?.let {
            restore?.invoke(
                it["values"] as? JsonObject ?: JsonObject(emptyMap()),
                it["scenarios"] as? JsonArray ?: JsonArray(emptyList()),
            )
        }

        val request = output["request"] as? JsonObject ?: return false
        requesting = true
        scope.launch { exchange(host, request) }
        return true
    }

    private suspend fun exchange(host: ReplyWorkspaceHost, request: JsonObject) {
        val manage = request.flag("manage")
        val args = request["args"] as? JsonObject ?: JsonObject(emptyMap())
        var response: JsonObject? = null
        var failure: JsonObject? = null
        var cancellation: CancellationException? = null
        try {
            response = host.call(manage, args)
        } catch (cancelled: CancellationException) {
            if (discarded) throw cancelled
            // The request may have reached the installation: its outcome is unknown.
            cancellation = cancelled
            failure = replyWorkspaceFailure(cancelled)
        } catch (error: Exception) {
            failure = replyWorkspaceFailure(error)
        }
        withContext(NonCancellable) {
            lock.withLock {
                val again =
                    if (response != null) perform("received", response = response)
                    else perform("failed", failure = failure)
                if (!again) requesting = false
            }
            runQueued()
        }
        if (cancellation != null) throw cancellation
    }
}

private val transient = setOf("waiting", "confirm", "review", "saving", "stale", "revoked")

private fun JsonObject.flag(key: String) = (get(key) as? JsonPrimitive)?.booleanOrNull == true

/** Workspace models of the blocks recently opened in this process, by conversation and block. */
internal class ReplyWorkspaces(private val scope: CoroutineScope) {
    private val states = LinkedHashMap<ReplyDrafts.Key, ReplyWorkspaceState>(16, 0.75f, true)
    // Lets a composition that found no model observe the one opened later.
    private var version by mutableIntStateOf(0)

    /**
     * The block's model, if it was opened. A new block revision drops it and its snapshot; an open
     * panel stays open on a fresh model of the new revision, as on the web. The model of a
     * conversation that left the list stays only while its panel is open, to say so.
     */
    fun find(key: ReplyDrafts.Key, revision: String): ReplyWorkspaceState? {
        version
        val existing = states[key] ?: return null
        if (existing.gone) {
            if (existing.open && existing.revision == revision) return existing
            states.remove(key)
            return null
        }
        if (existing.revision == revision) return existing
        states.remove(key)
        existing.discard(purge = true)
        if (!existing.open) return null
        return ReplyWorkspaceState(key, revision, scope).also {
            it.open = true
            states[key] = it
        }
    }

    fun state(key: ReplyDrafts.Key, revision: String): ReplyWorkspaceState =
        find(key, revision)
            ?: ReplyWorkspaceState(key, revision, scope).also {
                states[key] = it
                // Keep at most 32 models, never one shown or busy.
                while (states.size > 32) {
                    val victim =
                        states.entries.firstOrNull { (_, state) ->
                            state !== it && !(state.open && state.attached > 0) && !state.busy
                        } ?: break
                    states.remove(victim.key)
                    victim.value.discard()
                }
                version++
            }

    /**
     * The conversation was deleted or left the list. Its models stop; an open panel stays and says
     * the conversation is no longer available, as the web. The caller drops its snapshots.
     */
    fun discard(chat: String) {
        val removed = states.filterKeys { it.chat == chat }
        val active = removed.values.filter { !it.gone }
        active.forEach { it.leave() }
        val closed = removed.filterValues { !it.open }.keys
        states.keys.removeAll(closed)
        if (active.isNotEmpty() || closed.isNotEmpty()) version++
    }

    fun clear() {
        states.values.forEach { it.discard() }
        states.clear()
        version++
    }
}
