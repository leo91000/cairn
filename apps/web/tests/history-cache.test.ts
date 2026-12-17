import type { CachedHistory } from '../src/history-cache'
import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  cacheScope,
  clearHistoryCache,
  forgetHistory,
  knownScope,
  peekHistory,
  prepareHistory,
  readChatList,
  readHistory,
  writeChatList,
  writeHistory,
} from '../src/history-cache'

function record(): CachedHistory {
  return {
    version: 2,
    cursor: 2,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
    entries: [],
    events: [{
      id: 2,
      chatId: 'c',
      createdAt: 1,
      type: 'item.completed',
      text: 'saved',
    }],
    savedAt: Date.now(),
  }
}

afterEach(async () => {
  vi.useRealTimers()
  await clearHistoryCache()
})
it('isolates sessions and routes, and copies snapshots before retaining them', async () => {
  const value = record()
  await writeHistory('session', '/chats/a/stream', value)
  value.events[0].text = 'mutated'
  expect((await readHistory('session', '/chats/a/stream'))?.events[0].text).toBe('saved')
  expect(await readHistory('other', '/chats/a/stream')).toBeUndefined()
  expect(await readHistory('session', '/chats/b/stream')).toBeUndefined()
  expect(await cacheScope('session')).not.toContain('session')
})
it('serializes a history once for both routes and never revives a forgotten alias', async () => {
  const paths = ['/chats/a/stream', '/chats/alias/stream']
  const history = record()
  const encode = vi.fn(() => 'saved')
  history.events[0]!.payload = { toJSON: encode }
  await writeHistory('s', paths, history)
  expect(encode).toHaveBeenCalledTimes(1)
  const first = peekHistory('s', paths[0]!)!
  first.events[0]!.text = 'changed'
  expect(peekHistory('s', paths[1]!)!.events[0]!.text).toBe('saved')
  await forgetHistory('s', paths[0]!)
  await writeHistory('s', paths, { ...history, cursor: 9 })
  expect(peekHistory('s', paths[0]!)).toBeUndefined()
  expect(peekHistory('s', paths[1]!)?.cursor).toBe(9)
})

it('saves a conversation without the list and the duplicated chat execution, and the list apart', async () => {
  const execution = { chatId: 'c', status: 'succeeded' }
  const value = {
    ...record(),
    state: {
      execution,
      chat: { id: 'c', messages: [] },
      chats: [{ id: 'c' }, { id: 'd' }],
      artifacts: [],
    },
  } as unknown as CachedHistory
  value.state.chat!.execution = execution as never
  await writeHistory('session', '/chats/c/stream', value)

  const saved = await readHistory('session', '/chats/c/stream')
  expect(saved?.state.chats).toBeUndefined()
  expect(saved?.state.chat?.execution).toEqual(execution)

  expect(await readChatList('session')).toBeUndefined()
  await writeChatList('session', { chats: [{ id: 'c' }] as never, planTurnsEnabled: true, savedAt: Date.now() })
  expect(await readChatList('session')).toMatchObject({ chats: [{ id: 'c' }], planTurnsEnabled: true })
  expect(await readChatList('other')).toBeUndefined()
  await writeChatList('session', { chats: [], planTurnsEnabled: false, savedAt: Date.now() - 8 * 24 * 60 * 60 * 1000 })
  expect(await readChatList('session')).toBeUndefined()
  // A list too large to save replaces the previous one rather than leaving it.
  await writeChatList('session', { chats: [{ id: 'c' }] as never, planTurnsEnabled: false, savedAt: Date.now() })
  await writeChatList('session', { chats: [{ id: 'x'.repeat(3 * 1024 * 1024) }] as never, planTurnsEnabled: false, savedAt: Date.now() })
  expect(await readChatList('session')).toBeUndefined()
})
it('shows a conversation saved in this page without waiting for storage', async () => {
  const scope = await cacheScope('page')
  expect(knownScope('page')).toBe(scope)
  expect(knownScope('another page')).toBeUndefined()
  await writeHistory(scope, '/chats/a/stream', record())
  const shown = peekHistory(scope, '/chats/a/stream')
  expect(shown?.events[0].text).toBe('saved')
  shown!.events[0].text = 'mutated'
  expect(peekHistory(scope, '/chats/a/stream')?.events[0].text).toBe('saved')
  expect(peekHistory(scope, '/chats/b/stream')).toBeUndefined()
  await clearHistoryCache()
  expect(peekHistory(scope, '/chats/a/stream')).toBeUndefined()
})
it('expires, bounds and clears caches even when IndexedDB is unavailable', async () => {
  await writeHistory('s', 'expired', { ...record(), savedAt: Date.now() - 8 * 86400000 })
  expect(await readHistory('s', 'expired')).toBeUndefined()
  await writeHistory('s', 'huge', { ...record(), events: [{ ...record().events[0], text: 'x'.repeat(4 * 1024 * 1024) }] })
  expect(await readHistory('s', 'huge')).toMatchObject({ events: [], hasOlder: true, oldest: 3 })
  for (let i = 0; i < 61; i++)
    await writeHistory('s', String(i), record())
  expect(await readHistory('s', '0')).toBeUndefined()
  expect(await readHistory('s', '60')).toBeDefined()
  await clearHistoryCache()
  expect(await readHistory('s', '60')).toBeUndefined()
})
it('rejects a cursor inconsistent with its saved events', async () => {
  await writeHistory('s', 'bad', { ...record(), cursor: 1 })
  expect(await readHistory('s', 'bad')).toBeUndefined()
})

it('retains previously loaded pages and reading position beyond the initial window', async () => {
  const events = Array.from({ length: 1250 }, (_, i) => ({ ...record().events[0], id: i + 1 }))
  await writeHistory('s', 'window', {
    ...record(),
    cursor: 1250,
    events,
    position: { top: 50, follow: false },
  })
  const saved = await readHistory('s', 'window')
  expect(saved?.events.map(e => e.id)).toEqual(events.map(e => e.id))
  expect(saved).toMatchObject({ cursor: 1250 })
  expect(saved?.position).toEqual({ top: 50, follow: false })
})

it('bounds cached history by bytes and invalidates offsets only when a prefix is evicted', async () => {
  const events = Array.from({ length: 4 }, (_, i) => ({ ...record().events[0], id: i + 1, text: 'x'.repeat(600 * 1024) }))
  await writeHistory('s', 'bytes', {
    ...record(),
    cursor: 4,
    events,
    position: { top: 50, follow: false },
  })
  const saved = await readHistory('s', 'bytes')
  expect(saved?.events.map(e => e.id)).toEqual([3, 4])
  expect(saved).toMatchObject({ oldest: 3, hasOlder: true, cursor: 4 })
  expect(saved?.position).toBeUndefined()
})

it('retains a bounded suffix of timeline cards together with their source events', async () => {
  const events = Array.from({ length: 4 }, (_, i) => ({ ...record().events[0], id: i + 1 }))
  const entries = events.map(event => ({
    id: `reply:${event.id}`,
    chatId: 'c',
    position: event.id === 4 ? 1 : event.id,
    source: event.id,
    revision: event.id,
    turn: 1,
    attempt: 1,
    createdAt: 1,
    updatedAt: 1,
    content: {
      kind: 'agentMessage' as const,
      itemId: `reply:${event.id}`,
      state: 'done' as const,
      text: 'x'.repeat(600 * 1024),
    },
  }))
  await writeHistory('s', 'cards', {
    ...record(),
    cursor: 4,
    events,
    entries,
    position: { top: 50, follow: false },
  })
  const saved = await readHistory('s', 'cards')
  expect(saved?.events.map(event => event.id)).toEqual([3, 4])
  expect(saved?.entries.map(card => card.source)).toEqual([3, 4])
  expect(saved).toMatchObject({ oldest: 3, hasOlder: true, cursor: 4 })
  expect(saved?.position).toBeUndefined()
})

it('retains an older active background wait when the history suffix is trimmed', async () => {
  const events = Array.from({ length: 4 }, (_, i) => ({ ...record().events[0], id: i + 1, text: 'x'.repeat(600 * 1024) }))
  const wait = {
    id: 'wait:1',
    chatId: 'c',
    position: 1,
    source: 1,
    revision: 1,
    turn: 1,
    attempt: 1,
    createdAt: 1,
    updatedAt: 1,
    content: {
      kind: 'notice' as const,
      notice: {
        code: 'backgroundTasks' as const,
        state: 'info' as const,
        prominent: false,
        tasks: ['Build'],
        taskIds: ['one'],
        waitingSince: 1,
      },
    },
  }
  await writeHistory('s', 'wait', {
    ...record(),
    cursor: 4,
    events,
    entries: [wait],
  })
  const saved = await readHistory('s', 'wait')
  expect(saved?.events.map(event => event.id)).toEqual([3, 4])
  expect(saved?.entries).toEqual([wait])
  expect(saved).toMatchObject({ oldest: 3, hasOlder: true })
})
it('never saves a forgotten conversation again in this page', async () => {
  await writeHistory('session', '/chats/gone/stream', record())
  await forgetHistory('session', '/chats/gone/stream')
  await writeHistory('session', '/chats/gone/stream', record())
  expect(await readHistory('session', '/chats/gone/stream')).toBeUndefined()
  await writeHistory('session', '/chats/kept/stream', record())
  expect(await readHistory('session', '/chats/kept/stream')).toBeDefined()
})

it('drops copies saved before calls arrived summarized, keeping summarized copies in their own database', async () => {
  const opened: string[] = []
  const deleted: string[] = []
  vi.stubGlobal('indexedDB', {
    deleteDatabase: (name: string) => deleted.push(name),
    open(name: string) {
      opened.push(name)
      const request: { error: Error, onerror?: () => void } = { error: new Error('Unavailable') }
      queueMicrotask(() => request.onerror?.())
      return request
    },
  })
  try {
    await clearHistoryCache()
    expect(deleted).toEqual(['cairn-history-v4'])
    expect(opened).toEqual(['cairn-history-v5'])

    // Only the first use removes the previous database.
    const scope = await cacheScope('version-session')
    await readHistory(scope, '/chats/missing/stream')
    expect(deleted).toEqual(['cairn-history-v4'])
    expect(opened).toEqual(['cairn-history-v5', 'cairn-history-v5'])
  }
  finally {
    vi.unstubAllGlobals()
  }
})

it('takes a prepared copy once and invalidates it on replacement, expiry and deletion', async () => {
  vi.useFakeTimers()
  const path = '/chats/target/stream'
  await writeHistory('s', path, record())
  expect(await prepareHistory('s', path)).toBe(true)
  const parse = vi.spyOn(JSON, 'parse')
  try {
    const first = peekHistory('s', path)!
    expect(parse).not.toHaveBeenCalled()
    first.events[0].text = 'reader edit'
    expect(peekHistory('s', path)?.events[0].text).toBe('saved')
  }
  finally { parse.mockRestore() }

  await prepareHistory('s', path)
  await writeHistory('s', path, { ...record(), cursor: 9 })
  expect(peekHistory('s', path)?.cursor).toBe(9)
  await prepareHistory('s', path)
  vi.advanceTimersByTime(8 * 86400000)
  expect(peekHistory('s', path)).toBeUndefined()
  await writeHistory('s', path, record())
  await prepareHistory('s', path)
  await forgetHistory('s', path)
  expect(peekHistory('s', path)).toBeUndefined()
})
