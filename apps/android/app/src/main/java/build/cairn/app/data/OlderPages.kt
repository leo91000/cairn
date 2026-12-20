package build.cairn.app.data

/** Older pages belong to one displayed history/epoch, independently of stream collection. */
internal class OlderPages {
    /** A page or disclosure may split a group or change its summary without new work. */
    var historyRevision = 0L
        private set

    private var events = emptyList<ChatEvent>()
    private var cards = emptyList<TimelineCard>()
    private var history: String? = null
    private var epoch = 0
    private var oldest: Long? = null
    private var hasOlder = false
    /** Folded runs the reader expanded, by the folded event's ID, with the calls they stood for. */
    private var expanded = emptyMap<Long, List<ChatEvent>>()

    private fun revalidate(snapshot: LiveSnapshot) {
        if (snapshot.history != history || snapshot.epoch != epoch) {
            events = emptyList()
            cards = emptyList()
            oldest = null
            expanded = emptyMap()
            history = snapshot.history
            epoch = snapshot.epoch
        }
    }

    fun display(snapshot: LiveSnapshot): LiveSnapshot {
        revalidate(snapshot)
        val boundary =
            oldest
                ?: return if (expanded.isEmpty()) snapshot
                else snapshot.copy(events = spliceFolded(snapshot.events, expanded))
        return snapshot.copy(
            events = spliceFolded(mergeHistory(events, snapshot.events), expanded),
            entries = mergeCards(cards, snapshot.entries),
            oldest = boundary,
            hasOlder = hasOlder,
        )
    }

    /**
     * Replaces a folded run by the calls it stood for, wherever it was loaded: in the stream's
     * window or an older page. Return null when the history has since been replaced.
     */
    fun expand(folded: Long, calls: List<ChatEvent>, snapshot: LiveSnapshot): LiveSnapshot? {
        if (snapshot.events.none { it.id == folded && it.type == FOLDED_ACTIVITY }) return null
        revalidate(snapshot)
        expanded = expanded + (folded to calls)
        historyRevision++
        return display(snapshot)
    }

    /** Return null for a response from a history that has since been replaced. */
    fun apply(
        page: HistoryPage,
        snapshot: LiveSnapshot,
        requested: LiveSnapshot,
    ): LiveSnapshot? {
        if (
            snapshot.history != requested.history ||
                snapshot.epoch != requested.epoch ||
                page.history != requested.history
        )
            return null

        require(page.oldest < requested.oldest || !page.hasOlder) {
            "Page d’historique invalide."
        }

        revalidate(snapshot)
        events = mergeHistory(page.events, events)
        cards = mergeCards(page.entries, cards)
        oldest = page.oldest
        hasOlder = page.hasOlder
        historyRevision++
        return display(snapshot)
    }
}
