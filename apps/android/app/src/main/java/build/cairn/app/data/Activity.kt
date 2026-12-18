package build.cairn.app.data

import build.cairn.contracts.ChatActivityPage
import build.cairn.contracts.ReadChatActivityInput
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.encodeToJsonElement

/** The synthetic event standing for a run of finished calls the server folded. */
const val FOLDED_ACTIVITY = "activity.folded"

/** Activity a reader opened, in event order, and where to continue reading it. */
data class OpenedActivity(val events: List<ChatEvent>, val nextAfter: Long)

/**
 * Activity a reader opens: the calls of a folded run (events strictly between [after] and [before])
 * or the steps of a subagent ([parentIds]: its item ID and the IDs it replaced). A folded run reads
 * only the calls that finished from its first one ([finishedFrom]) on. Every page is followed;
 * large events are read whole like a history page's.
 */
suspend fun CairnApi.readActivity(
    path: String,
    chatId: String,
    after: Long,
    before: Long = 9_007_199_254_740_991,
    parentIds: List<String>? = null,
    finishedFrom: Long? = null,
): OpenedActivity {
    val events = mutableListOf<ChatEvent>()
    var cursor = after
    while (true) {
        val page =
            send<ChatActivityPage>(
                "POST",
                path.removeSuffix("/stream") + "/activity",
                wireJson.encodeToJsonElement(
                    ReadChatActivityInput(
                        after = cursor,
                        before = before,
                        parentIds = parentIds?.takeIf { it.isNotEmpty() },
                        chatId = chatId,
                        finishedFrom = finishedFrom,
                    )
                ),
            )
        events += readLargeEvents(path, page.events)
        require(!page.hasMore || page.nextAfter > cursor) { "Curseur d’activité invalide." }
        cursor = maxOf(cursor, page.nextAfter)
        if (!page.hasMore) break
    }
    return OpenedActivity(events, cursor)
}

/** The batches a conversation's stream would send first, and the cursor it resumes from. */
@Serializable data class OpeningPage(val batches: List<LiveBatch>, val cursor: Long)

/**
 * Reads a conversation ahead of opening it: its opening batches applied as the stream would to a
 * fresh reader, as the copy it opens on. The stream then resumes from its cursor.
 */
suspend fun CairnApi.readOpening(chatId: String): CachedHistory? {
    val path = savedChatPath(chatId)
    val page = get<OpeningPage>("/chats/${segment(chatId)}/opening")
    return openingCopy(page) { batch ->
        readLargeEvents(path, batch.events) to readLargeTimeline(path, batch.largeEntries)
    }
}

/** Applies opening batches to a fresh reader state, as [live] applies stream batches. */
internal suspend fun openingCopy(
    page: OpeningPage,
    resolve: suspend (LiveBatch) -> Pair<List<ChatEvent>, List<TimelineCard>> = { batch ->
        batch.events to emptyList()
    },
): CachedHistory? {
    // An opening cut short of its last batch would resume after cards it never received.
    if (page.batches.lastOrNull()?.more != false) return null
    val accumulator = LiveAccumulator()
    var state: LiveState? = null
    var history: String? = null
    var oldest = 0L
    var hasOlder = false
    for (batch in page.batches) {
        val (events, large) = resolve(batch)
        val reset =
            batch.reset ||
                (history != null && batch.history != history) ||
                (batch.state != null &&
                    state?.execution?.chatId != batch.state.execution?.chatId &&
                    state != null)
        if (reset) accumulator.clear()
        accumulator.append(
            events,
            batch.entries + large.map { build.cairn.contracts.TimelineChange.A(it) },
        )
        state = nextLiveState(state, batch.state, batch.chatChanges)
        history = batch.history ?: history
        if (batch.oldest != null && (reset || oldest == 0L || batch.oldest <= oldest)) {
            oldest = batch.oldest
            hasOlder = batch.hasOlder
        } else if (reset) {
            oldest = 0
            hasOlder = false
        }
    }
    accumulator.append(emptyList(), accepted = page.cursor)
    return CachedHistory(
        accumulator.cursor,
        history ?: return null,
        state ?: return null,
        accumulator.events,
        accumulator.entries,
        oldest = oldest,
        hasOlder = hasOlder,
    )
}

/** Replaces each expanded folded run by the calls it stood for, in event order. */
internal fun spliceFolded(
    events: List<ChatEvent>,
    expanded: Map<Long, List<ChatEvent>>,
): List<ChatEvent> {
    if (expanded.isEmpty() || events.none { it.type == FOLDED_ACTIVITY && it.id in expanded })
        return events
    return events
        .flatMap { event ->
            if (event.type == FOLDED_ACTIVITY) expanded[event.id] ?: listOf(event)
            else listOf(event)
        }
        .distinctBy { it.id }
        .sortedBy { it.id }
}
