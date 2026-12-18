import type { ChatView } from '../../../packages/contracts/chats'
import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { LiveState, TimelineEntry } from '../../../packages/contracts/live'
import { withChatExecution } from './live-state'

export interface ReadingPosition { top: number, follow: boolean }
export interface CachedHistory {
  oldest?: number
  hasOlder?: boolean
  version: 2
  cursor: number
  history: string
  state: LiveState
  events: ChatEvent[]
  /** Timeline cards; cards are interpreted by the server, never derived from events. */
  entries: TimelineEntry[]
  savedAt: number
  position?: ReadingPosition
}
/**
 * A saved conversation is current when the Fil shows nothing new since it was saved: the same
 * finished turn, no work in progress and no later change. One the Fil does not list may have
 * been deleted meanwhile: it says it is updating until its stream answers.
 */
export function savedIsCurrent(saved: CachedHistory, chats: ChatView[]) {
  const chat = saved.state.chat
  if (!chat || !chats.length)
    return true
  const known = chats.find(item => item.id === chat.id)
  if (!known)
    return false
  const execution = saved.state.execution
  return known.status === (execution?.status ?? 'idle')
    && known.status !== 'queued' && known.status !== 'running'
    && (known.finishedAt ?? null) === (execution?.finishedAt ?? null)
    && known.updatedAt <= chat.updatedAt
}

// Serialized entries: a read parses its own copy, and trimming needs no re-serialization.
interface MemoryEntry { text: string, size: number, prepared?: CachedHistory }

const memory = new Map<string, MemoryEntry>()
// The next reader takes ownership of a single pre-parsed snapshot. Replacing
// or evicting its serialized entry also invalidates the prepared copy.
let preparedKey: string | undefined
// Conversations deleted while this page is open: a reader leaving one never saves it again.
const forgotten = new Set<string>()
const scopes = new Map<string, string>()
const MAX_ENTRY = 4 * 1024 * 1024
const MAX_HISTORY = 3 * 1024 * 1024
const MAX_TOTAL = 20 * 1024 * 1024
// Saved conversations hold their own history only: the list is saved once, apart.
const MAX_COUNT = 60
const TTL = 7 * 24 * 60 * 60 * 1000
// Saved conversations are keyed by stream path, which always starts with a slash.
const LIST = 'list'
let epoch = 0
let serial = Promise.resolve()

export async function cacheScope(session: string) {
  const known = scopes.get(session)
  if (known)
    return known
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(session))
  const scope = Array.from(new Uint8Array(bytes), n => n.toString(16).padStart(2, '0')).join('')
  scopes.set(session, scope)
  return scope
}

/** The scope of a session already hashed in this page, without waiting for the digest. */
export function knownScope(session: string) {
  return scopes.get(session)
}

function valid(value: CachedHistory): boolean {
  return value?.version === 2 && typeof value.history === 'string' && value.history.startsWith('v2:')
    && Number.isSafeInteger(value.cursor) && value.cursor >= 0 && Array.isArray(value.events) && Array.isArray(value.entries)
    && !!value.state && Array.isArray(value.state.artifacts)
    && (value.state.execution === null || typeof value.state.execution?.chatId === 'string')
    && (value.state.chat === null || (typeof value.state.chat?.id === 'string' && Array.isArray(value.state.chat.messages)))
    && (!value.position || (Number.isFinite(value.position.top) && value.position.top >= 0 && typeof value.position.follow === 'boolean'))
    && Number.isFinite(value.savedAt) && Date.now() - value.savedAt < TTL
    && value.events.every(e => !!e && typeof e.text === 'string' && Number.isSafeInteger(e.id) && e.id > 0 && e.id <= value.cursor && typeof e.type === 'string')
    && value.entries.every(card => !!card && typeof card.id === 'string' && Number.isSafeInteger(card.position) && Number.isSafeInteger(card.revision) && typeof card.content?.kind === 'string')
}

// Saved conversations indexed by age and size for bounded eviction. Entries hold
// conversations without the list or the chat's duplicated run, and the list apart.
// Use a new database for incompatible snapshots so a rolled-back client can
// still open its own database at version 1. Version 5 holds merged conversation
// executions and summarized calls: copies saved before are dropped.
const DATABASE = 'cairn-history-v5'
let discardPreviousCache = true

function db() {
  return new Promise<IDBDatabase>((resolve, reject) => {
    if (discardPreviousCache) {
      indexedDB.deleteDatabase('cairn-history-v4')
      discardPreviousCache = false
    }

    const request = indexedDB.open(DATABASE, 1)
    request.onupgradeneeded = () => {
      const store = request.result.createObjectStore('entries', { keyPath: 'key' })
      store.createIndex('age', ['savedAt', 'size'])
    }

    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })
}

async function transaction<T>(mode: IDBTransactionMode, work: (store: IDBObjectStore, result: (value: T) => void) => void) {
  const database = await db()
  try {
    return await new Promise<T>((resolve, reject) => {
      const tx = database.transaction('entries', mode)
      let value: T
      tx.oncomplete = () => resolve(value)
      tx.onerror = tx.onabort = () => reject(tx.error)
      work(tx.objectStore('entries'), (result) => {
        value = result
      })
    })
  }
  finally { database.close() }
}

function enqueue(work: () => Promise<void>) {
  serial = serial.then(work).catch(() => {}) // Storage denial/quota cannot break live messages.
  return serial
}

// Newest first: deletes entries beyond the count, the total size or their age. The saved list
// is not one of the counted conversations: it tells which saved ones were deleted meanwhile.
function evict(store: IDBObjectStore) {
  let count = 0
  let total = 0
  const request = store.index('age').openKeyCursor(null, 'prev')
  request.onsuccess = () => {
    const cursor = request.result
    if (!cursor)
      return
    const [savedAt, size] = cursor.key as [number, number]
    if (!String(cursor.primaryKey).endsWith(`:${LIST}`))
      count++
    total += size
    if (count > MAX_COUNT || total > MAX_TOTAL || Date.now() - savedAt >= TTL)
      store.delete(cursor.primaryKey)
    cursor.continue()
  }
}

function remember(key: string, text: string) {
  memory.delete(key)
  memory.set(key, { text, size: text.length * 2 })
  let total = 0
  let count = 0
  for (const [id, item] of [...memory].reverse()) {
    total += item.size
    if (!id.endsWith(`:${LIST}`))
      count++
    if (total > MAX_TOTAL || count > MAX_COUNT)
      memory.delete(id)
  }
}

function parse(text: string | undefined) {
  if (!text || text.length * 2 > MAX_ENTRY)
    return undefined
  const value = JSON.parse(text) as CachedHistory
  return valid(value) ? { ...value, state: withChatExecution(value.state) } : undefined
}

/**
 * A conversation is saved without the list its stream may carry, which is saved once by
 * `writeChatList`, and without its chat's execution, which is the state's own `execution`.
 */
function saved(value: CachedHistory): CachedHistory {
  const {
    chats: _chats,
    listPending: _pending,
    requesterAgentId: _requester,
    ...state
  } = value.state
  return {
    ...value,
    state: { ...state, chat: state.chat && { ...state.chat, execution: undefined as never } },
  }
}

/** Prepare the row under the pointer without handing a mutable copy to two readers. */
export async function prepareHistory(scope: string, path: string) {
  const key = `${scope}:${path}`
  const current = memory.get(key)
  if (current?.prepared && Date.now() - current.prepared.savedAt < TTL)
    return true

  return !!await loadHistory(key, true)
}

/** A conversation read in this page, available without waiting for storage. */
export function peekHistory(scope: string, path: string): CachedHistory | undefined {
  if (forgotten.has(`${scope}:${path}`))
    return undefined
  try {
    const entry = memory.get(`${scope}:${path}`)
    if (entry?.prepared) {
      const value = entry.prepared
      delete entry.prepared
      return Date.now() - value.savedAt < TTL ? value : undefined
    }

    return parse(entry?.text)
  }
  catch {
    return undefined
  }
}

export function readHistory(scope: string, path: string) {
  return loadHistory(`${scope}:${path}`, false)
}

async function loadHistory(key: string, prepare: boolean): Promise<CachedHistory | undefined> {
  const current = epoch
  // A read started before its deletion must not bring the copy back.
  if (forgotten.has(key))
    return undefined
  let text = memory.get(key)?.text
  if (text === undefined) {
    try {
      text = await transaction<string | undefined>('readonly', (store, done) => {
        const r = store.get(key)
        r.onsuccess = () => done(r.result?.text)
      })
    }
    catch { /* Cache miss; the stream remains authoritative. */ }
  }

  try {
    // A stream write during the disk read wins.
    text = memory.get(key)?.text ?? text
    const value = parse(text)
    if (current !== epoch || !value || forgotten.has(key))
      return undefined
    remember(key, text!)
    const entry = memory.get(key)
    if (prepare && entry) {
      const previous = preparedKey && memory.get(preparedKey)
      if (previous)
        delete previous.prepared
      preparedKey = key
      entry.prepared = value
    }

    return value
  }
  catch {
    return undefined
  }
}

// A slug and its canonical ID can point at the same long history. Encode and
// trim once, keeping the per-path eviction, deletion and copy-on-read rules.
export async function writeHistory(scope: string, paths: string | string[], value: CachedHistory) {
  const targets = typeof paths === 'string' ? [paths] : paths
  const writable = targets.filter(path => !forgotten.has(`${scope}:${path}`))
  if (!writable.length)
    return
  if (!valid(value)) {
    await Promise.all(writable.map(path => removeHistory(scope, path)))
    return
  }

  const snapshot = saved(value)
  let text = JSON.stringify(snapshot)
  if (text.length * 2 + 4096 > MAX_HISTORY)
    text = JSON.stringify(recentHistory(snapshot))

  const size = text.length * 2
  if (size > MAX_ENTRY) {
    await Promise.all(writable.map(path => removeHistory(scope, path)))
    return
  }

  const current = epoch
  const savedAt = snapshot.savedAt
  const keys = writable.map(path => `${scope}:${path}`)
  for (const key of keys)
    remember(key, text)

  return enqueue(async () => {
    if (current !== epoch)
      return
    await transaction<void>('readwrite', (store) => {
      for (const key of keys) {
        store.put({
          key,
          text,
          savedAt,
          size,
        })
      }

      evict(store)
    })
  })
}

export interface SavedChatList { chats: ChatView[], planTurnsEnabled: boolean, savedAt: number }

/** The conversation list last received, shown until the server's list arrives. */
export async function readChatList(scope: string): Promise<SavedChatList | undefined> {
  const key = `${scope}:${LIST}`
  const current = epoch
  let text = memory.get(key)?.text
  if (text === undefined) {
    try {
      text = await transaction<string | undefined>('readonly', (store, done) => {
        const r = store.get(key)
        r.onsuccess = () => done(r.result?.text)
      })
    }
    catch { /* Cache miss: the stream remains authoritative. */ }
  }

  try {
    const value = text === undefined ? undefined : JSON.parse(text) as SavedChatList
    if (current !== epoch || !value || !Array.isArray(value.chats) || !Number.isFinite(value.savedAt) || Date.now() - value.savedAt >= TTL)
      return undefined
    return value
  }
  catch {
    return undefined
  }
}

export function writeChatList(scope: string, value: SavedChatList) {
  const key = `${scope}:${LIST}`
  const current = epoch
  const text = JSON.stringify(value)
  // A list too large to save must not leave an older one to be restored instead.
  if (text.length * 2 > MAX_ENTRY) {
    memory.delete(key)
    return enqueue(() => transaction<void>('readwrite', (store) => {
      store.delete(key)
    }))
  }

  remember(key, text)
  return enqueue(async () => {
    if (current !== epoch)
      return
    await transaction<void>('readwrite', (store) => {
      store.put({
        key,
        text,
        savedAt: value.savedAt,
        size: text.length * 2,
      })
      evict(store)
    })
  })
}

/** Removes a deleted conversation's saved copy for good: this page never saves it again. */
export function forgetHistory(scope: string, path: string) {
  forgotten.add(`${scope}:${path}`)
  return removeHistory(scope, path)
}

export function removeHistory(scope: string, path: string) {
  const key = `${scope}:${path}`
  memory.delete(key)
  return enqueue(() => transaction<void>('readwrite', (store) => {
    store.delete(key)
  }))
}

export function clearHistoryCache() {
  epoch++
  preparedKey = undefined
  memory.clear()
  forgotten.clear()
  return enqueue(() => {
    discardPreviousCache = true
    return transaction<void>('readwrite', (store) => {
      store.clear()
    })
  })
}

export function recentHistory(value: CachedHistory): CachedHistory {
  let size = JSON.stringify(value.state).length * 2 + 4096
  const activeWaits = new Set(value.entries.filter(card => card.content.kind === 'notice'
    && card.content.notice.code === 'backgroundTasks'
    && card.content.notice.waitingSince !== undefined))
  for (const card of activeWaits)
    size += JSON.stringify(card).length * 2 + 2
  const groups = new Map<number, number>()
  for (const event of value.events)
    groups.set(event.id, (groups.get(event.id) ?? 0) + JSON.stringify(event).length * 2 + 2)
  for (const card of value.entries) {
    if (!activeWaits.has(card))
      groups.set(card.source, (groups.get(card.source) ?? 0) + JSON.stringify(card).length * 2 + 2)
  }

  const ordered = [...groups.keys()].toSorted((a, b) => a - b)
  let start = ordered.length
  while (start > 0) {
    const bytes = groups.get(ordered[start - 1]!)!
    if (size + bytes > MAX_HISTORY)
      break
    size += bytes
    start--
  }

  if (!start)
    return value
  const oldest = ordered[start] ?? value.cursor + 1
  const events = value.events.filter(e => e.id >= oldest)
  return {
    ...value,
    events,
    entries: value.entries.filter(card => card.source >= oldest || activeWaits.has(card)),
    oldest,
    hasOlder: true,
    position: undefined,
  }
}
