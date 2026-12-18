import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { TimelineChange, TimelineEntry } from '../../../packages/contracts/live'
import { FOLDED_ACTIVITY } from './activity'

/**
 * A stream's events and timeline cards, with its replay cursor. Cards arrive already
 * interpreted by the server: a newer revision replaces an older one, and a streaming
 * reply may only send the text it appends to the copy this stream delivered.
 */
export class LiveTimeline {
  cursor = 0
  events: ChatEvent[] = []
  cards = new Map<string, TimelineEntry>()
  private streamCards = new Map<string, TimelineEntry>()

  copy() {
    const next = new LiveTimeline()
    next.cursor = this.cursor
    next.events = this.events.slice()
    next.cards = new Map(this.cards)
    next.streamCards = new Map(this.streamCards)
    return next
  }

  restore(events: ChatEvent[], cursor: number, cards: TimelineEntry[]) {
    this.cursor = cursor
    this.events = events.slice()
    this.cards = new Map(cards.map(card => [card.id, card]))
    this.streamCards = new Map(this.cards)
  }

  /** Applies a live batch: events after the cursor, then the cards they changed. */
  apply(events: ChatEvent[], changes: TimelineChange[] = [], cursor = this.cursor) {
    for (const event of events) {
      // A folded run takes its last call's ID, after the steps delivered before it.
      if (event.id <= this.cursor) {
        if (event.type === FOLDED_ACTIVITY && !this.events.some(known => known.id === event.id))
          this.events.splice(this.events.findLastIndex(known => known.id < event.id) + 1, 0, event)
        continue
      }

      this.events.push(event)
      this.cursor = event.id
    }

    for (const change of changes) {
      if (change.kind === 'upsert') {
        const previous = this.streamCards.get(change.entry.id)
        if (previous && previous.revision >= change.entry.revision)
          continue
        this.streamCards.set(change.entry.id, change.entry)
        this.upsert(change.entry)
        continue
      }

      const card = this.streamCards.get(change.id)
      if (card?.content.kind !== 'agentMessage')
        throw new Error('Missing streamed message baseline')
      if (change.revision <= card.revision)
        continue
      const updated = {
        ...card,
        revision: change.revision,
        source: change.source,
        updatedAt: change.updatedAt,
        content: { ...card.content, text: card.content.text + change.text },
      }
      this.streamCards.set(change.id, updated)
      this.upsert(updated)
    }

    this.cursor = Math.max(this.cursor, cursor)
  }

  /** Joins an older history page; neither its events nor its cards replace newer copies. */
  merge(events: ChatEvent[], cards: TimelineEntry[]) {
    // Ordinary pages strictly precede the loaded window. Only overlapping,
    // duplicated or unordered input needs indexing and conflict resolution.
    const oldest = this.events[0]?.id ?? Infinity
    const ordered = (items: ChatEvent[]) => items.every((event, index) => !index || items[index - 1]!.id < event.id)
    if ((!events.length || events.at(-1)!.id < oldest) && ordered(events) && ordered(this.events)) {
      this.events = events.concat(this.events)
    }
    else {
      const byId = new Map<number, ChatEvent>()
      for (const event of events)
        byId.set(event.id, event)
      for (const event of this.events)
        byId.set(event.id, event)
      this.events = [...byId.values()].sort((a, b) => a.id - b.id)
    }

    for (const card of cards)
      this.upsert(card)
  }

  /** Replaces a folded run of calls by the events it stands for, read when the reader opened it. */
  expand(folded: number, events: ChatEvent[]) {
    this.events = unfoldEvents(this.events, folded, events.filter(event => event.id <= this.cursor))
  }

  upsert(card: TimelineEntry) {
    const current = this.cards.get(card.id)
    if (!current || current.revision <= card.revision)
      this.cards.set(card.id, card)
  }

  /** Cards in the order they first appeared. */
  entries() {
    return [...this.cards.values()].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id))
  }
}

/**
 * History with a folded run replaced by the events it stands for. Events delivered beside
 * the folded one (steps of subagents, measurements) are not repeated.
 */
export function unfoldEvents(history: ChatEvent[], folded: number, events: ChatEvent[]) {
  const kept = history.filter(event => event.id !== folded || event.type !== FOLDED_ACTIVITY)
  return [...new Map([...kept, ...events].map(event => [event.id, event])).values()].sort((a, b) => a.id - b.id)
}
