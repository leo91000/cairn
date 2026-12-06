import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  endUnauthenticatedBeaconSession,
  finishAccountSignOut,
  logoutAccount,
  state,
} from '../src/api'
import { captureLegacyDraft, restoreLegacyDraft, takeLegacyDraft } from '../src/legacy-draft-location'
import {
  activeAccountDraftReturnId,
  activeWorkingDraftId,
  clearPendingWorkspaceDrafts,
  forgetAccountDrafts,
  forgetConversationDrafts,
  listenForDraftCleanup,
  migrateWorkspaceDraft,
  onDraftCleanup,
  prepareWorkspaceDraftSend,
  readWorkspaceDraft,
  reconcileConversationDraft,
  reconcileMissingConversationDrafts,
  reconcileWorkspaceDrafts,
  rememberDraftAccount,
  restoreAccountDrafts,
  rotateDraftGeneration,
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

it.each([false, true])('scrubs Account snapshots, working drafts and legacy handoffs when the session ends (logout request: %s)', async (requestLogout) => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Working draft', 'false', { scope })
  const snapshot = stashAccountDrafts(scope.accountId, scope.installationId)
  expect(snapshot).toBeDefined()
  vi.stubGlobal('sessionStorage', storage())

  const path = '/chats/chat-id'
  vi.stubGlobal('window', {
    location: new URL(`https://cairn.test${path}?draft=Incoming`),
    history: { state: null, replaceState: vi.fn() },
    removeEventListener: vi.fn(),
  })
  vi.stubGlobal('document', { cookie: '', removeEventListener: vi.fn() })
  captureLegacyDraft()
  sessionStorage.setItem(chat, 'Session draft')
  sessionStorage.setItem('cairn-chat-draft:installation:chat-id', 'Legacy composer draft')
  sessionStorage.setItem('cairn-legacy-draft-handoff', JSON.stringify({ accountId: scope.accountId }))
  localStorage.setItem('cairn-legacy-draft-handoff:pending', JSON.stringify({ accountId: scope.accountId }))
  localStorage.setItem('cairn-legacy-draft-handoff:other', JSON.stringify({ accountId: 'other' }))
  localStorage.setItem('cairn-draft-transfer:account:member:-:installation:pending', '{}')
  Object.assign(state, { accountId: scope.accountId, csrf: 'fixture', authenticated: true })
  const fetch = vi.fn().mockResolvedValue(new Response(null, { status: 204 }))
  vi.stubGlobal('fetch', fetch)
  try {
    if (requestLogout)
      await logoutAccount()
    else
      finishAccountSignOut()

    expect(fetch).toHaveBeenCalledTimes(Number(requestLogout))
    expect(state.authenticated).toBe(false)
    expect(state.csrf).toBe('')
    expect(sessionStorage.length).toBe(0)
    expect(takeLegacyDraft(path)).toBeUndefined()
    expect(localStorage.getItem('cairn-draft-generation:member')).toMatch(/^\d+$/)
    expect(localStorage.getItem('cairn-legacy-draft-handoff:other')).not.toBeNull()
    expect(localStorage.length).toBe(2)
    restoreAccountDrafts(snapshot, undefined, scope)
    expect(readWorkspaceDraft(workspaceDraftKey(scope, 'chat-id', '', '')).text).toBeNull()
  }
  finally {
    state.accountId = ''
  }
})

it('cleans up a revoked browser after reload and keeps its newly captured sign-in draft', () => {
  const path = '/installations/installation/chats'
  vi.stubGlobal('window', {
    location: new URL(`https://cairn.test${path}?draft=Fresh`),
    history: { state: null, replaceState: vi.fn() },
  })
  vi.stubGlobal('document', { cookie: '' })
  captureLegacyDraft()
  rememberDraftAccount(scope.accountId)
  saveWorkspaceDraft(chat, 'Account session draft', 'true', { scope })
  const snapshot = stashAccountDrafts(scope.accountId, scope.installationId)!
  sessionStorage.setItem('cairn-chat-draft:installation:other-chat', 'Pre-upgrade draft')
  const oldSnapshot = `cairn-account-drafts:${crypto.randomUUID()}`
  const oldMailbox = `cairn-draft-transfer:${crypto.randomUUID()}`
  localStorage.setItem(oldSnapshot, JSON.stringify({ accountId: scope.accountId, entries: [] }))
  localStorage.setItem(oldMailbox, JSON.stringify({ accountId: scope.accountId, drafts: {} }))
  localStorage.setItem('cairn-legacy-draft-handoff:pending', JSON.stringify({ accountId: scope.accountId }))

  clearPendingWorkspaceDrafts()
  expect(state.accountId).toBe('')
  endUnauthenticatedBeaconSession({ preserveLegacyArrival: true })

  expect(sessionStorage.length).toBe(1)
  expect(sessionStorage.key(0)).toMatch(/^cairn-legacy-draft-handoff:/)
  expect(localStorage.getItem(backupKey(snapshot))).toBeNull()
  expect(localStorage.getItem(oldSnapshot)).toBeNull()
  expect(localStorage.getItem(oldMailbox)).toBeNull()
  expect(localStorage.getItem('cairn-legacy-draft-handoff:pending')).toBeNull()
  expect(localStorage.getItem('cairn-draft-generation:member')).toMatch(/^\d+$/)
  restoreLegacyDraft(scope.accountId)
  expect(takeLegacyDraft(path)).toBe('Fresh')
  expect(sessionStorage.length).toBe(0)
  restoreAccountDrafts(snapshot, undefined, scope)
  expect(readWorkspaceDraft(workspaceDraftKey(scope, 'chat-id', '', '')).text).toBeNull()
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

it('preserves the original immutable snapshot when a second quota-limited tab edits its copy', () => {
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

it('uses session storage for Plan after sending and replaces the text snapshot', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Draft to send', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)!
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, activeWorkingDraftId(), scope)
  saveWorkspaceDraft(chat, '', 'true', { scope, sent: true })
  expect(activeWorkingDraftId()).toBeUndefined()
  expect(stashAccountDrafts(scope.accountId, scope.installationId)).toBeDefined()
  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'true' })
  expect(localStorage.getItem(backupKey(id))).toBeNull()
})

it.each([false, true])('consumes only the submitted snapshot text after switching conversations (edited: %s)', (edited) => {
  saveWorkspaceDraft(chat, 'Original Account draft', 'false', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, undefined, scope)
  const submitted = edited ? 'Second tab edit' : 'Original Account draft'
  if (edited)
    saveWorkspaceDraft(chat, submitted, 'false', { scope })
  const acceptSend = prepareWorkspaceDraftSend(scope, chat, { text: submitted, plan: false }, 'chat-id')
  saveWorkspaceDraft(otherChat, 'Draft in the newly opened conversation', 'false', { scope })
  acceptSend()

  expect(readWorkspaceDraft(chat).text).toBe('')
  expect(readWorkspaceDraft(otherChat).text).toBe('Draft in the newly opened conversation')
  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, undefined, scope)
  expect(readWorkspaceDraft(chat).text).toBe(edited ? 'Original Account draft' : null)
})

it.each([null, 'false'])('only consumes the sent Plan revision of identical Account text (original Plan: %j)', (originalPlan) => {
  const text = 'Same words with two Plan choices'
  saveWorkspaceDraft(chat, text, originalPlan, { scope })
  const ordinary = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })!
  expect(sessionStorage.getItem(chat.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:'))).toContain(ordinary)

  saveWorkspaceDraft(chat, text, 'true', { scope })
  expect(sessionStorage.getItem(chat.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:'))).toContain(ordinary)
  const plan = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })!
  prepareWorkspaceDraftSend(scope, chat, { text, plan: true }, 'chat-id')()
  expect(localStorage.getItem(backupKey(plan))).toBeNull()

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(ordinary, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text, plan: originalPlan })
})

it('invalidates an Account return snapshot when the submitted text and Plan match after two toggles', () => {
  const text = 'Same words after toggling Plan twice'
  saveWorkspaceDraft(chat, text, 'false', { scope })
  const snapshot = stashAccountDrafts(scope.accountId, scope.installationId)!

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(snapshot, undefined, scope)
  saveWorkspaceDraft(chat, text, 'true', { scope })
  saveWorkspaceDraft(chat, text, 'false', { scope })
  prepareWorkspaceDraftSend(scope, chat, { text, plan: false }, 'chat-id')()

  expect(localStorage.getItem(backupKey(snapshot))).toBeNull()
  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(snapshot, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
})

it('consumes a quota-limited draft from the working record shared by browser history entries', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Draft before visiting Account', 'false', { scope })
  const workspaceEntry = activeWorkingDraftId()
  const accountEntry = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })
  expect(accountEntry).toBeDefined()

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, workspaceEntry, scope)
  expect(readWorkspaceDraft(chat).text).toBe('Draft before visiting Account')
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(accountEntry, workspaceEntry, scope)
  expect(activeWorkingDraftId()).toBe(workspaceEntry)
  prepareWorkspaceDraftSend(scope, chat, { text: 'Draft before visiting Account', plan: false }, 'chat-id')()

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(accountEntry, workspaceEntry, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
})

it.each([chat, provisional])('invalidates only its linked Account snapshots when a delayed Send succeeds: %s', (origin) => {
  const now = Date.now()
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now)
  saveWorkspaceDraft(chat, 'Draft under the UUID', 'true', { scope })
  saveWorkspaceDraft(slug, 'Draft under the slug', 'false', { scope })
  saveWorkspaceDraft(provisional, 'Draft before creating a conversation', 'false', { scope })
  saveWorkspaceDraft(otherChat, 'Unrelated conversation', 'false', { scope })
  const first = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })
  const second = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })

  const sendingTab = sessionStorage
  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  saveWorkspaceDraft(chat, 'Distinct draft in the other tab', 'false', { scope })
  const otherTab = stashAccountDrafts(scope.accountId, scope.installationId)
  vi.stubGlobal('sessionStorage', sendingTab)

  const draft = readWorkspaceDraft(origin)
  const acceptSend = prepareWorkspaceDraftSend(scope, origin, { text: draft.text!, plan: draft.plan === 'true' }, 'chat-id', 'chat-slug')
  saveWorkspaceDraft(otherChat, 'Draft in the newly opened conversation', 'false', { scope })
  clock.mockReturnValue(now + 100)
  const future = stashAccountDrafts(scope.accountId, scope.installationId)
  clock.mockReturnValue(now + 50)
  acceptSend()

  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'true' })
  expect(readWorkspaceDraft(slug)).toEqual({ text: '', plan: 'false' })
  if (origin === provisional)
    expect(readWorkspaceDraft(provisional)).toEqual({ text: '', plan: 'false' })
  expect(readWorkspaceDraft(otherChat).text).toBe('Draft in the newly opened conversation')

  for (const id of [first, second]) {
    clearPendingWorkspaceDrafts()
    vi.stubGlobal('sessionStorage', storage())
    restoreAccountDrafts(id, undefined, scope)
    expect(readWorkspaceDraft(chat).text).toBeNull()
    expect(readWorkspaceDraft(slug).text).toBeNull()
    expect(readWorkspaceDraft(provisional).text).toBe(origin === provisional ? null : 'Draft before creating a conversation')
    expect(readWorkspaceDraft(otherChat).text).toBe('Unrelated conversation')
  }

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(future, undefined, scope)
  expect(readWorkspaceDraft(chat).text).toBe('Draft under the UUID')

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(otherTab, undefined, scope)
  expect(readWorkspaceDraft(chat).text).toBe('Distinct draft in the other tab')
})

it.each([false, true])('links a departing workspace to its Account snapshot before browser Back: quota full %s', (full) => {
  vi.stubGlobal('sessionStorage', storage(full))
  saveWorkspaceDraft(chat, 'Draft before visiting Account', 'false', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })
  expect(id).toBeDefined()

  // Browser Back returns without passing the Account snapshot ID to restore.
  const workingId = activeWorkingDraftId()
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, workingId, scope)
  expect(readWorkspaceDraft(chat).text).toBe('Draft before visiting Account')
  saveWorkspaceDraft(chat, '', 'false', { scope })

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
})

it.each(['', '  '])('scrubs text from the Account link and keeps Plan after a clear %j', (clear) => {
  saveWorkspaceDraft(slug, 'Plan before opening Account', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)
  restoreAccountDrafts(id, undefined, scope)
  reconcileConversationDraft(slug, chat, scope)
  saveWorkspaceDraft(chat, clear, 'true', { scope })

  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(id, undefined, scope)
  reconcileConversationDraft(slug, chat, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'true' })
})

it('never restores a quota-limited Account snapshot after explicitly clearing text and Plan', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Plan before opening Account', 'true', { scope })
  saveWorkspaceDraft(otherChat, 'Unrelated draft', 'true', { scope })
  const id = stashAccountDrafts(scope.accountId, scope.installationId)

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(id, undefined, scope)
  const workingId = activeWorkingDraftId()
  saveWorkspaceDraft(chat, '', 'true', { scope })
  saveWorkspaceDraft(chat, '', 'false', { scope })

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(id, workingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(otherChat)).toEqual({ text: 'Unrelated draft', plan: 'true' })
})

it('clears only recovered snapshots and follows their original keys through slug resolution', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(slug, 'Before resolution', 'true', { scope })
  const recovered = stashAccountDrafts(scope.accountId, scope.installationId)!
  const independent = stashAccountDrafts(scope.accountId, scope.installationId)!

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(recovered, undefined, scope)
  reconcileConversationDraft(slug, chat, scope)
  saveWorkspaceDraft(chat, '', 'false', { scope })
  expect(localStorage.getItem(backupKey(recovered))).toBeNull()
  expect(localStorage.getItem(backupKey(independent))).not.toBeNull()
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

  reconcileWorkspaceDrafts()
  expect(localStorage.length).toBe(0)
  expect(readWorkspaceDraft(ownerKey)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Other account’s draft', plan: 'false' })
  saveWorkspaceDraft(ownerKey, 'An edit from the stale session', 'true', { scope: owner })
  expect(readWorkspaceDraft(ownerKey).text).toBeNull()
})

it('adopts merge-base text and Plan once and removes all legacy drafts on sign-out', () => {
  const legacy = 'cairn-chat-draft:installation:chat-id'
  const unrelated = 'cairn-chat-draft:other-installation:new:main:'
  sessionStorage.setItem(legacy, 'Plan from the merge base')
  sessionStorage.setItem(`${legacy}:plan`, 'true')
  sessionStorage.setItem(`${unrelated}:plan`, 'true')

  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Plan from the merge base', plan: 'true' })
  expect(sessionStorage.getItem(chat)).toBe('Plan from the merge base')
  expect(sessionStorage.getItem(legacy)).toBeNull()
  expect(sessionStorage.getItem(`${legacy}:plan`)).toBeNull()
  forgetAccountDrafts(scope.accountId)
  expect(sessionStorage.length).toBe(0)
})

it('purges path-based drafts with old or absent generations after a tab missed sign-out', () => {
  const awayTab = sessionStorage
  const legacy = 'cairn-chat-draft:installation:chat-id'
  awayTab.setItem(legacy, 'Unclaimed merge-base draft')
  saveWorkspaceDraft(chat, 'Draft before sign-out', 'true', { scope })

  vi.stubGlobal('sessionStorage', storage())
  rotateDraftGeneration(scope.accountId)
  forgetAccountDrafts(scope.accountId)
  const next = workspaceDraftKey(scope, 'chat-id', '', '')
  expect(next).not.toBe(chat)

  vi.stubGlobal('sessionStorage', awayTab)
  expect(readWorkspaceDraft(chat).text).toBeNull()
  expect(readWorkspaceDraft(next).text).toBeNull()
  expect(awayTab.length).toBe(0)
  saveWorkspaceDraft(next, 'Next signed-in session', 'false', { scope })
  expect(readWorkspaceDraft(next).text).toBe('Next signed-in session')
  const now = Date.now()
  vi.spyOn(Date, 'now').mockReturnValue(now - 600000)
  rotateDraftGeneration(scope.accountId)
  expect(Number(workspaceDraftKey(scope, 'chat-id', '', '').split(':')[3])).toBeGreaterThan(Number(next.split(':')[3]))
})

it('reconciles persisted permanent deletion after a tab was away, then expires the marker', () => {
  const now = Date.now()
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now)
  const awayTab = sessionStorage
  const legacy = 'cairn-chat-draft:installation:chat-slug'
  awayTab.setItem(legacy, 'Unclaimed slug draft')
  saveWorkspaceDraft(chat, 'UUID draft', 'true', { scope })
  saveWorkspaceDraft(slug, 'Slug draft', 'false', { scope })
  saveWorkspaceDraft(otherChat, 'Different chat', 'false', { scope })

  vi.stubGlobal('sessionStorage', storage())
  forgetConversationDrafts(scope.installationId, 'chat-id', 'chat-slug')
  vi.stubGlobal('sessionStorage', awayTab)
  reconcileWorkspaceDrafts()
  for (const key of [chat, slug, legacy]) {
    expect(awayTab.getItem(key)).toBeNull()
    expect(awayTab.getItem(`${key}:plan`)).toBeNull()
  }

  expect(readWorkspaceDraft(otherChat).text).toBe('Different chat')
  clock.mockReturnValue(now + 7 * 86400000)
  reconcileWorkspaceDrafts()
  expect(localStorage.length).toBe(0)
})

it('reconciles slug drafts into the canonical UUID by timestamp and retires the alias', () => {
  saveWorkspaceDraft(slug, 'Draft while resolving', 'true', { scope })
  reconcileConversationDraft(slug, chat, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Draft while resolving', plan: 'true' })
  expect(readWorkspaceDraft(slug).text).toBeNull()

  saveWorkspaceDraft(slug, 'Stale slug draft', 'true', { scope })
  saveWorkspaceDraft(chat, 'Newer UUID draft', 'false', { scope })
  reconcileConversationDraft(slug, chat, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Newer UUID draft', plan: 'false' })
  expect(readWorkspaceDraft(slug)).toEqual({ text: null, plan: null })

  saveWorkspaceDraft(slug, 'Newer slug draft', 'true', { scope })
  reconcileConversationDraft(slug, chat, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Newer slug draft', plan: 'true' })
  expect(readWorkspaceDraft(slug).text).toBeNull()
})

it('keeps edits in memory when both storage areas are full', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage(true))
  saveWorkspaceDraft(chat, 'Still in the composer', 'true', { scope })
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Still in the composer', plan: 'true' })
  expect(stashAccountDrafts(scope.accountId, scope.installationId)).toBeUndefined()
})

it('clears sent text after an in-flight edit is undone', () => {
  const text = 'Submitted words'
  saveWorkspaceDraft(chat, text, 'false', { scope })
  const acceptSend = prepareWorkspaceDraftSend(scope, chat, { text, plan: false }, 'chat-id')
  saveWorkspaceDraft(chat, `${text}x`, 'false', { scope })
  saveWorkspaceDraft(chat, text, 'false', { scope })
  acceptSend()

  clearPendingWorkspaceDrafts()
  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'false' })
})

it('retains the empty Plan draft in the quota fallback after sending', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const text = 'Submitted Plan'
  saveWorkspaceDraft(chat, text, 'true', { scope })
  prepareWorkspaceDraftSend(scope, chat, { text, plan: true }, 'chat-id')()
  const id = activeWorkingDraftId()
  expect(id).toBeDefined()

  clearPendingWorkspaceDrafts()
  expect(restoreAccountDrafts(undefined, id, scope)).toBe(true)
  expect(readWorkspaceDraft(chat)).toEqual({ text: '', plan: 'true' })
})

it.each([false, true])('accepts a submission after an upload-time edit is undone (existing conversation: %s)', (existing) => {
  const key = existing ? chat : provisional
  const text = 'Plan before attaching a file'
  saveWorkspaceDraft(key, text, 'true', { scope })
  const snapshot = stashAccountDrafts(scope.accountId, scope.installationId)
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(snapshot, undefined, scope)

  const acceptSend = prepareWorkspaceDraftSend(scope, key, { text, plan: true }, existing ? 'chat-id' : undefined)
  saveWorkspaceDraft(key, 'Edit while uploading', 'true', { scope })
  saveWorkspaceDraft(key, text, 'true', { scope })
  acceptSend()

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(snapshot, undefined, scope)
  expect(readWorkspaceDraft(key)).toEqual({ text: '', plan: 'true' })
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(snapshot, undefined, scope)
  expect(readWorkspaceDraft(key).text).toBeNull()
})

it.each(['deletion', 'sign-out'])('makes room for a %s marker using the oldest Cairn caches first', (kind) => {
  const oldest = crypto.randomUUID()
  const newer = crypto.randomUUID()
  const oldBatch = backupKey(oldest)
  const newBatch = backupKey(newer)
  const oldTombstone = 'cairn-draft-deleted:installation:older'
  const newTombstone = 'cairn-draft-deleted:installation:newer'
  for (const [key, offset] of [[oldBatch, 1000], [newBatch, 2000]] as const)
    localStorage.setItem(key, JSON.stringify({ expiresAt: Date.now() + offset, entries: [[otherChat, { text: 'cached' }]] }))
  for (const [key, offset] of [[oldTombstone, 1000], [newTombstone, 2000]] as const)
    localStorage.setItem(key, JSON.stringify({ installationId: 'installation', ids: [key], expiresAt: Date.now() + offset }))
  localStorage.setItem('external-data', 'untouched')
  const set = localStorage.setItem.bind(localStorage)
  vi.spyOn(localStorage, 'setItem').mockImplementation((key, value) => {
    if ([oldBatch, newBatch, oldTombstone].some(key => localStorage.getItem(key) !== null))
      throw new DOMException('Storage full', 'QuotaExceededError')
    set(key, value)
  })

  if (kind === 'deletion') {
    forgetConversationDrafts(scope.installationId, 'chat-id', 'chat-slug')
    expect(JSON.parse(localStorage.getItem('cairn-draft-deleted:installation:chat-id')!).ids).toEqual(['chat-id', 'chat-slug'])
  }
  else {
    rotateDraftGeneration(scope.accountId)
    expect(localStorage.getItem('cairn-draft-generation:member')).toMatch(/^\d+$/)
  }

  expect(localStorage.getItem(oldBatch)).toBeNull()
  expect(localStorage.getItem(newBatch)).toBeNull()
  expect(localStorage.getItem(oldTombstone)).toBeNull()
  expect(localStorage.getItem(newTombstone)).not.toBeNull()
  expect(localStorage.getItem('external-data')).toBe('untouched')
})

it('reconciles UUID and slug drafts against confirmed absence even when external storage takes the quota', async () => {
  const trashed = workspaceDraftKey(scope, 'trashed-chat', '', '')
  const otherInstallation = workspaceDraftKey({ ...scope, installationId: 'elsewhere' }, 'chat-id', '', '')
  for (const key of [chat, slug, otherChat, trashed, provisional, otherInstallation])
    saveWorkspaceDraft(key, key, 'true', { scope: key === otherInstallation ? { ...scope, installationId: 'elsewhere' } : scope })
  const legacy = 'cairn-chat-draft:installation:legacy-slug'
  sessionStorage.setItem(legacy, 'legacy text')

  localStorage.setItem('external-data', 'untouched')
  vi.spyOn(localStorage, 'setItem').mockImplementation(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })
  const awayTab = sessionStorage
  vi.stubGlobal('sessionStorage', storage())
  forgetConversationDrafts(scope.installationId, 'chat-id', 'chat-slug')
  vi.stubGlobal('sessionStorage', awayTab)
  expect(localStorage.length).toBe(1)
  const confirmed = vi.fn(async (id: string) => ['chat-id', 'chat-slug', 'legacy-slug'].includes(id))
  await reconcileMissingConversationDrafts(scope, [{ id: 'chat-id-other' }], confirmed, new AbortController().signal)

  expect(confirmed.mock.calls.flat().sort()).toEqual(['chat-id', 'chat-slug', 'legacy-slug', 'trashed-chat'])
  for (const key of [chat, slug])
    expect(readWorkspaceDraft(key)).toEqual({ text: null, plan: null })
  expect(sessionStorage.getItem(legacy)).toBeNull()
  for (const key of [otherChat, trashed, provisional, otherInstallation])
    expect(readWorkspaceDraft(key)).toEqual({ text: key, plan: 'true' })
})

it('preserves another tab’s sole working backup when a quota-limited write fails even after eviction', () => {
  const local = new Map<string, string>()
  const limit = 400
  const used = () => [...local.entries()].reduce((sum, [key, value]) => sum + key.length + value.length, 0)
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', {
    get length() { return local.size },
    getItem: (key: string) => local.get(key) ?? null,
    key: (index: number) => [...local.keys()][index] ?? null,
    removeItem: (key: string) => local.delete(key),
    setItem(key: string, value: string) {
      const next = used() - (local.has(key) ? key.length + local.get(key)!.length : 0) + key.length + value.length
      if (next > limit)
        throw new DOMException('Storage full', 'QuotaExceededError')
      local.set(key, value)
    },
  })

  // Tab 1 writes its only saved draft copy into localStorage while sessionStorage is full.
  saveWorkspaceDraft(chat, 'Tab 1 unsent draft', 'true', { scope })
  const tab1WorkingId = activeWorkingDraftId()!
  expect(tab1WorkingId).toBeTruthy()
  const snapshotBeforeTab2 = new Map(local)

  // Tab 2 starts fresh and tries to save a draft larger than the whole localStorage quota.
  clearPendingWorkspaceDrafts()
  saveWorkspaceDraft(otherChat, 'x'.repeat(limit), 'false', { scope })

  // Tab 2's failed write must roll back every evicted unexpired backup so Tab 1 reloads intact.
  expect(local).toEqual(snapshotBeforeTab2)
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, tab1WorkingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Tab 1 unsent draft', plan: 'true' })
})

it('reconciles purged conversation drafts held only in persisted Account snapshots', async () => {
  saveWorkspaceDraft(chat, 'Stashed before remote deletion', 'true', { scope })
  saveWorkspaceDraft(otherChat, 'Still active conversation', 'true', { scope })
  const snapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  expect(snapshotId).toBeTruthy()

  // Simulate a fresh workspace tab with empty sessionStorage and no active working pointer.
  vi.stubGlobal('sessionStorage', storage())
  clearPendingWorkspaceDrafts()

  const confirmed = vi.fn(async (id: string) => id === 'chat-id')
  await reconcileMissingConversationDrafts(scope, [{ id: 'chat-id-other' }], confirmed, new AbortController().signal)

  expect(confirmed).toHaveBeenCalledExactlyOnceWith('chat-id')
  restoreAccountDrafts(snapshotId, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(otherChat)).toEqual({ text: 'Still active conversation', plan: 'true' })
})

it('retires superseded working-batch copies across history forks after Send without touching another tab', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  saveWorkspaceDraft(chat, 'Original draft', 'false', { scope })
  saveWorkspaceDraft(otherChat, 'Keep unrelated draft', 'true', { scope })
  const firstWorkingId = activeWorkingDraftId()!
  expect(firstWorkingId).toBeTruthy()

  // Another tab forks the same batch independently with its own draft for the conversation.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, firstWorkingId, scope)
  saveWorkspaceDraft(chat, 'Independent second-tab draft', 'false', { scope })
  const otherTabWorkingId = activeWorkingDraftId()!
  expect(otherTabWorkingId).not.toBe(firstWorkingId)

  // First tab reloads the original entry, edits the draft (forking a new batch), and sends it.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, firstWorkingId, scope)
  saveWorkspaceDraft(chat, 'Edited draft', 'false', { scope })
  const secondWorkingId = activeWorkingDraftId()!
  expect(secondWorkingId).not.toBe(firstWorkingId)
  const accept = prepareWorkspaceDraftSend(scope, chat, { text: 'Edited draft', plan: false })
  accept()

  // Returning to the older history entry pointing at the original batch must not resurrect the draft.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, firstWorkingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(otherChat)).toEqual({ text: 'Keep unrelated draft', plan: 'true' })

  // The independent second tab's forked draft remains intact.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, otherTabWorkingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Independent second-tab draft', plan: 'false' })
})

it('preserves an original tab’s later in-place edit when a duplicated tab edits and sends under session quota', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  // Original tab writes its initial draft into an owned working batch.
  saveWorkspaceDraft(chat, 'Initial shared draft', 'false', { scope })
  const originalWorkingId = activeWorkingDraftId()!
  expect(originalWorkingId).toBeTruthy()

  const workingBatchKey = `cairn-working-drafts:account:member:-:installation:${originalWorkingId}`
  // Simulate duplicating the tab before the original tab edits further:
  // capture the inherited snapshot that the duplicate saw at attach time.
  const duplicateSeen = localStorage.getItem(workingBatchKey)!
  expect(duplicateSeen).toBeTruthy()

  // Duplicate tab attaches while B1 still holds the initial draft.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  // Now original tab edits B1 in place (stamping a new revision).
  const batchAfterDuplicateAttach = JSON.parse(duplicateSeen)
  const originalUpdated = {
    ...batchAfterDuplicateAttach,
    entries: batchAfterDuplicateAttach.entries.map(([key, draft]: [string, Record<string, unknown>]) =>
      key === chat
        ? [key, {
            ...draft,
            text: 'Original tab unsent edit',
            updatedAt: (Number(draft.updatedAt) || 0) + 10,
            rev: crypto.randomUUID(),
          }]
        : [key, draft]),
  }
  localStorage.setItem(workingBatchKey, JSON.stringify(originalUpdated))

  // Duplicate tab now edits (forking B2) and sends.
  saveWorkspaceDraft(chat, 'Duplicate tab sent edit', 'false', { scope })
  const duplicateWorkingId = activeWorkingDraftId()!
  expect(duplicateWorkingId).not.toBe(originalWorkingId)
  const accept = prepareWorkspaceDraftSend(scope, chat, { text: 'Duplicate tab sent edit', plan: false })
  accept()

  // Reloading the original tab must still recover its unsent edit from B1.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Original tab unsent edit', plan: 'false' })
})

it('preserves the last durably saved session draft when a larger edit fails both session and local quota', () => {
  const sessionData = new Map<string, string>()
  const sessionLimit = 220
  const sessionUsed = () => [...sessionData.entries()].reduce((sum, [key, value]) => sum + key.length + value.length, 0)
  vi.stubGlobal('sessionStorage', {
    get length() { return sessionData.size },
    getItem: (key: string) => sessionData.get(key) ?? null,
    key: (index: number) => [...sessionData.keys()][index] ?? null,
    removeItem: (key: string) => sessionData.delete(key),
    setItem(key: string, value: string) {
      const next = sessionUsed() - (sessionData.has(key) ? key.length + sessionData.get(key)!.length : 0) + key.length + value.length
      if (next > sessionLimit)
        throw new DOMException('Session storage full', 'QuotaExceededError')
      sessionData.set(key, value)
    },
  })
  vi.stubGlobal('localStorage', storage(true))

  saveWorkspaceDraft(chat, 'Short saved draft', 'true', { scope })
  expect(sessionStorage.getItem(chat)).toBe('Short saved draft')

  // Enlarging the draft beyond both sessionStorage and localStorage must keep the
  // unsaved edit in memory without erasing the last durably saved session draft.
  saveWorkspaceDraft(chat, 'x'.repeat(300), 'true', { scope })
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'x'.repeat(300), plan: 'true' })
  expect(sessionStorage.getItem(chat)).toBe('Short saved draft')

  // After a reload (clearing in-memory pendingDrafts), the last saved draft survives.
  clearPendingWorkspaceDrafts()
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Short saved draft', plan: 'true' })
})

it('never persists plugin OAuth callback secrets to localStorage and clears OAuth returns on sign-out and expiry', async () => {
  const {
    pruneBeaconOAuthReturns,
    saveBeaconOAuthReturn,
    takeBeaconOAuthReturn,
  } = await import('../src/beacon-oauth-return')

  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  const pluginId = crypto.randomUUID()
  expect(saveBeaconOAuthReturn(pluginId, '/plugins/oauth/callback?state=s&code=secret-code')).toBe(false)
  expect(local.length).toBe(0)

  const workspaceReturnId = crypto.randomUUID()
  expect(saveBeaconOAuthReturn(workspaceReturnId, '/installations/alpha/chats')).toBe(true)
  expect(local.getItem(`cairn-installation-return:${workspaceReturnId}`)).not.toBeNull()

  const expiredId = crypto.randomUUID()
  local.setItem(`cairn-installation-return:${expiredId}`, JSON.stringify({ destination: '/claim', expiresAt: Date.now() - 1 }))
  pruneBeaconOAuthReturns()
  expect(local.getItem(`cairn-installation-return:${expiredId}`)).toBeNull()
  expect(local.getItem(`cairn-installation-return:${workspaceReturnId}`)).not.toBeNull()

  // Signing out clears remaining persisted OAuth return records.
  finishAccountSignOut(scope.accountId)
  expect(local.getItem(`cairn-installation-return:${workspaceReturnId}`)).toBeNull()
  expect(takeBeaconOAuthReturn(workspaceReturnId)).toBeUndefined()

  // Unauthenticated session revocation clears them too, while a signed-out page load only prunes expired ones.
  const activeId = crypto.randomUUID()
  const staleId = crypto.randomUUID()
  expect(saveBeaconOAuthReturn(activeId, '/installations/alpha/chats')).toBe(true)
  local.setItem(`cairn-installation-return:${staleId}`, JSON.stringify({ destination: '/claim', expiresAt: Date.now() - 1 }))
  endUnauthenticatedBeaconSession({ preserveLegacyArrival: true })
  expect(local.getItem(`cairn-installation-return:${staleId}`)).toBeNull()
  expect(local.getItem(`cairn-installation-return:${activeId}`)).not.toBeNull()

  endUnauthenticatedBeaconSession()
  expect(local.getItem(`cairn-installation-return:${activeId}`)).toBeNull()
})

it('does not let a live original tab resurrect a quota-fallback draft retired by a duplicate tab’s send', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  // Original live tab saves a draft under sessionStorage quota; it persists in localStorage working batch.
  saveWorkspaceDraft(chat, 'Shared draft', 'false', { scope })
  const originalWorkingId = activeWorkingDraftId()!
  expect(originalWorkingId).toBeTruthy()
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Shared draft', plan: 'false' })

  // Duplicate tab (simulated via separate localStorage mutation matching prepareWorkspaceDraftSend's retirement)
  // retires the exact revision from the shared working batch while the original tab stays live.
  const batchKey = `cairn-working-drafts:account:member:-:installation:${originalWorkingId}`
  expect(local.getItem(batchKey)).not.toBeNull()
  local.removeItem(batchKey)

  // The live original tab must not read or stash a stale in-memory copy into an Account snapshot.
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
  expect(stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })).toBeUndefined()
})

it('retires the first draft in a 65-draft quota-fallback batch after a duplicated tab edits and sends it', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage())

  const keys = Array.from({ length: 65 }, (_, index) => workspaceDraftKey(scope, `chat-${index + 1}`, '', ''))
  for (const [index, key] of keys.entries())
    saveWorkspaceDraft(key, `Draft ${index + 1}`, 'false', { scope })

  const originalWorkingId = activeWorkingDraftId()!
  expect(originalWorkingId).toBeTruthy()

  // Duplicate tab attaches to all 65 drafts, edits and sends the first draft (forking the working batch).
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(keys[0]!, 'Draft 1 edited in duplicate', 'false', { scope })
  expect(activeWorkingDraftId()).not.toBe(originalWorkingId)
  const accept = prepareWorkspaceDraftSend(scope, keys[0]!, { text: 'Draft 1 edited in duplicate', plan: false })
  accept()

  // Reloading the original tab must not bring back draft 1, while drafts 2..65 survive.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  expect(readWorkspaceDraft(keys[0]!)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(keys[1]!)).toEqual({ text: 'Draft 2', plan: 'false' })
  expect(readWorkspaceDraft(keys[64]!)).toEqual({ text: 'Draft 65', plan: 'false' })
})

it('reports false when restoreAccountDrafts cannot persist under double quota so the Account snapshot stays retryable', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  saveWorkspaceDraft(chat, 'Account return draft', 'true', { scope })
  const snapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  expect(snapshotId).toBeTruthy()
  const snapshotKey = `cairn-account-drafts:account:member:-:installation:${snapshotId}`
  const snapshotValue = local.getItem(snapshotKey)!
  expect(snapshotValue).toBeTruthy()

  // Simulate returning from Account with sessionStorage full and localStorage unable to fit a working copy.
  clearPendingWorkspaceDrafts()
  const baseSetItem = local.setItem.bind(local)
  let localFull = true
  vi.spyOn(local, 'setItem').mockImplementation((key, value) => {
    if (localFull)
      throw new DOMException('Storage full', 'QuotaExceededError')
    baseSetItem(key, value)
  })

  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Account return draft', plan: 'true' })
  expect(local.getItem(snapshotKey)).toBe(snapshotValue)

  // Reloading once localStorage has room retries from the preserved snapshot ID.
  clearPendingWorkspaceDrafts()
  localFull = false
  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(true)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Account return draft', plan: 'true' })
})

it('retires unchanged sibling-fork copies when sending from the original tab while preserving independent edits', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage())

  const draftA = workspaceDraftKey(scope, 'chat-a', '', '')
  const draftB = workspaceDraftKey(scope, 'chat-b', '', '')
  saveWorkspaceDraft(draftA, 'Draft A', 'false', { scope })
  saveWorkspaceDraft(draftB, 'Draft B', 'false', { scope })
  const originalWorkingId = activeWorkingDraftId()!

  // Duplicate tab 2 edits only B, creating a forked working batch that copies A with the same revision.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftB, 'Draft B edited in tab 2', 'false', { scope })
  const siblingWorkingId = activeWorkingDraftId()!
  expect(siblingWorkingId).not.toBe(originalWorkingId)

  // Duplicate tab 3 independently edits A, giving A a distinct revision.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftA, 'Draft A edited independently in tab 3', 'false', { scope })
  const independentWorkingId = activeWorkingDraftId()!

  // Original tab sends A.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  const accept = prepareWorkspaceDraftSend(scope, draftA, { text: 'Draft A', plan: false })
  accept()

  // Sibling tab 2 must no longer read A or stash A into a new Account snapshot, while keeping B.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, siblingWorkingId, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Draft B edited in tab 2', plan: 'false' })
  const stashedFromSibling = stashAccountDrafts(scope.accountId, scope.installationId)!
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(stashedFromSibling, undefined, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Draft B edited in tab 2', plan: 'false' })

  // Tab 3's independent edit of A remains intact.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, independentWorkingId, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: 'Draft A edited independently in tab 3', plan: 'false' })
})

it('retires the first ancestor across more than 16 successive quota-backed forks of one draft', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage())

  saveWorkspaceDraft(chat, 'Fork 0', 'false', { scope })
  const firstWorkingId = activeWorkingDraftId()!
  let currentWorkingId = firstWorkingId

  for (let step = 1; step <= 18; step++) {
    clearPendingWorkspaceDrafts()
    restoreAccountDrafts(undefined, currentWorkingId, scope)
    saveWorkspaceDraft(chat, `Fork ${step}`, 'false', { scope })
    const nextWorkingId = activeWorkingDraftId()!
    expect(nextWorkingId).not.toBe(currentWorkingId)
    currentWorkingId = nextWorkingId
  }

  const accept = prepareWorkspaceDraftSend(scope, chat, { text: 'Fork 18', plan: false })
  accept()

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, firstWorkingId, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })
})

it('preserves a double-quota recovery snapshot when editing one recovered draft to a shorter value', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  const draftA = workspaceDraftKey(scope, 'chat-a', '', '')
  const draftB = workspaceDraftKey(scope, 'chat-b', '', '')
  saveWorkspaceDraft(draftA, 'Long recovered draft A '.repeat(20), 'false', { scope })
  saveWorkspaceDraft(draftB, 'Recovered draft B', 'true', { scope })
  const snapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  const snapshotKey = backupKey(snapshotId)
  const snapshotValue = local.getItem(snapshotKey)!
  expect(snapshotValue).toBeTruthy()

  // Simulate returning with sessionStorage full and localStorage sized to hold only the existing snapshot.
  clearPendingWorkspaceDrafts()
  const boundedEntries = new Map<string, string>([[snapshotKey, snapshotValue]])
  const limit = snapshotValue.length + 32
  const totalBytes = () => [...boundedEntries.values()].reduce((sum, value) => sum + value.length, 0)
  vi.stubGlobal('localStorage', {
    get length() { return boundedEntries.size },
    getItem: (key: string) => boundedEntries.get(key) ?? null,
    key: (index: number) => [...boundedEntries.keys()][index] ?? null,
    removeItem: (key: string) => boundedEntries.delete(key),
    setItem(key: string, value: string) {
      const next = totalBytes() - (boundedEntries.get(key)?.length ?? 0) + value.length
      if (next > limit)
        throw new DOMException('Storage full', 'QuotaExceededError')
      boundedEntries.set(key, value)
    },
  })

  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  expect(readWorkspaceDraft(draftA).text).toContain('Long recovered draft A')
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Recovered draft B', plan: 'true' })

  // Editing A to a shorter value must not evict the recovery snapshot holding B.
  saveWorkspaceDraft(draftA, 'Short A', 'false', { scope })
  expect(boundedEntries.get(snapshotKey)).toBe(snapshotValue)

  // Reloading still recovers B from the preserved Account snapshot.
  clearPendingWorkspaceDrafts()
  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Recovered draft B', plan: 'true' })
})

it('retires matching sent revisions in a sibling tab’s existing Account snapshot while preserving independent edits', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage())

  const draftA = workspaceDraftKey(scope, 'chat-a', '', '')
  const draftB = workspaceDraftKey(scope, 'chat-b', '', '')
  saveWorkspaceDraft(draftA, 'Draft A', 'false', { scope })
  saveWorkspaceDraft(draftB, 'Draft B', 'false', { scope })
  const originalWorkingId = activeWorkingDraftId()!

  // Duplicate tab edits only B and opens Account, stashing an Account snapshot containing unchanged A.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftB, 'Draft B edited in sibling', 'false', { scope })
  const siblingWorkingId = activeWorkingDraftId()!
  const siblingSnapshotId = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })!

  // A third tab independently edits A and opens Account too.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftA, 'Independent edit of A', 'false', { scope })
  const independentWorkingId = activeWorkingDraftId()!
  const independentSnapshotId = stashAccountDrafts(scope.accountId, scope.installationId, { linkToWorkspace: true })!

  // Original tab sends A.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  const accept = prepareWorkspaceDraftSend(scope, draftA, { text: 'Draft A', plan: false })
  accept()

  // Returning from Account in the sibling tab must not restore sent A, while keeping B.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(siblingSnapshotId, siblingWorkingId, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Draft B edited in sibling', plan: 'false' })

  // Returning from Account in the third tab still restores its independent edit of A.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(independentSnapshotId, independentWorkingId, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: 'Independent edit of A', plan: 'false' })
})

it('keeps lineage for a revision still held by another sibling fork even after the original batch changes', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  const draftA = workspaceDraftKey(scope, 'chat-a', '', '')
  const draftB = workspaceDraftKey(scope, 'chat-b', '', '')
  const draftC = workspaceDraftKey(scope, 'chat-c', '', '')
  saveWorkspaceDraft(draftA, 'Original A', 'false', { scope })
  saveWorkspaceDraft(draftB, 'Original B', 'false', { scope })
  const originalWorkingId = activeWorkingDraftId()!

  // Sibling 1 copies A unchanged by editing only B.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftB, 'Sibling 1 B', 'false', { scope })
  const unchangedSiblingId = activeWorkingDraftId()!

  // Sibling 2 edits A (inheriting original A's revision).
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftA, 'Sibling 2 edited A', 'false', { scope })
  const editedSiblingId = activeWorkingDraftId()!

  // Simulate the live original tab independently editing A in place inside its owned original batch.
  const originalKey = `cairn-working-drafts:account:member:-:installation:${originalWorkingId}`
  const originalBatch = JSON.parse(local.getItem(originalKey)!) as {
    expiresAt: number
    entries: [string, {
      text: string
      plan: string
      updatedAt: number
      rev: string
    }][]
  }
  const originalA = originalBatch.entries.find(([key]) => key === draftA)![1]
  originalA.text = 'Original tab independent A'
  originalA.rev = crypto.randomUUID()
  local.setItem(originalKey, JSON.stringify(originalBatch))

  // Fork Sibling 2 and save another draft C; pruning must still keep original A's revision because Sibling 1 holds it.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, editedSiblingId, scope)
  saveWorkspaceDraft(draftC, 'Draft C', 'false', { scope })

  // Sending A from the newest fork retires Sibling 1's unchanged copy without touching Original tab's independent edit.
  const accept = prepareWorkspaceDraftSend(scope, draftA, { text: 'Sibling 2 edited A', plan: false })
  accept()

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, unchangedSiblingId, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Sibling 1 B', plan: 'false' })

  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: 'Original tab independent A', plan: 'false' })
})

it('omits inherited lineage from a rewritten working batch once every ancestor link is dead', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  const draftA = workspaceDraftKey(scope, 'chat-a', '', '')
  const draftB = workspaceDraftKey(scope, 'chat-b', '', '')
  saveWorkspaceDraft(draftA, 'Original A', 'false', { scope })
  const originalWorkingId = activeWorkingDraftId()!

  // Fork into a second tab and edit A so the fork records an inherited link to the original revision.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(undefined, originalWorkingId, scope)
  saveWorkspaceDraft(draftA, 'Forked A', 'false', { scope })
  const forkedWorkingId = activeWorkingDraftId()!
  const forkedKey = `cairn-working-drafts:account:member:-:installation:${forkedWorkingId}`
  expect(local.getItem(forkedKey)).toContain('"inherited"')

  // Simulate the original tab replacing A in place so no batch holds the ancestor revision anymore.
  const originalKey = `cairn-working-drafts:account:member:-:installation:${originalWorkingId}`
  const originalBatch = JSON.parse(local.getItem(originalKey)!) as {
    expiresAt: number
    entries: [string, {
      text: string
      plan: string
      updatedAt: number
      rev: string
    }][]
  }
  originalBatch.entries[0]![1].text = 'Replaced original A'
  originalBatch.entries[0]![1].rev = crypto.randomUUID()
  local.setItem(originalKey, JSON.stringify(originalBatch))

  // Rewriting the owned forked batch in place by saving another draft must strip the now-empty inherited field completely.
  saveWorkspaceDraft(draftB, 'Draft B', 'false', { scope })
  expect(activeWorkingDraftId()).toBe(forkedWorkingId)
  const rewritten = JSON.parse(local.getItem(forkedKey)!) as { entries: [string, { inherited?: unknown }][] }
  const rewrittenA = rewritten.entries.find(([key]) => key === draftA)?.[1]
  expect(rewrittenA).toBeDefined()
  expect(rewrittenA).not.toHaveProperty('inherited')
})

it('exposes the scoped Account recovery pointer until recovered drafts become durable', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  saveWorkspaceDraft(chat, 'Recovered draft', 'false', { scope })
  const snapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  const otherScope = { accountId: 'member', installationId: 'other-installation' }

  clearPendingWorkspaceDrafts()
  const baseSetItem = local.setItem.bind(local)
  let localFull = true
  vi.spyOn(local, 'setItem').mockImplementation((key, value) => {
    if (localFull)
      throw new DOMException('Storage full', 'QuotaExceededError')
    baseSetItem(key, value)
  })

  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  expect(activeAccountDraftReturnId(scope)).toBe(snapshotId)
  expect(activeAccountDraftReturnId(otherScope)).toBeUndefined()

  // Once the recovered draft is persisted durably, the recovery pointer is cleared.
  localFull = false
  saveWorkspaceDraft(chat, 'Now durable', 'false', { scope })
  expect(activeAccountDraftReturnId(scope)).toBeUndefined()
})

it('does not evict a sole recovery snapshot when deleting an unrelated conversation under quota', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  saveWorkspaceDraft(chat, 'Unrelated draft to protect', 'false', { scope })
  const snapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  const snapshotKey = backupKey(snapshotId)
  const snapshotValue = local.getItem(snapshotKey)!

  clearPendingWorkspaceDrafts()
  const boundedEntries = new Map<string, string>([[snapshotKey, snapshotValue]])
  const limit = snapshotValue.length + 16
  const totalBytes = () => [...boundedEntries.values()].reduce((sum, value) => sum + value.length, 0)
  vi.stubGlobal('localStorage', {
    get length() { return boundedEntries.size },
    getItem: (key: string) => boundedEntries.get(key) ?? null,
    key: (index: number) => [...boundedEntries.keys()][index] ?? null,
    removeItem: (key: string) => boundedEntries.delete(key),
    setItem(key: string, value: string) {
      const next = totalBytes() - (boundedEntries.get(key)?.length ?? 0) + value.length
      if (next > limit)
        throw new DOMException('Storage full', 'QuotaExceededError')
      boundedEntries.set(key, value)
    },
  })

  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Unrelated draft to protect', plan: 'false' })

  // Permanently deleting a different conversation must not evict the sole recovery snapshot for chat.
  forgetConversationDrafts(scope.installationId, 'other-deleted-chat')
  expect(boundedEntries.get(snapshotKey)).toBe(snapshotValue)

  // Reloading still recovers the unrelated draft from its preserved snapshot.
  clearPendingWorkspaceDrafts()
  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Unrelated draft to protect', plan: 'false' })
})

it('retires an unchanged sibling Account snapshot after sending a normal session-backed draft while preserving independent edits', () => {
  const originalSession = storage()
  vi.stubGlobal('sessionStorage', originalSession)
  vi.stubGlobal('localStorage', storage())

  saveWorkspaceDraft(chat, 'Session draft', 'false', { scope })

  // Duplicate tab clones sessionStorage and creates its own Account snapshot without editing the draft.
  const duplicateSession = storage()
  for (let index = 0; index < originalSession.length; index++) {
    const key = originalSession.key(index)!
    duplicateSession.setItem(key, originalSession.getItem(key)!)
  }

  vi.stubGlobal('sessionStorage', duplicateSession)
  const siblingSnapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!

  // A third duplicated tab independently edits the draft and stashes its own Account snapshot.
  const independentSession = storage()
  for (let index = 0; index < originalSession.length; index++) {
    const key = originalSession.key(index)!
    independentSession.setItem(key, originalSession.getItem(key)!)
  }

  vi.stubGlobal('sessionStorage', independentSession)
  saveWorkspaceDraft(chat, 'Independent session edit', 'false', { scope })
  const independentSnapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!

  // Original tab sends its unchanged session-backed draft.
  vi.stubGlobal('sessionStorage', originalSession)
  const accept = prepareWorkspaceDraftSend(scope, chat, { text: 'Session draft', plan: false }, 'chat-id')
  accept()

  // Returning from Account in the sibling tab must not resurrect the sent draft.
  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(siblingSnapshotId, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: null, plan: null })

  // The third tab's independent edit remains intact in its snapshot.
  clearPendingWorkspaceDrafts()
  vi.stubGlobal('sessionStorage', storage())
  restoreAccountDrafts(independentSnapshotId, undefined, scope)
  expect(readWorkspaceDraft(chat)).toEqual({ text: 'Independent session edit', plan: 'false' })
})

it('retires old recovery snapshot text when sending an in-memory edited draft under double quota while preserving sibling drafts', () => {
  vi.stubGlobal('sessionStorage', storage(true))
  const local = storage()
  vi.stubGlobal('localStorage', local)

  const draftA = workspaceDraftKey(scope, 'chat-a', '', '')
  const draftB = workspaceDraftKey(scope, 'chat-b', '', '')
  saveWorkspaceDraft(draftA, 'Old recovered A', 'false', { scope })
  saveWorkspaceDraft(draftB, 'Keep recovered B', 'true', { scope })
  const snapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  const snapshotKey = backupKey(snapshotId)
  const snapshotValue = local.getItem(snapshotKey)!

  // Another tab independently edits A and stashes its own snapshot.
  clearPendingWorkspaceDrafts()
  saveWorkspaceDraft(draftA, 'Independent tab A', 'false', { scope })
  const independentSnapshotId = stashAccountDrafts(scope.accountId, scope.installationId)!
  const independentSnapshotKey = backupKey(independentSnapshotId)
  const independentSnapshotValue = local.getItem(independentSnapshotKey)!

  // Simulate returning under double quota where localStorage only fits the existing snapshots.
  clearPendingWorkspaceDrafts()
  const boundedEntries = new Map<string, string>([
    [snapshotKey, snapshotValue],
    [independentSnapshotKey, independentSnapshotValue],
  ])
  const limit = snapshotValue.length + independentSnapshotValue.length + 16
  const totalBytes = () => [...boundedEntries.values()].reduce((sum, value) => sum + value.length, 0)
  vi.stubGlobal('localStorage', {
    get length() { return boundedEntries.size },
    getItem: (key: string) => boundedEntries.get(key) ?? null,
    key: (index: number) => [...boundedEntries.keys()][index] ?? null,
    removeItem: (key: string) => boundedEntries.delete(key),
    setItem(key: string, value: string) {
      const next = totalBytes() - (boundedEntries.get(key)?.length ?? 0) + value.length
      if (next > limit)
        throw new DOMException('Storage full', 'QuotaExceededError')
      boundedEntries.set(key, value)
    },
  })

  expect(restoreAccountDrafts(snapshotId, undefined, scope)).toBe(false)
  // Edit A in memory only (both storages reject writes), then send the edited A.
  saveWorkspaceDraft(draftA, 'Edited A in memory', 'false', { scope })
  const accept = prepareWorkspaceDraftSend(scope, draftA, { text: 'Edited A in memory', plan: false }, 'chat-a')
  accept()

  // The independent tab's snapshot of A remains untouched by Send.
  expect(boundedEntries.get(independentSnapshotKey)).toBe(independentSnapshotValue)

  // Reloading from the recovery snapshot must keep B and must not resurrect Old recovered A.
  clearPendingWorkspaceDrafts()
  restoreAccountDrafts(snapshotId, undefined, scope)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: null, plan: null })
  expect(readWorkspaceDraft(draftB)).toEqual({ text: 'Keep recovered B', plan: 'true' })

  // Restoring the independent tab's snapshot still yields its independent edit of A.
  clearPendingWorkspaceDrafts()
  const independentLocal = storage()
  independentLocal.setItem(independentSnapshotKey, independentSnapshotValue)
  vi.stubGlobal('localStorage', independentLocal)
  vi.stubGlobal('sessionStorage', storage())
  expect(restoreAccountDrafts(independentSnapshotId, undefined, scope)).toBe(true)
  expect(readWorkspaceDraft(draftA)).toEqual({ text: 'Independent tab A', plan: 'false' })
})
