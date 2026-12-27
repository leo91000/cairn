package build.cairn.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.staticCompositionLocalOf
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** Where a reader's opened activity comes from: its conversation's own endpoints. */
internal interface ActivitySource {
    /** A stored event whole: the details its summary left out. */
    suspend fun content(chatId: String, eventId: Long): ChatEvent

    /** Activity between two events, or the steps of a subagent, every page followed. */
    suspend fun activity(
        chatId: String,
        after: Long,
        before: Long = 9_007_199_254_740_991,
        parentIds: List<String>? = null,
        finishedFrom: Long? = null,
    ): OpenedActivity
}

internal fun CairnApi.activitySource(path: String) =
    object : ActivitySource {
        override suspend fun content(chatId: String, eventId: Long) =
            readEventContent(path, chatId, eventId)

        override suspend fun activity(
            chatId: String,
            after: Long,
            before: Long,
            parentIds: List<String>?,
            finishedFrom: Long?,
        ) = readActivity(path, chatId, after, before, parentIds, finishedFrom)
    }

/** Details read for the open conversation that stay cached, as on the web. */
internal const val MAX_DETAILS = 100

/** Something the reader opened: still loading, read, or failed with a message to retry from. */
internal sealed interface Opened<out T> {
    data object Loading : Opened<Nothing>

    data class Read<T>(val value: T) : Opened<T>

    data class Failed(val message: String) : Opened<Nothing>
}

/** A subagent's steps read so far, and where its next poll continues. */
internal data class OpenedSteps(
    val events: List<ChatEvent> = emptyList(),
    val nextAfter: Long = 0,
    val read: Boolean = false,
    val loading: Boolean = false,
    val error: String? = null,
)

private fun failure(error: Exception) =
    error.message?.takeIf { it.isNotBlank() } ?: "Lecture impossible. Réessayez."

/**
 * Joins newer step events. Every snapshot stays: a step keeps the place of its first event and the
 * state of its latest one, as the agent's own activity does.
 */
internal fun mergeSteps(previous: List<ChatEvent>, next: List<ChatEvent>): List<ChatEvent> =
    if (next.isEmpty()) previous else (previous + next).distinctBy { it.id }.sortedBy { it.id }

/**
 * What a reader opens of its summarized activity, kept for as long as it shows the conversation: a
 * call's details, a subagent's steps and folded runs of finished calls. [expandFolded] replaces a
 * folded run by its calls in the loaded history and reports whether that history still holds it.
 */
@Stable
internal class ActivityReader(
    private val source: ActivitySource,
    private val scope: CoroutineScope,
    private val expandFolded: (folded: Long, calls: List<ChatEvent>, generation: Long) -> Boolean =
        { _, _, _ ->
            false
        },
    /**
     * The saved history's generation, captured before a read so a cleared cache rejects its save.
     */
    private val generation: () -> Long = { 0 },
) {
    private val details = mutableStateMapOf<String, Opened<ChatEvent>>()
    /** The order details were read in; the state map keeps none. */
    private val detailOrder = ArrayDeque<String>()
    private val steps = mutableStateMapOf<String, OpenedSteps>()
    private val folds = mutableStateMapOf<Long, Opened<Unit>>()

    private fun detailKey(chatId: String, eventId: Long) = "$chatId:$eventId"

    /** A call's details, once read: cached by event for as long as the reader stays open. */
    fun details(chatId: String, eventId: Long): Opened<ChatEvent>? =
        details[detailKey(chatId, eventId)]

    /** Reads the event a summary stands for, unless it is read or being read already. */
    suspend fun loadDetails(chatId: String, eventId: Long) {
        val key = detailKey(chatId, eventId)
        when (details[key]) {
            is Opened.Read,
            Opened.Loading -> return
            else -> Unit
        }
        details[key] = Opened.Loading
        detailOrder.remove(key)
        detailOrder.addLast(key)
        details[key] =
            try {
                Opened.Read(source.content(chatId, eventId))
            } catch (e: CancellationException) {
                details.remove(key)
                detailOrder.remove(key)
                throw e
            } catch (e: Exception) {
                Opened.Failed(failure(e))
            }
        forgetOldDetails()
    }

    /**
     * Keeps the details a reader may show again, as the web does: a running call read every half
     * second would otherwise keep each growing copy of its output.
     */
    private fun forgetOldDetails() {
        var extra = details.size - MAX_DETAILS
        // The oldest reads go first, never one still loading.
        val iterator = detailOrder.iterator()
        while (extra > 0 && iterator.hasNext()) {
            val key = iterator.next()
            if (details[key] is Opened.Loading) continue
            iterator.remove()
            if (details.remove(key) != null) extra--
        }
    }

    fun steps(agent: Subagent): OpenedSteps? = steps[agent.id]

    /**
     * Reads the steps a subagent took since the last read: from its first step when it opens, then
     * what it added since, as it keeps working.
     */
    suspend fun loadSteps(agent: Subagent) {
        if (!agent.opensSteps) return
        val current = steps[agent.id] ?: OpenedSteps()
        if (current.loading) return
        steps[agent.id] = current.copy(loading = true, error = null)
        try {
            val page =
                source.activity(
                    agent.chatId,
                    after = current.nextAfter,
                    parentIds = agent.itemIds.take(16),
                )
            val previous = steps[agent.id] ?: current
            steps[agent.id] =
                previous.copy(
                    events = mergeSteps(previous.events, page.events),
                    nextAfter = maxOf(previous.nextAfter, page.nextAfter),
                    read = true,
                    loading = false,
                    error = null,
                )
        } catch (e: CancellationException) {
            steps[agent.id] = (steps[agent.id] ?: current).copy(loading = false)
            throw e
        } catch (e: Exception) {
            steps[agent.id] = (steps[agent.id] ?: current).copy(loading = false, error = failure(e))
        }
    }

    /** The subagent with the steps read so far, and so are the nested subagents among them. */
    fun opened(agent: Subagent): Subagent {
        val events = steps[agent.id]?.events ?: return agent
        val inflated = agent.withOpenedSteps(events)
        return inflated.copy(
            steps =
                inflated.steps.map { step ->
                    if (step is SubagentStep.Agent) SubagentStep.Agent(opened(step.agent)) else step
                }
        )
    }

    /** Whether a folded run is loading or failed to load; null while it is folded and at rest. */
    fun fold(folded: ActivityPresentation): Opened<Unit>? = folds[folded.eventId]

    /** Reads a folded run's calls and puts them in its place in the loaded history. */
    fun expand(folded: ActivityPresentation) {
        val run = folded.folded ?: return
        val id = folded.eventId
        if (folds[id] == Opened.Loading) return
        folds[id] = Opened.Loading
        val read = generation()
        scope.launch {
            try {
                val calls =
                    source
                        .activity(
                            folded.chatId,
                            after = run.from - 1,
                            before = run.to + 1,
                            finishedFrom = run.first,
                        )
                        .events
                require(calls.isNotEmpty()) { "Ces actions ne sont plus disponibles." }
                if (expandFolded(id, calls, read)) folds.remove(id)
                else folds[id] = Opened.Failed("L’historique a changé. Réessayez.")
            } catch (e: CancellationException) {
                folds.remove(id)
                throw e
            } catch (e: Exception) {
                folds[id] = Opened.Failed(failure(e))
            }
        }
    }
}

/** Opens the activity of the conversation streamed from [path], for as long as it shows. */
@Composable
internal fun rememberActivityReader(
    vm: CairnViewModel,
    workspace: Workspace,
    path: String?,
    live: LiveSnapshot,
): ActivityReader? {
    val enabled = workspace.session.authenticated && !workspace.signingOut
    val api = if (enabled && path != null) vm.api else null
    val scope = rememberCoroutineScope()
    val expand by rememberUpdatedState(live.expandFolded)
    return remember(path, api) {
        if (api == null || path == null) null
        else
            ActivityReader(
                api.activitySource(path),
                scope,
                { id, calls, generation -> expand(id, calls, generation) },
                { vm.historyCache.generation },
            )
    }
}

/** The reader of the conversation on screen; absent where activity cannot be opened. */
internal val LocalActivityReader = staticCompositionLocalOf<ActivityReader?> { null }
