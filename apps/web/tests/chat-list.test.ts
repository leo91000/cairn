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
    state: { run: null, chat: null, artifacts: [] },
    entries: [],
    events: [],
    savedAt: Date.now(),
  }
}

it('forgets the saved copies of conversations that leave the server list', async () => {
  const { publishChats } = await import('../src/chat-list')
  const scope = await cacheScope('test-session')
  for (const path of ['/chats/gone-slug/stream', '/chats/gone/stream', '/runs/gone-run/stream', '/chats/kept/stream'])
    await writeHistory(scope, path, saved())

  const gone = {
    id: 'gone',
    slug: 'gone-slug',
    runId: 'gone-run',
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
  // Run logs do not name their conversation: every saved one goes.
  expect(peekHistory(scope, '/runs/gone-run/stream')).toBeUndefined()
  expect(peekHistory(scope, '/chats/kept/stream')).toBeDefined()
  expect(peekHistory(scope, '/chats/fresh/stream')).toBeUndefined()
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
  const trash = workspaceDraftKey(scope, 'trash', '', '')
  entries.set(deleted, 'Deleted draft')
  entries.set(trash, 'Recoverable draft')
  const attempts = [
    new ApiError('Rate limited', 429, true, '3'),
    new ApiError('Unavailable', 503),
    new TypeError('Network interrupted'),
    new ApiError('Chat not found', 404),
  ]
  const request = vi.mocked(apiOnce).mockImplementation(async (path) => {
    if (path === '/chats/deleted')
      throw attempts.shift()
    return {} as never
  })
  const calls = (id: string) => request.mock.calls.filter(([path]) => path === `/chats/${id}`).length

  try {
    publishChats([])
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('deleted')).toBe(1)
    expect(calls('trash')).toBe(1)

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
    expect(entries.get(trash)).toBe('Recoverable draft')
    expect(calls('trash')).toBe(1)
  }
  finally {
    request.mockReset()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  }
})

it('rechecks trashed drafts after their purge deadline or recheck cap and clears purged records', async () => {
  vi.resetModules()
  vi.useFakeTimers()
  vi.setSystemTime(new Date('2026-12-05T10:00:00Z'))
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
  const expiring = workspaceDraftKey(scope, 'expiring', '', '')
  const earlyPurge = workspaceDraftKey(scope, 'early-purge', '', '')
  const purging = workspaceDraftKey(scope, 'purging', '', '')
  entries.set(expiring, 'Draft waiting for purge deadline')
  entries.set(earlyPurge, 'Draft deleted early on another device')
  entries.set(purging, 'Draft already purging')

  const start = Date.now()
  let expiringGone = false
  let earlyPurgeGone = false
  const request = vi.mocked(apiOnce).mockImplementation(async (path) => {
    if (path === '/chats/expiring') {
      if (expiringGone)
        throw new ApiError('Chat not found', 404)
      return { id: 'expiring', lifecycle: 'trash', purgeAt: start + 5000 } as never
    }

    if (path === '/chats/early-purge') {
      if (earlyPurgeGone)
        throw new ApiError('Chat not found', 404)
      return { id: 'early-purge', lifecycle: 'trash', purgeAt: start + 86_400_000 } as never
    }

    if (path === '/chats/purging')
      return { id: 'purging', lifecycle: 'purging' } as never

    return {} as never
  })
  const calls = (id: string) => request.mock.calls.filter(([path]) => path === `/chats/${id}`).length

  try {
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('expiring')).toBe(1)
    expect(calls('early-purge')).toBe(1)
    expect(calls('purging')).toBe(1)
    expect(entries.has(purging)).toBe(false)
    expect(entries.get(expiring)).toBe('Draft waiting for purge deadline')
    expect(entries.get(earlyPurge)).toBe('Draft deleted early on another device')

    await vi.advanceTimersByTimeAsync(4999)
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('expiring')).toBe(1)
    expect(calls('early-purge')).toBe(1)

    // At the purge deadline the server may still be sweeping; back off and keep the draft until confirmed gone.
    await vi.advanceTimersByTimeAsync(1)
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('expiring')).toBe(2)
    expect(entries.get(expiring)).toBe('Draft waiting for purge deadline')

    expiringGone = true
    await vi.advanceTimersByTimeAsync(999)
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('expiring')).toBe(2)

    await vi.advanceTimersByTimeAsync(1)
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('expiring')).toBe(3)
    expect(entries.has(expiring)).toBe(false)

    // Even with a distant purge deadline, another device's early Delete now is observed after the recheck cap.
    earlyPurgeGone = true
    await vi.advanceTimersByTimeAsync(53_999)
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('early-purge')).toBe(1)

    await vi.advanceTimersByTimeAsync(1)
    publishChats([])
    await vi.advanceTimersByTimeAsync(0)
    expect(calls('early-purge')).toBe(2)
    expect(entries.has(earlyPurge)).toBe(false)
  }
  finally {
    request.mockReset()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  }
})
