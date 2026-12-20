import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { createMemoryHistory } from 'vue-router'

vi.mock('vue-router', async (importOriginal) => {
  const actual = await importOriginal<typeof import('vue-router')>()
  return {
    ...actual,
    createWebHistory: (base?: string) => createMemoryHistory(base),
  }
})

vi.mock('../src/views/Chats.vue', () => ({ default: { render: () => null } }))
vi.mock('../src/views/Settings.vue', () => ({ default: { render: () => null } }))

function storage() {
  const entries = new Map<string, string>()
  return {
    get length() { return entries.size },
    getItem: (key: string) => entries.get(key) ?? null,
    key: (index: number) => [...entries.keys()][index] ?? null,
    removeItem: (key: string) => entries.delete(key),
    setItem: (key: string, value: string) => entries.set(key, value),
  }
}

beforeEach(() => {
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('document', {
    getElementById: () => null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    cookie: '',
  })
  vi.stubGlobal('window', {
    location: new URL('https://cairn.test/installations/alpha/chats/c1'),
    history: { state: null, replaceState: vi.fn() },
    name: '',
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  })
})

afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.resetModules()
})

it('opens the same block link again after a page without replies, where nothing claims links', async () => {
  const { state } = await import('../src/api')
  const { workspaceRouter } = await import('../src/router')
  const { blockLink, claimBlockLink } = await import('../src/reply-workspace')
  Object.assign(state, {
    accountId: 'member',
    installationId: 'installation',
    installationRole: 'owner',
    ready: true,
    authenticated: true,
  })

  const link = blockLink('https://cairn.test/installations/alpha/chats/c1', 'estimate')
  const opened: string[] = []
  const deferred: Array<() => void> = []
  const follow = (message: string) => claimBlockLink(link, 'estimate', () => opened.push(message), run => deferred.push(run))
  const flush = () => deferred.splice(0).forEach(run => run())

  const router = workspaceRouter('/installations/alpha/')
  await router.push('/chats/c1?block=estimate')
  await router.isReady()
  follow('first')
  flush()
  // A re-render on the same address does not open it twice.
  follow('again')
  flush()
  expect(opened).toEqual(['first'])

  // Settings shows no reply, so no claim sees the address without a block.
  await router.push('/settings')
  await router.push('/chats/c1?block=estimate')
  follow('second')
  flush()
  expect(opened).toEqual(['first', 'second'])
})
