import type { EffectScope } from 'vue'
import type { CachedHistory } from '../src/history-cache'
import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope, ref } from 'vue'
import { api, ApiError, state } from '../src/api'
import {
  cacheScope,
  clearHistoryCache,
  peekHistory,
  writeHistory,
} from '../src/history-cache'
import { liveConnection } from '../src/live-connection'
import { useLiveRun } from '../src/use-live-run'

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
  const scope = effectScope()
  scopes.push(scope)
  const live = scope.run(() => useLiveRun(() => '/chats/r/stream'))!
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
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
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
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
  const scope = effectScope()
  scopes.push(scope)
  const live = scope.run(() => useLiveRun(() => '/chats/a/stream', { list: true }))!
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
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

it('treats a saved copy completed over several batches as the server list', async () => {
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
  const live = effect.run(() => useLiveRun(() => stream, { list: true, current: () => false }))!
  expect(live.restored.value).toBe(true)
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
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
  const effect = effectScope()
  scopes.push(effect)
  effect.run(() => useLiveRun(() => '/chats/stream', { save: false }))
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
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
  const effect = effectScope()
  scopes.push(effect)
  effect.run(() => useLiveRun(() => '/chats/a/stream'))
  await vi.waitFor(() => expect(liveConnection).toHaveBeenCalled())
  const accept = vi.mocked(liveConnection).mock.calls.at(-1)![1]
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
