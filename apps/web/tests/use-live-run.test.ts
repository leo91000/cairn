import type { EffectScope } from 'vue'
import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { FoldedActivity } from '../src/activity'
import type { CachedHistory } from '../src/history-cache'
import type { LiveRunOptions } from '../src/use-live-run'
import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope, ref, watchSyncEffect } from 'vue'
import { api, ApiError, state } from '../src/api'
import {
  cacheScope,
  clearHistoryCache,
  peekHistory,
  writeHistory,
} from '../src/history-cache'
import { liveConnection } from '../src/live-connection'
import { readAhead, useLiveRun } from '../src/use-live-run'

vi.mock('../src/api', () => ({
  api: vi.fn(),
  state: {
    authenticated: true,
    signingOut: false,
    csrf: 'test-session',
    installationId: '',
  },
  ApiError: class extends Error {
    constructor(message: string, readonly status: number) { super(message) }
  },
}))
vi.mock('../src/live-connection', () => ({
  liveConnection: vi.fn(() => ({ close: vi.fn(), reconnect: vi.fn() })),
}))

let scopes: EffectScope[] = []

beforeEach(() => {
  vi.stubGlobal('window', new EventTarget())
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }))
  Object.assign(state, { installationId: '' })
})

afterEach(async () => {
  scopes.forEach(scope => scope.stop())
  scopes = []
  await clearHistoryCache()
  vi.clearAllMocks()
  vi.mocked(api).mockReset()
  vi.unstubAllGlobals()
})

async function openStream(stream: string, options?: LiveRunOptions) {
  const scope = effectScope()
  scopes.push(scope)
  const live = scope.run(() => useLiveRun(() => stream, options))!
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
  return { scope, live, accept }
}

it('releases list delivery when a conversation is terminally unavailable', async () => {
  const scope = effectScope()
  scopes.push(scope)
  const live = scope.run(() => useLiveRun(() => '/chats/missing/stream', { list: true }))!
  expect(live.carriesList.value).toBe(true)
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())

  vi.mocked(api).mockRejectedValueOnce(new ApiError('Chat not found', 404))
  vi.mocked(liveConnection).mock.calls[0]![2]('reconnecting')
  await vi.waitFor(() => expect(live.error.value).toBe('Chat not found'))
  expect(live.carriesList.value).toBe(false)
  expect(vi.mocked(liveConnection).mock.results[0]!.value.close).toHaveBeenCalled()
})

it('loads a referenced card before exposing a completed stream batch', async () => {
  const { live, accept } = await openStream('/chats/r/stream')
  const card = {
    id: 'message:1:a',
    chatId: 'r',
    position: 1,
    revision: 2,
    source: 2,
    turn: 1,
    attempt: 0,
    createdAt: 1,
    updatedAt: 2,
    content: {
      kind: 'agentMessage' as const,
      itemId: 'a',
      text: 'full answer',
      state: 'done' as const,
    },
  }
  const data = JSON.stringify(card)
  let resolve: ((value: unknown) => void) | undefined
  vi.mocked(api).mockImplementationOnce(() => new Promise((done) => {
    resolve = done
  }))
  const pending = accept({
    events: [],
    entries: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
    largeEntries: [{ snapshot: { ...card, content: { ...card.content, itemId: '', text: '' } } }],
  }, 2)
  expect(live.timeline.value).toHaveLength(0)
  resolve?.({
    entryId: card.id,
    chatId: card.chatId,
    offset: 0,
    totalBytes: new TextEncoder().encode(data).length,
    sha256: 'a'.repeat(64),
    data,
    nextOffset: null,
  })
  await pending
  expect(live.timeline.value).toMatchObject([{ id: card.id, content: { text: 'full answer' } }])
})

it('checkpoints scrolls without invalidating the chat render and reconnects at the latest position', async () => {
  const scope = effectScope()
  scopes.push(scope)
  const stream = '/chats/a/stream'
  const path = ref(stream)
  const live = scope.run(() => useLiveRun(() => path.value))!
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const followsLatest = vi.mocked(liveConnection).mock.calls.at(-1)![4]!
  const render = vi.fn()
  scope.run(() => watchSyncEffect(() => render(live.position)))
  for (let top = 100; top >= 0; top--)
    live.savePosition({ top, follow: false }, stream)

  expect(render).toHaveBeenCalledTimes(1)
  expect(live.position).toEqual({ top: 0, follow: false })
  expect(followsLatest()).toBe(false)
  live.savePosition({ top: 400, follow: true }, stream)
  expect(followsLatest()).toBe(true)
  path.value = '/chats/b/stream'
  live.savePosition({ top: 320, follow: false }, stream)
  expect(live.position).toBeUndefined()
})

it('joins the latest window from a paused cached view without forcing subsequent manual scrolls', async () => {
  const scope = await cacheScope('test-session')
  const stream = '/chats/a/stream'
  await writeHistory(scope, stream, {
    version: 2,
    cursor: 20,
    history: 'v2:r:1',
    oldest: 20,
    hasOlder: true,
    state: { execution: null, chat: null, artifacts: [] },
    entries: [],
    events: [],
    savedAt: Date.now(),
    position: { top: 53, follow: false },
  })

  const { live } = await openStream(stream, { joinLatest: () => true })
  const [, , , initial, followsLatest] = vi.mocked(liveConnection).mock.calls.at(-1)!
  expect(initial?.cursor).toBe(20)
  expect(live.position).toBeUndefined()
  expect(followsLatest?.()).toBe(true)
  live.savePosition({ top: 100, follow: false }, stream)
  expect(followsLatest?.()).toBe(false)
})

it.each(['navigation', 'hidden', 'dispose'] as const)('retains older history when an outdated copy is saved on %s before receiving a batch', async (reason) => {
  const scope = await cacheScope('test-session')
  const stream = '/chats/a/stream'
  const saved: CachedHistory = {
    version: 2,
    cursor: 20,
    history: 'v2:r:1',
    oldest: 20,
    hasOlder: true,
    state: { execution: null, chat: null, artifacts: [] },
    entries: [],
    events: [{
      id: 20,
      chatId: 'a',
      createdAt: 1,
      type: 'output',
      text: 'Recent message',
    }],
    savedAt: Date.now(),
    position: { top: 10, follow: false },
  }
  await writeHistory(scope, stream, saved)

  const path = ref(stream)
  const firstScope = effectScope()
  scopes.push(firstScope)
  const first = firstScope.run(() => useLiveRun(() => path.value, { current: () => false }))!
  // An outdated copy shows at once and says it is updating.
  expect(first.events.value).toMatchObject([{ id: 20 }])
  expect(first.connectionNotice.value).toBe('Updating…')

  first.savePosition({ top: 53, follow: false }, stream)
  if (reason === 'navigation') {
    path.value = '/chats/b/stream'
  }
  else if (reason === 'hidden') {
    Object.assign(document, { hidden: true })
    document.dispatchEvent(new Event('visibilitychange'))
  }
  else {
    firstScope.stop()
  }

  expect(peekHistory(scope, stream)).toMatchObject({ hasOlder: true, oldest: 20, cursor: 20 })
  firstScope.stop()

  const nextScope = effectScope()
  scopes.push(nextScope)
  const reopened = nextScope.run(() => useLiveRun(() => stream))!
  expect(reopened.position).toEqual({ top: 53, follow: false })
  // An ordinary resume does not resend the window boundary; the saved flag owns it.
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
  await accept({
    events: [],
    reset: false,
    more: false,
    history: saved.history,
  }, 20)
  expect(reopened.hasOlder.value).toBe(true)
  vi.mocked(api).mockResolvedValueOnce({
    events: [],
    entries: [],
    oldest: 1,
    hasOlder: false,
    history: saved.history,
  })
  await reopened.loadOlder()
  expect(api).toHaveBeenCalledWith('/chats/a/history?before=20&history=v2%3Ar%3A1')
  expect(reopened.hasOlder.value).toBe(false)
})

it('keeps the list of a compact stream and applies its changes', async () => {
  const { live, accept } = await openStream('/chats/a/stream', { list: true })
  const execution = { chatId: 'a', status: 'succeeded' }
  await accept({
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
    state: {
      execution,
      chat: { id: 'a', messages: [] },
      chats: [{ id: 'a' }, { id: 'b' }],
      artifacts: [],
    },
  } as never, 1)
  expect(live.snapshot.value?.chat?.execution).toEqual(execution)
  expect(live.carriesList.value).toBe(true)

  await accept({
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
    chatChanges: { upserts: [{ id: 'b', title: 'Moved' }], removed: ['a'], order: ['b'] },
  } as never, 1)
  expect(live.snapshot.value?.chats).toEqual([{ id: 'b', title: 'Moved' }])
  expect(live.snapshot.value?.chat?.id).toBe('a')
})

async function openSavedConversation() {
  const scope = await cacheScope('test-session')
  const stream = '/chats/a/stream'
  await writeHistory(scope, stream, {
    version: 2,
    cursor: 5,
    history: 'v2:r:1',
    state: { execution: null, chat: { id: 'a', messages: [] } as never, artifacts: [] },
    entries: [],
    events: [],
    savedAt: Date.now(),
  })
  const effect = effectScope()
  scopes.push(effect)
  const path = ref(stream)
  const live = effect.run(() => useLiveRun(() => path.value, { list: true, current: () => false }))!
  expect(live.restored.value).toBe(true)
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
  return { path, live, accept }
}

it('keeps the newest scroll checkpoint in memory until a quiet interval, with a bounded delay', async () => {
  const { path, live } = await openSavedConversation()
  const scope = await cacheScope('test-session')
  const savedTop = () => peekHistory(scope, path.value)?.position?.top
  vi.useFakeTimers()
  try {
    live.savePosition({ top: 50, follow: false })
    vi.advanceTimersByTime(1950)
    live.savePosition({ top: 90, follow: false })
    vi.advanceTimersByTime(50)
    expect(savedTop()).toBeUndefined()
    live.savePosition({ top: 120, follow: false })
    vi.advanceTimersByTime(199)
    expect(savedTop()).toBeUndefined()
    vi.advanceTimersByTime(1)
    expect(savedTop()).toBe(120)

    for (let top = 1; top <= 100; top++) {
      live.savePosition({ top, follow: false })
      expect(savedTop()).toBe(120)
      vi.advanceTimersByTime(100)
    }

    expect(savedTop()).toBe(100)
  }
  finally {
    vi.useRealTimers()
  }
})

it('keeps the saved origin on an empty confirmation and resets it on navigation', async () => {
  const { path, live, accept } = await openSavedConversation()
  expect(live.synced.value).toBe(false)
  expect(live.catchingUp.value).toBe(false)
  expect(live.connectionNotice.value).toBe('Updating…')
  await accept({
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
  }, 5)
  expect(live.synced.value).toBe(true)
  expect(live.restored.value).toBe(true)
  expect(live.connectionNotice.value).toBe('')

  path.value = '/chats/b/stream'
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalledTimes(2))
  expect(live.synced.value).toBe(false)
  expect(live.restored.value).toBe(false)
  expect(live.catchingUp.value).toBe(true)
  expect(live.snapshot.value).toBeUndefined()
})

it('distinguishes a completed replay from a live delta after the first confirmation', async () => {
  const { live, accept } = await openSavedConversation()
  const batch = {
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
  }
  await accept(batch, 5)
  const before = live.replayRevision.value
  await accept({ ...batch, more: true }, 6)
  expect(live.synced.value).toBe(true)
  expect(live.replayRevision.value).toBe(before)
  await accept(batch, 7)
  expect(live.replayRevision.value).toBe(before + 1)
  await accept(batch, 8)
  expect(live.replayRevision.value).toBe(before + 1)

  const status = vi.mocked(liveConnection).mock.calls.at(-1)![2]
  status('connecting', true)
  await accept(batch, 9)
  expect(live.replayRevision.value).toBe(before + 2)
  await accept(batch, 10)
  expect(live.replayRevision.value).toBe(before + 2)
})

it('marks a loaded page as history even while the stream stays synced', async () => {
  const { live, accept } = await openSavedConversation()
  await accept({
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
    oldest: 4,
    hasOlder: true,
  }, 5)
  const before = live.replayRevision.value
  vi.mocked(api).mockResolvedValueOnce({
    events: [call(2)],
    entries: [],
    oldest: 2,
    hasOlder: false,
    history: 'v2:r:1',
  })
  await live.loadOlder()
  expect(live.synced.value).toBe(true)
  expect(live.replayRevision.value).toBe(before + 1)
})

it('treats a saved copy completed over several batches as the server list', async () => {
  const { live, accept } = await openSavedConversation()
  // The catch-up's first batch carries the state; the completing one has nothing new.
  await accept({
    events: [],
    reset: false,
    more: true,
    history: 'v2:r:1',
    state: {
      execution: null,
      chat: { id: 'a', messages: [] },
      chats: [{ id: 'a' }],
      artifacts: [],
    },
  } as never, 6)
  expect(live.restored.value).toBe(true)
  await accept({
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
  } as never, 7)
  expect(live.restored.value).toBe(false)
  expect(live.connectionNotice.value).toBe('')
})

it('saves nothing for a stream whose state is saved elsewhere', async () => {
  const scope = await cacheScope('test-session')
  const { scope: effect, accept } = await openStream('/chats/stream', { save: false })
  await accept({
    events: [],
    reset: false,
    more: false,
    history: 'v2::0',
    state: {
      execution: null,
      chat: null,
      chats: [{ id: 'a' }],
      artifacts: [],
    },
  } as never, 0)
  effect.stop()
  expect(peekHistory(scope, '/chats/stream')).toBeUndefined()
})

it('adopts a first history revision without clearing, and clears on a later change', async () => {
  const stored = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => stored.set(key, value),
  })
  const scope = await cacheScope('test-session')
  const other = '/chats/other/stream'
  await writeHistory(scope, other, {
    version: 2,
    cursor: 0,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
    entries: [],
    events: [],
    savedAt: Date.now(),
  })
  const { accept } = await openStream('/chats/a/stream')
  const batch = (historyRevision: string) => ({
    events: [],
    reset: false,
    more: false,
    history: 'v2:r:1',
    state: {
      execution: null,
      chat: null,
      artifacts: [],
      historyRevision,
    },
  }) as never
  await accept(batch('initial'), 1)
  expect(stored.get('conversation-history-revision')).toBe('initial')
  expect(peekHistory(scope, other)).toBeDefined()
  await accept(batch('changed'), 1)
  expect(peekHistory(scope, other)).toBeUndefined()
})

function call(id: number, itemId = `c${id}`): ChatEvent {
  return {
    id,
    chatId: 'a',
    createdAt: id,
    type: 'item.completed',
    text: '',
    payload: {
      item: {
        id: itemId,
        type: 'command_execution',
        command: 'ls',
        status: 'completed',
        exit_code: 0,
        detail_omitted: true,
      },
    },
  }
}

function foldedRun(to: number, from: number): ChatEvent {
  return {
    id: to,
    chatId: 'a',
    createdAt: to,
    type: 'activity.folded',
    text: '',
    payload: {
      from,
      to,
      count: 3,
      startedAt: from,
      kinds: { command_execution: 3 },
    },
  }
}

function foldedActivity(): FoldedActivity {
  return {
    chatId: 'a',
    eventId: 4,
    from: 2,
    first: 2,
    to: 4,
    count: 3,
    kinds: { command_execution: 3 },
  }
}

it('replaces an opened folded run by its calls and saves them with the history', async () => {
  const cache = await cacheScope('test-session')
  const { scope, live, accept } = await openStream('/chats/a/stream')
  const step: ChatEvent = {
    ...call(5, 'step'),
    payload: {
      item: {
        id: 'step',
        parent_id: 'agent',
        type: 'command_execution',
        command: 'pwd',
      },
    },
  }
  await accept({
    events: [call(1), step, foldedRun(4, 2), call(6)],
    reset: true,
    more: false,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
  }, 6)
  expect(live.events.value.map(event => event.id)).toEqual([1, 4, 5, 6])

  vi.mocked(api)
    .mockResolvedValueOnce({ events: [call(2), call(3)], nextAfter: 3, hasMore: true })
    .mockResolvedValueOnce({ events: [call(4)], nextAfter: 4, hasMore: false })
  await live.expandFolded(foldedActivity())
  expect(vi.mocked(api).mock.calls.map(([path, init]) => [path, JSON.parse(String(init?.body))])).toEqual([
    ['/chats/a/activity', {
      chatId: 'a',
      after: 1,
      before: 5,
      finishedFrom: 2,
    }],
    ['/chats/a/activity', {
      chatId: 'a',
      after: 3,
      before: 5,
      finishedFrom: 2,
    }],
  ])
  expect(live.events.value.map(event => [event.id, event.type])).toEqual([
    [1, 'item.completed'],
    [2, 'item.completed'],
    [3, 'item.completed'],
    [4, 'item.completed'],
    [5, 'item.completed'],
    [6, 'item.completed'],
  ])

  scope.stop()
  expect(peekHistory(cache, '/chats/a/stream')?.events.map(event => event.id)).toEqual([1, 2, 3, 4, 5, 6])
})

it('says so when the history is replaced while a folded run is read and no longer holds it', async () => {
  const { live, accept } = await openStream('/chats/a/stream')
  await accept({
    events: [call(1), foldedRun(4, 2)],
    reset: true,
    more: false,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
  }, 4)
  let answer!: (page: unknown) => void
  vi.mocked(api).mockReturnValueOnce(new Promise((resolve) => {
    answer = resolve
  }))
  const expanding = live.expandFolded(foldedActivity())
  // The stream replaces the history with one that no longer holds the folded run.
  await accept({
    events: [call(7)],
    reset: true,
    more: false,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
  }, 7)
  answer({ events: [call(2), call(3), call(4)], nextAfter: 4, hasMore: false })
  await expect(expanding).rejects.toThrow('The history changed')
  expect(live.events.value.map(event => event.id)).toEqual([7])
})

it('reads a conversation’s opening ahead and saves it, so opening resumes from its cursor', async () => {
  const cache = await cacheScope('test-session')
  vi.mocked(api).mockResolvedValueOnce({
    batches: [
      {
        events: [call(1), call(2)],
        entries: [],
        reset: true,
        more: true,
        history: 'v2:r:1',
        oldest: 1,
        hasOlder: true,
        state: { execution: null, chat: null, artifacts: [] },
      },
      {
        events: [foldedRun(9, 3)],
        entries: [],
        reset: false,
        more: false,
        history: 'v2:r:1',
      },
    ],
    cursor: 12,
  })
  await readAhead('/chats/a/stream', 'chat-a')
  expect(api).toHaveBeenCalledWith('/chats/chat-a/opening', expect.objectContaining({ signal: expect.any(AbortSignal) }))
  expect(peekHistory(cache, '/chats/a/stream')).toMatchObject({
    cursor: 12,
    history: 'v2:r:1',
    oldest: 1,
    hasOlder: true,
    events: [{ id: 1 }, { id: 2 }, { id: 9, type: 'activity.folded' }],
  })

  // A saved copy, even an outdated one, resumes from its own cursor and keeps its pages.
  await readAhead('/chats/a/stream', 'chat-a')
  expect(api).toHaveBeenCalledTimes(1)

  // The opening shows at once and the stream resumes from the saved cursor.
  const scope = effectScope()
  scopes.push(scope)
  const live = scope.run(() => useLiveRun(() => '/chats/a/stream'))!
  expect(live.events.value.map(event => event.id)).toEqual([1, 2, 9])
  expect(vi.mocked(liveConnection).mock.calls.at(-1)![3]).toEqual({ cursor: 12, history: 'v2:r:1' })
})

it('reads nothing ahead offline, nor from an incomplete opening', async () => {
  const cache = await cacheScope('test-session')
  vi.stubGlobal('navigator', { onLine: false })
  await readAhead('/chats/a/stream', 'chat-a')
  expect(api).not.toHaveBeenCalled()

  vi.stubGlobal('navigator', { onLine: true })
  vi.mocked(api).mockResolvedValueOnce({
    batches: [{
      events: [call(1)],
      entries: [],
      reset: true,
      more: true,
      history: 'v2:r:1',
      state: { execution: null, chat: null, artifacts: [] },
    }],
    cursor: 1,
  })
  await readAhead('/chats/a/stream', 'chat-a')
  expect(peekHistory(cache, '/chats/a/stream')).toBeUndefined()
})
