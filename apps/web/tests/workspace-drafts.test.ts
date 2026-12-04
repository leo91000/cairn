import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  clearPendingWorkspaceDrafts,
  forgetConversationDrafts,
  migrateWorkspaceDraft,
  readWorkspaceDraft,
  restoreAccountDrafts,
  restoreWorkspaceDraft,
  saveWorkspaceDraft,
  stashAccountDrafts,
  workspaceDraftKey,
} from '../src/workspace-drafts'

const scope = { accountId: 'member', installationId: 'installation' }
const provisional = workspaceDraftKey(scope.installationId, undefined, 'main', '')
const authorized = workspaceDraftKey(scope.installationId, undefined, 'research', '')
const chat = workspaceDraftKey(scope.installationId, 'chat-id', '', '')
const slug = workspaceDraftKey(scope.installationId, 'chat-slug', '', '')
const otherChat = workspaceDraftKey(scope.installationId, 'chat-id-other', '', '')
const backupKey = (id: string) => `cairn-account-drafts:${id}`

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
  clearPendingWorkspaceDrafts()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('moves the newer provisional text and Plan choice after a remount', () => {
  saveWorkspaceDraft(authorized, 'Older draft', 'false', { scope })
  saveWorkspaceDraft(provisional, 'Newer draft', 'true', { scope })
  clearPendingWorkspaceDrafts()
  migrateWorkspaceDraft(provisional, authorized, scope)

  expect(readWorkspaceDraft(authorized)).toMatchObject({ text: 'Newer draft', plan: 'true' })
  expect(readWorkspaceDraft(provisional)).toMatchObject({ text: null, plan: null })
})

it('keeps the authorized draft when the provisional draft is older', () => {
  saveWorkspaceDraft(provisional, 'Older Plan draft', 'true', { scope })
  saveWorkspaceDraft(authorized, 'Newer ordinary draft', 'false', { scope })
  migrateWorkspaceDraft(provisional, authorized, scope)

  expect(readWorkspaceDraft(authorized)).toMatchObject({ text: 'Newer ordinary draft', plan: 'false' })
})

it('moves an explicit edit in this mount even when its recorded timestamp is older', () => {
  saveWorkspaceDraft(provisional, '', 'false', { scope })
  saveWorkspaceDraft(authorized, 'Older text still stored at the destination', 'true', { scope })
  migrateWorkspaceDraft(provisional, authorized, scope, true)

  expect(readWorkspaceDraft(authorized)).toMatchObject({ text: '', plan: 'false' })
  expect(readWorkspaceDraft(provisional)).toMatchObject({ text: null, plan: null })
})

it('migrates a legacy draft with no timestamp when the destination is empty', () => {
  sessionStorage.setItem(provisional, 'Draft from an older client')
  migrateWorkspaceDraft(provisional, authorized, scope)

  expect(readWorkspaceDraft(authorized)).toMatchObject({ text: 'Draft from an older client', plan: null })
  expect(readWorkspaceDraft(provisional)).toMatchObject({ text: null, plan: null })
})

it('keeps the opaque backup after a second tab copies it to session storage', () => {
  const originalSession = storage(true)
  vi.stubGlobal('sessionStorage', originalSession)
  saveWorkspaceDraft(chat, 'Plan for the original tab', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!
  const backup = localStorage.getItem(backupKey(id))

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(undefined, scope.accountId, scope.installationId)
  expect(readWorkspaceDraft(chat)).toMatchObject({ text: null, plan: null })
  restoreAccountDrafts(id, scope.accountId, scope.installationId)
  const restored = restoreWorkspaceDraft(chat)
  expect(restored).toMatchObject({ text: 'Plan for the original tab', plan: 'true', accountFallback: true })
  expect(sessionStorage.getItem(chat)).toBe('Plan for the original tab')
  expect(localStorage.getItem(backupKey(id))).toBe(backup)

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', originalSession)
  restoreAccountDrafts(id, scope.accountId, scope.installationId)
  expect(readWorkspaceDraft(chat)).toMatchObject({ text: 'Plan for the original tab', plan: 'true' })
})

it('restores a quota-limited edit made after the clock moved backwards', async () => {
  const now = Date.now()
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now + 6 * 60 * 1000)
  saveWorkspaceDraft(chat, '', 'false', { scope })
  vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })

  clock.mockReturnValue(now)
  vi.resetModules()
  const editing = await import('../src/workspace-drafts')
  const id = editing.saveWorkspaceDraft(chat, 'New text after a clock change', 'true', { scope })
  vi.resetModules()
  const returning = await import('../src/workspace-drafts')
  returning.restoreAccountDrafts(id, scope.accountId, scope.installationId)

  expect(returning.readWorkspaceDraft(chat)).toEqual({
    text: 'New text after a clock change',
    plan: 'true',
    accountFallback: true,
  })
})

it.each(['send', 'clear', 'delete'])('scrubs every matching backup on %s and preserves unrelated drafts', (action) => {
  vi.stubGlobal('sessionStorage', storage(true))
  const direct = saveWorkspaceDraft(chat, 'Draft saved when storage filled', 'true', { scope })!
  clearPendingWorkspaceDrafts()
  saveWorkspaceDraft(chat, 'Draft saved in another tab', 'false', { scope })
  if (action === 'delete')
    saveWorkspaceDraft(slug, 'Draft saved before the slug resolved', 'true', { scope })
  saveWorkspaceDraft(otherChat, 'Unrelated conversation', 'false', { scope })
  const opaque = stashAccountDrafts(scope.accountId, scope.installationId)!

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  if (action === 'delete') {
    saveWorkspaceDraft(chat, 'Session copy by ID', 'false', { scope })
    saveWorkspaceDraft(slug, 'Session copy by slug', 'true', { scope })
    forgetConversationDrafts(scope.installationId, 'chat-id', 'chat-slug')
    for (const key of [chat, slug])
      expect(readWorkspaceDraft(key)).toStrictEqual({ text: null, plan: null })
  }
  else {
    saveWorkspaceDraft(chat, '', action === 'send' ? 'true' : 'false', { scope, sent: action === 'send' })
  }

  expect(localStorage.getItem(backupKey(direct))).toBeNull()
  const { entries } = JSON.parse(localStorage.getItem(backupKey(opaque))!)
  expect(entries).toEqual([[otherChat, expect.objectContaining({ text: 'Unrelated conversation', plan: 'false' })]])
})
