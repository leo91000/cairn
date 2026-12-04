import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  activeWorkingDraftId,
  clearPendingWorkspaceDrafts,
  forgetAccountDrafts,
  forgetConversationDrafts,
  forgetRevokedAccountDrafts,
  listenForDraftCleanup,
  migrateWorkspaceDraft,
  onDraftCleanup,
  readWorkspaceDraft,
  restoreAccountDrafts,
  saveWorkspaceDraft,
  stashAccountDrafts,
  workspaceDraftKey,
} from '../src/workspace-drafts'

const scope = { accountId: 'member', installationId: 'installation' }
const provisional = workspaceDraftKey(scope, undefined, 'main', '')
const authorized = workspaceDraftKey(scope, undefined, 'research', '')
const chat = workspaceDraftKey(scope, 'chat-id', '', '')
const slug = workspaceDraftKey(scope, 'chat-slug', '', '')
const otherChat = workspaceDraftKey(scope, 'chat-id-other', '', '')
const backupKey = (id: string) => `cairn-account-drafts:account:member:-:installation:${id}`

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

it('restores a quota-limited draft to the departing account and scrubs its session and backups on sign-out', () => {
  const owner = { ...scope, accountId: 'owner' }
  const ownerKey = workspaceDraftKey(owner, 'chat-id', '', '')
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(ownerKey, 'Owner’s private draft', 'true', { scope: owner })
  const workingId = activeWorkingDraftId()
  const snapshot = stashAccountDrafts(owner.accountId, owner.installationId)
  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())

  restoreAccountDrafts(snapshot, workingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  restoreAccountDrafts(undefined, workingId, owner)
  expect(sessionStorage.getItem(ownerKey)).toBe('Owner’s private draft')
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  saveWorkspaceDraft(chat, 'Member’s own draft', 'false', { scope })

  forgetAccountDrafts(owner.accountId)
  expect(sessionStorage.getItem(ownerKey)).toBeNull()
  expect(localStorage.length).toBe(0)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Member’s own draft', plan: 'false' })
})

it.each([false, true])('restores Account text and Plan in a new tab when original session quota is full: %j', (full) => {
  vi.stubGlobal('sessionStorage', storage(full))
  saveWorkspaceDraft(chat, 'Plan for the original tab', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!
  expect(id).toBeDefined()
  expect(stashAccountDrafts(scope.accountId, scope.installationId)).not.toBe(id)

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Plan for the original tab', plan: 'true' })
  expect(sessionStorage.getItem(chat)).toBe('Plan for the original tab')
})

it('preserves the original immutable snapshot when a second quota-limited tab edits and clears its copy', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Owner’s original Plan', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!
  const original = localStorage.getItem(backupKey(id))

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(id, undefined, scope)
  saveWorkspaceDraft(chat, 'Second tab edits', 'false', { scope })
  const secondWorkingId = activeWorkingDraftId()
  expect(secondWorkingId).toBeDefined()
  expect(secondWorkingId).not.toBe(id)
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, secondWorkingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Second tab edits', plan: 'false' })

  saveWorkspaceDraft(chat, '', 'false', { scope })
  expect(activeWorkingDraftId()).toBeUndefined()
  expect(localStorage.getItem(backupKey(id))).toBe(original)
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(id, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Owner’s original Plan', plan: 'true' })
})

it('scrubs conversation UUID and slug across accounts and notifies other tabs', () => {
  let receiver: (event: { data: unknown }) => void = () => {}
  const broadcast = vi.fn()

  class DraftBroadcast {
    constructor() {
      receiver = event => this.onmessage?.(event)
    }

    onmessage?: (event: { data: unknown }) => void

    postMessage(data: unknown) {
      broadcast(data)
    }
  }

  vi.stubGlobal('BroadcastChannel', DraftBroadcast)
  listenForDraftCleanup()
  const listener = vi.fn()
  const unsubscribe = onDraftCleanup(listener)
  const owner = { ...scope, accountId: 'owner' }
  const ownerSlug = workspaceDraftKey(owner, 'chat-slug', '', '')
  const firstTab = storage()
  vi.stubGlobal('sessionStorage', firstTab)
  saveWorkspaceDraft(chat, 'First tab UUID', 'true', { scope })
  saveWorkspaceDraft(ownerSlug, 'First tab slug in another account scope', 'false', { scope: owner })
  saveWorkspaceDraft(otherChat, 'Unrelated conversation', 'false', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!

  vi.stubGlobal('sessionStorage', storage())
  forgetConversationDrafts(scope.installationId, 'chat-id', 'chat-slug')
  const [deletion] = broadcast.mock.calls[0]!
  expect(deletion).toEqual({ deleted: { installationId: 'installation', ids: ['chat-id', 'chat-slug'] } })

  listener.mockClear()
  vi.stubGlobal('sessionStorage', firstTab)
  receiver({ data: deletion })
  expect(listener).toHaveBeenCalledOnce()
  expect(listener.mock.calls[0]![0](chat)).toBe(true)
  for (const key of [chat, slug, ownerSlug])
    expect(readWorkspaceDraft(key)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(otherChat).text).toBe('Unrelated conversation')
  expect(JSON.parse(localStorage.getItem(backupKey(id))!).entries).toEqual([[otherChat, expect.objectContaining({ text: 'Unrelated conversation' })]])
  unsubscribe()
})

it('keeps a quota-limited edit newer than the existing draft after the clock moves backwards', () => {
  const now = Date.now()
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now + 600000)
  saveWorkspaceDraft(chat, '', 'false', { scope })
  vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })

  clock.mockReturnValue(now)
  clearPendingWorkspaceDrafts()
  saveWorkspaceDraft(chat, 'Edited after clock change', 'true', { scope })
  const workingId = activeWorkingDraftId()
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, workingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Edited after clock change', plan: 'true' })
})

it('moves a recovered provisional draft to the authorized key even at quota', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(provisional, 'Plan before access loads', 'true', { scope })
  const snapshot = stashAccountDrafts(scope.accountId, scope.installationId)
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(snapshot, undefined, scope)
  migrateWorkspaceDraft(provisional, authorized, scope)

  const workingId = activeWorkingDraftId()
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, workingId, scope)
  expect(readWorkspaceDraft(provisional)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(authorized)).toEqual({ text: 'Plan before access loads', plan: 'true' })
})

it('drops the working fallback when the draft is sent but keeps Plan in its session', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Draft to send', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, activeWorkingDraftId(), scope)
  saveWorkspaceDraft(chat, '', 'true', { scope, sent: true })
  expect(activeWorkingDraftId()).toBeUndefined()
  expect(stashAccountDrafts(scope.accountId, scope.installationId)).toBeUndefined()
  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'true' })
})

it('keeps Plan after clearing the text while session storage is full', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Plan first', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(id, undefined, scope)
  saveWorkspaceDraft(chat, '', 'true', { scope })
  const workingId = activeWorkingDraftId()
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, workingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'true' })
})

it('keeps eleven outstanding Account snapshots without shadowing the original', () => {
  for (let index = 0; index < 12; index++) {
    saveWorkspaceDraft(chat, `Draft ${index}`, 'true', { scope })
    const id = stashAccountDrafts(scope.accountId, scope.installationId)!
    expect(id).toBeDefined()
  }

  expect(localStorage.length).toBe(12)
})

it('expires snapshots after seven days', () => {
  const now = Date.now()
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now)
  saveWorkspaceDraft(chat, 'Old draft', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)
  clock.mockReturnValue(now + 7 * 86400000)

  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  expect(localStorage.length).toBe(0)
})

it('evicts the oldest snapshot on quota and retains snapshots on other errors', () => {
  const now = Date.now()
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now)
  const write = localStorage.setItem.bind(localStorage)
  saveWorkspaceDraft(chat, 'First draft', 'true', { scope })
  const first = stashAccountDrafts(scope.accountId, scope.installationId)!
  clock.mockReturnValue(now + 10)
  saveWorkspaceDraft(chat, 'Second draft', 'true', { scope })
  const second = stashAccountDrafts(scope.accountId, scope.installationId)!
  const setItem = vi.spyOn(localStorage, 'setItem').mockImplementation((key, value) => {
    if (localStorage.length >= 2)
      throw new DOMException('Storage full', 'QuotaExceededError')
    write(key, value)
  })

  clock.mockReturnValue(now + 20)
  saveWorkspaceDraft(chat, 'Third draft', 'true', { scope })
  const third = stashAccountDrafts(scope.accountId, scope.installationId)!
  expect(localStorage.getItem(backupKey(first))).toBeNull()
  expect(localStorage.getItem(backupKey(second))).not.toBeNull()
  expect(localStorage.getItem(backupKey(third))).not.toBeNull()

  setItem.mockImplementation(() => {
    throw new DOMException('Storage denied', 'SecurityError')
  })
  expect(stashAccountDrafts(scope.accountId, scope.installationId)).toBeUndefined()
  expect(localStorage.length).toBe(2)
})

it('scrubs old-generation copies on a subdomain after sign-out on the Beacon origin', () => {
  const owner = { ...scope, accountId: 'owner' }
  const ownerKey = workspaceDraftKey(owner, 'chat-id', '', '')
  saveWorkspaceDraft(ownerKey, 'Draft from the signed-out account', 'true', { scope: owner })
  stashAccountDrafts(owner.accountId, owner.installationId)
  saveWorkspaceDraft(chat, 'Other account’s draft', 'false', { scope })
  vi.stubGlobal('document', { cookie: 'cairn_draft_generation_owner=12345678-1234-1234-1234-123456789abc' })

  forgetRevokedAccountDrafts()
  expect(localStorage.length).toBe(0)
  expect(readWorkspaceDraft(ownerKey)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Other account’s draft', plan: 'false' })
  saveWorkspaceDraft(ownerKey, 'An edit from the stale session', 'true', { scope: owner })
  expect(readWorkspaceDraft(ownerKey).text).toBeNull()
})

it('keeps edits in memory when both storage areas are full', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage(true))
  saveWorkspaceDraft(chat, 'Still in the composer', 'true', { scope })
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Still in the composer', plan: 'true' })
  expect(stashAccountDrafts(scope.accountId, scope.installationId)).toBeUndefined()
})
