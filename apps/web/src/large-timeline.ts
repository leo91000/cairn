import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ChatContentOutput } from '../../../packages/contracts/generated/typescript/ChatContentOutput'
import type { LargeTimelineReference } from '../../../packages/contracts/generated/typescript/LargeTimelineReference'
import type { ReadLargeTimelineInput } from '../../../packages/contracts/generated/typescript/ReadLargeTimelineInput'
import type { TimelineEntry } from '../../../packages/contracts/generated/typescript/TimelineEntry'
import { api } from './api'

type ContentSource = Pick<ReadLargeTimelineInput, 'snapshot'> | { chatId: string, eventId: number }

async function readChunks(path: string, source: ContentSource, signal?: AbortSignal) {
  const timeline = 'snapshot' in source
  const kind = timeline ? 'timeline' : 'event'
  const chatId = timeline ? source.snapshot.chatId : source.chatId
  const url = `${path.replace(/\/stream$/, '')}/${kind}-content`
  const encoder = new TextEncoder()
  const chunks: string[] = []
  let offset = 0
  let sha256: string | undefined
  let total: number | undefined
  for (;;) {
    const part: ChatContentOutput = await api(url, {
      method: 'POST',
      body: JSON.stringify({ ...source, offset, sha256: sha256 ?? null }),
      signal,
    })
    const invalidSource = timeline
      ? part.entryId !== source.snapshot.id
      : part.eventId !== source.eventId || part.totalBytes > 256 * 1024 * 1024 || part.totalBytes < 0
    if (invalidSource || part.chatId !== chatId || part.offset !== offset
      || (sha256 && part.sha256 !== sha256) || (total !== undefined && part.totalBytes !== total)) {
      throw new Error(timeline ? 'Timeline content changed while loading' : 'Event content changed while loading')
    }

    sha256 = part.sha256
    total = part.totalBytes
    chunks.push(part.data)
    const end = offset + encoder.encode(part.data).length
    if (end > total || (part.nextOffset === null ? end !== total : part.nextOffset !== end))
      throw new Error(`Invalid ${kind} content length`)
    if (part.nextOffset === null)
      return chunks.join('')
    if (part.nextOffset <= offset)
      throw new Error(`Invalid ${kind} content cursor`)
    offset = part.nextOffset
  }
}

/** Resolve complete cards before committing a page or a stream cursor. */
export async function readLargeTimeline(path: string, previews: LargeTimelineReference[], signal?: AbortSignal): Promise<TimelineEntry[]> {
  const cards: TimelineEntry[] = []
  for (const preview of previews) {
    const snapshot = preview.snapshot
    const card = JSON.parse(await readChunks(path, { snapshot }, signal)) as TimelineEntry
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
  const source = { chatId: preview.chatId, eventId: preview.id }
  const event = JSON.parse(await readChunks(path, source, signal)) as ChatEvent
  if (event.id !== preview.id || event.chatId !== preview.chatId || event.type !== preview.type
    || event.createdAt !== preview.createdAt || event.payload?._cairnEventContent === true) {
    throw new Error('Event identity changed while loading')
  }

  return event
}
