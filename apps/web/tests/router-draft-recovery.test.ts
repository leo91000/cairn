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
vi.mock('../src/views/Resources.vue', () => ({ default: { render: () => null } }))

function storage(full = false) {
  const entries = new Map<string, string>()
  return {
    get length() { return entries.size },
    getItem: (key: string) => entries.get(key) ?? null,
    key: (index: number) => [...entries.keys()][index] ?? null,
    removeItem: (key: string) => entries.delete(key),
    setItem(key: string, value: string) {
      if (full)
        throw new DOMException('Storage full', 'QuotaExceededError')
      entries.set(key, value)
    },
  }
}

beforeEach(() => {
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', storage())
})

afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.resetModules()
})

it('carries the Account recovery snapshot pointer across Settings navigation until drafts become durable', async () => {
  const history = {
    state: null as Record<string, unknown> | null,
    replaceState(next: Record<string, unknown>) {
      this.state = next
    },
  }
  vi.stubGlobal('document', {
    getElementById: () => null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    cookie: '',
  })
  vi.stubGlobal('window', {
    location: new URL('https://cairn.test/installations/alpha/chats/c1'),
    history,
    name: '',
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  })

  const { state } = await import('../src/api')
  const { workspaceRouter } = await import('../src/router')
  const drafts = await import('../src/workspace-drafts')

  state.accountId = 'member'
  state.installationId = 'installation'
  state.installationRole = 'owner'
  state.ready = true
  state.authenticated = true

  const scope = { accountId: 'member', installationId: 'installation' }
  const chatKey = drafts.workspaceDraftKey(scope, 'c1', '', '')
  const local = storage()
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', local)

  drafts.saveWorkspaceDraft(chatKey, 'Double-quota draft', 'false', { scope })
  const snapshotId = drafts.stashAccountDrafts(scope.accountId, scope.installationId)!
  drafts.clearPendingWorkspaceDrafts()

  const baseSetItem = local.setItem.bind(local)
  let localFull = true
  vi.spyOn(local, 'setItem').mockImplementation((key, value) => {
    if (localFull)
      throw new DOMException('Storage full', 'QuotaExceededError')
    baseSetItem(key, value)
  })

  expect(drafts.restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)

  const currentState = () => history.state

  const router = workspaceRouter('/installations/alpha/')
  await router.push('/chats/c1')
  await router.isReady()
  expect(currentState()?.cairnDraftReturnId).toBe(snapshotId)

  // Navigating to Settings creates a new history entry; afterEach must carry the recovery pointer.
  history.state = null
  await router.push('/settings')
  expect(currentState()?.cairnDraftReturnId).toBe(snapshotId)

  // Once the draft is durably persisted, subsequent workspace navigation no longer carries the pointer.
  localFull = false
  drafts.saveWorkspaceDraft(chatKey, 'Persisted draft', 'false', { scope })
  history.state = null
  await router.push('/agents')
  expect(currentState()?.cairnDraftReturnId).toBeUndefined()
})
