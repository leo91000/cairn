import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { state } from '../src/api'
import {
  cacheScope,
  clearHistoryCache,
  peekHistory,
  writeHistory,
} from '../src/history-cache'
import { warmHistory } from '../src/use-live-run'

vi.mock('../src/api', () => ({
  api: vi.fn(),
  state: {
    authenticated: true,
    signingOut: false,
    csrf: 'test-session',
    installationId: '',
  },
  ApiError: class extends Error {},
}))
vi.mock('../src/live-connection', () => ({
  liveConnection: vi.fn(() => ({ close: vi.fn(), reconnect: vi.fn() })),
}))

function watchStorage() {
  const open = vi.fn(() => {
    throw new Error('Storage unavailable')
  })
  vi.stubGlobal('indexedDB', { deleteDatabase: vi.fn(), open })
  return open
}

afterEach(async () => {
  Object.assign(state, { authenticated: true, signingOut: false })
  await clearHistoryCache()
  vi.unstubAllGlobals()
})

it('reads a conversation from storage only when the page does not hold it', async () => {
  const open = watchStorage()
  await warmHistory('/chats/a/stream')
  const scope = await cacheScope('test-session')
  expect(open).toHaveBeenCalledTimes(1)

  await writeHistory(scope, '/chats/b/stream', {
    version: 2,
    cursor: 0,
    history: 'v2:r:1',
    state: { execution: null, chat: null, artifacts: [] },
    entries: [],
    events: [],
    savedAt: Date.now(),
  })
  open.mockClear()
  await warmHistory('/chats/b/stream')
  expect(open).not.toHaveBeenCalled()
  expect(peekHistory(scope, '/chats/b/stream')?.history).toBe('v2:r:1')
})

it('reads nothing once signed out', async () => {
  const open = watchStorage()
  Object.assign(state, { signingOut: true })
  await warmHistory('/chats/a/stream')
  expect(open).not.toHaveBeenCalled()
})
