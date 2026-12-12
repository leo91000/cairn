import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ChatContentOutput } from '../../../packages/contracts/generated/typescript/ChatContentOutput'
import type { LargeTimelineReference } from '../../../packages/contracts/generated/typescript/LargeTimelineReference'
import type { ReadLargeTimelineInput } from '../../../packages/contracts/generated/typescript/ReadLargeTimelineInput'
import type { TimelineEntry } from '../../../packages/contracts/generated/typescript/TimelineEntry'
import { api } from './api'

/** Resolve complete cards before committing a page or a stream cursor. */
export async function readLargeTimeline(path: string, previews: LargeTimelineReference[], signal?: AbortSignal): Promise<TimelineEntry[]> {
  const cards: TimelineEntry[] = []
  for (const preview of previews) {
    const snapshot = preview.snapshot
    const chunks: string[] = []
    let offset = 0
    let sha256: string | undefined
    let total: number | undefined
    for (;;) {
      const request: ReadLargeTimelineInput = { snapshot, offset, sha256: sha256 ?? null }
      const part = await api<ChatContentOutput>(`${path.replace(/\/stream$/, '')}/timeline-content`, {
        method: 'POST',
        body: JSON.stringify(request),
        signal,
      })
      if (part.entryId !== snapshot.id || part.chatId !== snapshot.chatId || part.offset !== offset || (sha256 && part.sha256 !== sha256) || (total !== undefined && part.totalBytes !== total))
        throw new Error('Timeline content changed while loading')
      sha256 = part.sha256
      total = part.totalBytes
      chunks.push(part.data)
      const end = offset + new TextEncoder().encode(part.data).length
      if (end > total || (part.nextOffset === null ? end !== total : part.nextOffset !== end))
        throw new Error('Invalid timeline content length')
      if (part.nextOffset === null)
        break
      if (part.nextOffset <= offset || part.nextOffset > total)
        throw new Error('Invalid timeline content cursor')
      offset = part.nextOffset
    }

    const card = JSON.parse(chunks.join('')) as TimelineEntry
    if (card.id !== snapshot.id || card.chatId !== snapshot.chatId || card.position !== snapshot.position || card.revision !== snapshot.revision || card.source !== snapshot.source)
      throw new Error('Timeline card changed while loading')
    cards.push(card)
  }

  return cards
}

/** Fetch raw proposal envelopes before exposing their content or advancing a cursor. */
export async function readLargeEvents(path: string, events: ChatEvent[], signal?: AbortSignal): Promise<ChatEvent[]> {
  return Promise.all(events.map(preview => preview.payload?._cairnEventContent === true ? readEventContent(path, preview, signal) : preview))
}

/** Reads one stored event whole, in chunks: an envelope's content, or a summarized call's details. */
export async function readEventContent(path: string, preview: Pick<ChatEvent, 'id' | 'chatId' | 'type' | 'createdAt'>, signal?: AbortSignal): Promise<ChatEvent> {
  const chunks: string[] = []
  let offset = 0
  let sha256: string | undefined
  let total: number | undefined
  for (;;) {
    const part = await api<ChatContentOutput>(`${path.replace(/\/stream$/, '')}/event-content`, {
      method: 'POST',
      body: JSON.stringify({
        chatId: preview.chatId,
        eventId: preview.id,
        offset,
        sha256: sha256 ?? null,
      }),
      signal,
    })
    if (part.eventId !== preview.id || part.chatId !== preview.chatId || part.offset !== offset
      || part.totalBytes > 256 * 1024 * 1024 || part.totalBytes < 0
      || (sha256 && part.sha256 !== sha256) || (total !== undefined && part.totalBytes !== total)) {
      throw new Error('Event content changed while loading')
    }

    sha256 = part.sha256
    total = part.totalBytes
    chunks.push(part.data)
    const end = offset + new TextEncoder().encode(part.data).length
    if (end > total || (part.nextOffset === null ? end !== total : part.nextOffset !== end))
      throw new Error('Invalid event content length')
    if (part.nextOffset === null)
      break
    if (part.nextOffset <= offset)
      throw new Error('Invalid event content cursor')
    offset = part.nextOffset
  }

  const event = JSON.parse(chunks.join('')) as ChatEvent
  if (event.id !== preview.id || event.chatId !== preview.chatId || event.type !== preview.type
    || event.createdAt !== preview.createdAt || event.payload?._cairnEventContent === true) {
    throw new Error('Event identity changed while loading')
  }

  return event
}
