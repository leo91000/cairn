import type { ChatView } from '../../../packages/contracts/chats'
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
  peekHistory,
  writeHistory,
} from '../src/history-cache'

vi.mock('../src/api', () => ({
  apiOnce: vi.fn(),
  state: {
    authenticated: true,
    signingOut: false,
    csrf: 'test-session',
    installationId: '',
  },
  ApiError: class extends Error {
    constructor(message: string, readonly status: number, readonly explained = true, readonly retryAfter: string | null = null) { super(message) }
  },
}))
vi.mock('../src/reply-workspace', () => ({
  forgetChatWorkspaces: vi.fn(),
}))
vi.mock('../src/live-connection', () => ({
  liveConnection: vi.fn(() => ({ close: vi.fn(), reconnect: vi.fn() })),
}))

afterEach(async () => {
  await clearHistoryCache()
})

function saved(): CachedHistory {
  return {
    version: 2,
    cursor: 0,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
    entries: [],
    events: [],
    savedAt: Date.now(),
  }
}

it('forgets the saved copies of conversations that leave the server list', async () => {
  const { publishChats } = await import('../src/chat-list')
  const scope = await cacheScope('test-session')
  for (const path of ['/chats/gone-slug/stream', '/chats/gone/stream', '/chats/kept/stream'])
    await writeHistory(scope, path, saved())

  const gone = {
    id: 'gone',
    slug: 'gone-slug',
    createdAt: 1,
  } as ChatView
  const kept = { id: 'kept', slug: '', createdAt: 1 } as ChatView
  // The server's lists only move forward: even the newest conversation is gone once unlisted.
  const fresh = { id: 'fresh', slug: '', createdAt: Date.now() } as ChatView
  await writeHistory(scope, '/chats/fresh/stream', saved())
  publishChats([gone, kept, fresh])
  // A saved list never removes anything: only the server's list does.
  publishChats([kept], { saved: true })
  expect(peekHistory(scope, '/chats/gone-slug/stream')).toBeDefined()

  publishChats([kept])
  await vi.waitFor(() => expect(peekHistory(scope, '/chats/gone-slug/stream')).toBeUndefined())
  expect(peekHistory(scope, '/chats/gone/stream')).toBeUndefined()
  expect(peekHistory(scope, '/chats/kept/stream')).toBeDefined()
  expect(peekHistory(scope, '/chats/fresh/stream')).toBeUndefined()
})

it('forgets the workspace snapshots of conversations that leave the server list', async () => {
  const { publishChats } = await import('../src/chat-list')
  const { state } = await import('../src/api')
  const { forgetChatWorkspaces } = await import('../src/reply-workspace')
  vi.mocked(forgetChatWorkspaces).mockClear()
  state.installationId = 'installation'
  try {
    const kept = { id: 'kept', slug: '', createdAt: 1 } as ChatView
    publishChats([{ id: 'left', slug: '', createdAt: 1 } as ChatView, kept])
    publishChats([kept], { saved: true })
    expect(forgetChatWorkspaces).not.toHaveBeenCalled()

    publishChats([kept])
    expect(forgetChatWorkspaces).toHaveBeenCalledTimes(1)
    expect(forgetChatWorkspaces).toHaveBeenCalledWith('installation', 'left')
  }
  finally {
    state.installationId = ''
  }
})

it('forgets what left the list since it was saved when the server list arrives first', async () => {
  const { publishChats, useChatList } = await import('../src/chat-list')
  const { effectScope } = await import('vue')
  const { writeChatList } = await import('../src/history-cache')
  vi.stubGlobal('window', new EventTarget())
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }))
  const scope = await cacheScope('test-session')
  await writeHistory(scope, '/chats/gone/stream', saved())
  await writeHistory(scope, '/chats/newer/stream', saved())
  // Another tab saved a list holding a conversation created after the server list read here.
  await writeChatList(scope, { chats: [{ id: 'gone', slug: '', createdAt: 1 }, { id: 'kept', slug: '', createdAt: 20_000 }, { id: 'newer', slug: '', createdAt: 25_000 }] as ChatView[], planTurnsEnabled: false, savedAt: Date.now() })

  publishChats([{ id: 'kept', slug: '', createdAt: 20_000 } as ChatView])
  const effect = effectScope()
  const list = effect.run(() => useChatList())!
  await vi.waitFor(() => expect(peekHistory(scope, '/chats/gone/stream')).toBeUndefined())
  expect(peekHistory(scope, '/chats/newer/stream')).toBeDefined()
  expect(list.value.map(chat => chat.id)).toEqual(['kept'])
  effect.stop()
  vi.unstubAllGlobals()
})

it('spares recent conversations of a saved list shown before the server list, unless nothing is listed', async () => {
  vi.resetModules()
  const { publishChats } = await import('../src/chat-list')
  const history = await import('../src/history-cache')
  const scope = await history.cacheScope('test-session')
  for (const path of ['/chats/gone/stream', '/chats/newer/stream'])
    await history.writeHistory(scope, path, saved())
  const gone = { id: 'gone', slug: '', createdAt: 1 } as ChatView
  const kept = { id: 'kept', slug: '', createdAt: 20_000 } as ChatView
  const newer = { id: 'newer', slug: '', createdAt: 25_000 } as ChatView

  publishChats([gone, kept, newer], { saved: true })
  publishChats([kept])
  await vi.waitFor(() => expect(history.peekHistory(scope, '/chats/gone/stream')).toBeUndefined())
  expect(history.peekHistory(scope, '/chats/newer/stream')).toBeDefined()

  // The server's own lists only move forward, and an empty one leaves nothing to spare.
  publishChats([kept, newer])
  publishChats([])
  await vi.waitFor(() => expect(history.peekHistory(scope, '/chats/newer/stream')).toBeUndefined())
})

it('saves the list again when only the Plan setting changes', async () => {
  vi.resetModules()
  vi.useFakeTimers()
  const { publishChats } = await import('../src/chat-list')
  const history = await import('../src/history-cache')
  const scope = await history.cacheScope('test-session')
  const chats = [{ id: 'kept', slug: '', createdAt: 1 }] as ChatView[]
  publishChats(chats, { planTurnsEnabled: false })
  await vi.advanceTimersByTimeAsync(2000)
  expect(await history.readChatList(scope)).toMatchObject({ planTurnsEnabled: false })
  publishChats(chats, { planTurnsEnabled: true })
  await vi.advanceTimersByTimeAsync(2000)
  expect(await history.readChatList(scope)).toMatchObject({ planTurnsEnabled: true })
  vi.useRealTimers()
})

it('retries only pending draft confirmations after the server delay and backs off on transient errors', async () => {
  vi.resetModules()
  vi.useFakeTimers()
  const { apiOnce, ApiError, state } = await import('../src/api')
  const { publishChats } = await import('../src/chat-list')
  const { captureWorkspaceDraftScope, workspaceDraftKey } = await import('../src/workspace-drafts')
  const entries = new Map<string, string>()
  vi.stubGlobal('localStorage', { length: 0, getItem: () => null })
  vi.stubGlobal('sessionStorage', {
    get length() { return entries.size },
    key: (index: number) => [...entries.keys()][index],
    getItem: (key: string) => entries.get(key) ?? null,
    removeItem: (key: string) => entries.delete(key),
  })

  const scope = captureWorkspaceDraftScope(state.accountId, state.installationId)
  const deleted = workspaceDraftKey(scope, 'deleted', '', '')
  const active = workspaceDraftKey(scope, 'active', '', '')
  entries.set(deleted, 'Deleted draft')
  entries.set(active, 'Active draft')
  const attempts = [
    new ApiError('Rate limited', 429, true, '3'),
    new ApiError('Unavailable', 503),
    new TypeError('Network interrupted'),
    new ApiError('Chat not found', 404),
  ]
  const request = vi.mocked(apiOnce).mockImplementation(async (path) => {
    if (path === '/chats/deleted')
      throw attempts.shift()
    return { lifecycle: 'active' } as never
  })
  const calls = (id: string) => request.mock.calls.filter(([path]) => path === `/chats/${id}`).length

  try {
    publishChats([])
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('deleted')).toBe(1)
    expect(calls('active')).toBe(1)

    for (const [delay, beforeRetry] of [[3000, 1], [2000, 2], [4000, 3]] as const) {
      await vi.advanceTimersByTimeAsync(delay - 1)
      publishChats([])
      await vi.advanceTimersByTimeAsync(0)
      expect(calls('deleted')).toBe(beforeRetry)
      expect(entries.get(deleted)).toBe('Deleted draft')
      await vi.advanceTimersByTimeAsync(1)
      publishChats([])
      await vi.advanceTimersByTimeAsync(0)
      expect(calls('deleted')).toBe(beforeRetry + 1)
    }

    expect(entries.has(deleted)).toBe(false)
    expect(entries.get(active)).toBe('Active draft')
    expect(calls('active')).toBe(1)
  }
  finally {
    request.mockReset()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  }
})

it('drops drafts of deleted conversations at once, whether or not cleanup has claimed them', async () => {
  vi.resetModules()
  vi.useFakeTimers()
  const { apiOnce, state } = await import('../src/api')
  const { publishChats } = await import('../src/chat-list')
  const { captureWorkspaceDraftScope, workspaceDraftKey } = await import('../src/workspace-drafts')
  const entries = new Map<string, string>()
  vi.stubGlobal('localStorage', { length: 0, getItem: () => null })
  vi.stubGlobal('sessionStorage', {
    get length() { return entries.size },
    key: (index: number) => [...entries.keys()][index],
    getItem: (key: string) => entries.get(key) ?? null,
    removeItem: (key: string) => entries.delete(key),
  })

  const scope = captureWorkspaceDraftScope(state.accountId, state.installationId)
  const deleted = workspaceDraftKey(scope, 'deleted', '', '')
  const purging = workspaceDraftKey(scope, 'purging', '', '')
  entries.set(deleted, 'Draft of a deleted conversation')
  entries.set(purging, 'Draft of a conversation being purged')

  const request = vi.mocked(apiOnce).mockImplementation(async (path) => {
    if (path === '/chats/deleted')
      return { id: 'deleted', lifecycle: 'deleted' } as never

    if (path === '/chats/purging')
      return { id: 'purging', lifecycle: 'purging' } as never

    return {} as never
  })
  const calls = (id: string) => request.mock.calls.filter(([path]) => path === `/chats/${id}`).length

  try {
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('deleted')).toBe(1)
    expect(calls('purging')).toBe(1)
    expect(entries.has(deleted)).toBe(false)
    expect(entries.has(purging)).toBe(false)

    // Deletion is irreversible: nothing is left to recheck.
    await vi.advanceTimersByTimeAsync(120_000)
    expect(calls('deleted')).toBe(1)
    expect(calls('purging')).toBe(1)
  }
  finally {
    request.mockReset()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  }
})

it('forgets workspace snapshots on standalone installations when a chat leaves the list', async () => {
  const { publishChats } = await import('../src/chat-list')
  const { state } = await import('../src/api')
  const { forgetChatWorkspaces } = await import('../src/reply-workspace')
  vi.mocked(forgetChatWorkspaces).mockClear()
  state.installationId = ''
  publishChats([{ id: 'gone', slug: '', createdAt: 1 } as ChatView])
  publishChats([])
  expect(forgetChatWorkspaces).toHaveBeenCalledWith('', 'gone')
})
