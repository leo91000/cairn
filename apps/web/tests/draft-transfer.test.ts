import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'

const origin = 'https://cairn.test'
const child = 'https://quiet-cedar-1234abcd.cairn.test'
const transferId = '12345678-1234-1234-1234-123456789abc'
const anotherTransfer = '87654321-4321-4321-4321-cba987654321'
const draftKey = 'cairn-chat-draft:account:account-id:-:installation-id:chat-id'

function storage() {
  const values = new Map<string, string>()
  return {
    get length() { return values.size },
    key: (index: number) => [...values.keys()][index] ?? null,
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
    removeItem: (key: string) => values.delete(key),
  }
}

function mailbox(id = transferId, accountId = 'account-id', expiresAt = Date.now() + 60000) {
  const key = `cairn-draft-transfer:account:account-id:-:installation-id:${id}`
  localStorage.setItem(key, JSON.stringify({
    id: 'installation-id',
    accountId,
    origin,
    expiresAt,
    drafts: { [draftKey]: 'An original draft', [`${draftKey}:plan`]: 'false' },
  }))
  return key
}

beforeEach(() => {
  vi.resetModules()
  const location = new URL(`${child}/chats/chat-slug?bookmark=yes&cairn_draft_transfer=${transferId}#reply`)
  const history = {
    state: null as Record<string, unknown> | null,
    replaceState: vi.fn((state: Record<string, unknown> | null, _title: string, url?: string) => {
      history.state = state
      if (url)
        location.href = url
    }),
  }
  const browser = { location, parent: {} as unknown, history }
  browser.parent = browser
  vi.stubGlobal('window', browser)
  vi.stubGlobal('document', { getElementById: () => ({ getAttribute: (name: string) => name === 'data-beacon-origin' ? origin : name === 'data-beacon-subdomains' ? 'true' : null }) })
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', storage())
})

afterEach(() => vi.unstubAllGlobals())

it('restores this tab’s mailbox before rendering and removes its opaque URL marker and stored contents', async () => {
  const transfer = await import('../src/draft-transfer')
  const key = mailbox()
  const unrelated = mailbox(anotherTransfer)
  transfer.prepareDraftTransfer()
  expect(window.location.href).toBe(`${child}/chats/chat-slug?bookmark=yes#reply`)
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(draftKey)).toBe('An original draft')
  expect(localStorage.getItem(key)).toBeNull()
  expect(localStorage.getItem(unrelated)).not.toBeNull()
})

it('keeps new conversation text when a chat draft is deleted before the mailbox is read', async () => {
  window.location.pathname = '/chats'
  const transfer = await import('../src/draft-transfer')
  const key = mailbox()
  const batch = JSON.parse(localStorage.getItem(key)!)
  const conversationText = 'Private palette phrase'
  localStorage.setItem(key, JSON.stringify({ ...batch, conversationText }))

  const { forgetConversationDrafts } = await import('../src/workspace-drafts')
  forgetConversationDrafts('installation-id', 'chat-id')
  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(transfer.takeTransferredConversationText('account-id', 'installation-id')).toBe(conversationText)
  expect(transfer.takeTransferredConversationText('account-id', 'installation-id')).toBeUndefined()
  expect(window.location.href).not.toContain(conversationText)
  expect(sessionStorage.getItem(draftKey)).toBeNull()
  expect(localStorage.getItem(key)).toBeNull()
})

it.each(['account-id', 'foreign-account'])('restores the legacy link payload only for its authorized account: %s', async (accountId) => {
  const transfer = await import('../src/draft-transfer')
  const { takeLegacyDraft } = await import('../src/legacy-draft-location')
  const key = mailbox()
  const batch = JSON.parse(localStorage.getItem(key)!)
  batch.drafts = {}
  batch.legacyDraft = { path: '/chats/chat-slug', text: 'Private link text' }
  localStorage.setItem(key, JSON.stringify(batch))

  transfer.prepareDraftTransfer()
  expect(window.location.href).toBe(`${child}/chats/chat-slug?bookmark=yes#reply`)
  transfer.restoreInstallationDrafts('installation-id', accountId)
  expect(takeLegacyDraft('/chats/chat-slug')).toBe(accountId === 'account-id' ? 'Private link text' : undefined)

  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(takeLegacyDraft('/chats/chat-slug')).toBeUndefined()
  expect(localStorage.getItem(key) === null).toBe(accountId === 'account-id')
})

it('retains the opaque mailbox ID across a reload before the account session loads', async () => {
  const key = mailbox()
  const batch = JSON.parse(localStorage.getItem(key)!)
  batch.drafts = {}
  batch.legacyDraft = { path: '/chats/chat-slug', text: 'Private link text' }
  localStorage.setItem(key, JSON.stringify(batch))

  const firstLoad = await import('../src/draft-transfer')
  firstLoad.prepareDraftTransfer()
  expect(window.location.search).toBe('?bookmark=yes')
  expect(JSON.stringify(window.history.state)).not.toContain('Private link text')
  // A transient session error leaves the mailbox unread. Reload drops module state.
  vi.resetModules()
  const reload = await import('../src/draft-transfer')
  const { takeLegacyDraft } = await import('../src/legacy-draft-location')
  reload.prepareDraftTransfer()
  reload.restoreInstallationDrafts('installation-id', 'account-id')
  expect(takeLegacyDraft('/chats/chat-slug')).toBe('Private link text')
  expect(localStorage.getItem(key)).toBeNull()
  expect(JSON.stringify(window.history.state)).not.toContain(transferId)
})

it('removes both aliases of a deleted chat from a pending mailbox and restores another chat after reload', async () => {
  const key = mailbox()
  const slugKey = draftKey.replace('chat-id', 'chat-slug')
  const otherKey = draftKey.replace('chat-id', 'other-chat')
  const batch = JSON.parse(localStorage.getItem(key)!)
  batch.legacyDraft = { path: '/chats/chat-slug', text: 'Deleted chat from a legacy link' }
  batch.timestamps = { [draftKey]: 100, [slugKey]: 200, [otherKey]: 300 }
  batch.drafts = {
    ...batch.drafts,
    [`${draftKey}:plan`]: 'false',
    [slugKey]: 'The same deleted chat under its slug',
    [`${slugKey}:plan`]: 'true',
    [otherKey]: 'Unrelated draft',
    [`${otherKey}:plan`]: 'true',
  }
  localStorage.setItem(key, JSON.stringify(batch))
  const firstLoad = await import('../src/draft-transfer')
  firstLoad.prepareDraftTransfer()
  const { forgetConversationDrafts } = await import('../src/workspace-drafts')
  const deletedOnly = mailbox(anotherTransfer)
  forgetConversationDrafts('installation-id', 'chat-id', 'chat-slug')

  expect(localStorage.getItem(deletedOnly)).toBeNull()
  expect(JSON.parse(localStorage.getItem(key)!)).toEqual({
    id: batch.id,
    accountId: batch.accountId,
    origin: batch.origin,
    expiresAt: batch.expiresAt,
    drafts: {
      [otherKey]: 'Unrelated draft',
      [`${otherKey}:plan`]: 'true',
    },
    timestamps: { [otherKey]: 300 },
  })

  vi.resetModules()
  const reload = await import('../src/draft-transfer')
  reload.prepareDraftTransfer()
  reload.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(otherKey)).toBe('Unrelated draft')
  expect(sessionStorage.getItem(`${otherKey}:plan`)).toBe('true')
  expect(sessionStorage.getItem(draftKey)).toBeNull()
  expect(sessionStorage.getItem(slugKey)).toBeNull()
  expect(localStorage.getItem(key)).toBeNull()
})

it.each(['', 'A newer draft'])('preserves a newer target draft, including an explicitly cleared value %j', async (value) => {
  const transfer = await import('../src/draft-transfer')
  const key = mailbox()
  sessionStorage.setItem(draftKey, value)
  sessionStorage.setItem(`${draftKey}:plan`, 'false')
  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(draftKey)).toBe(value)
  expect(localStorage.getItem(key)).toBeNull()
})

it('imports into a destination with only orphaned draft metadata', async () => {
  const transfer = await import('../src/draft-transfer')
  const key = mailbox()
  sessionStorage.setItem(draftKey.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:'), '123:sent')
  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(draftKey)).toBe('An original draft')
  expect(localStorage.getItem(key)).toBeNull()
})

it.each(['foreign-account', 'expired'])('rejects an incompatible mailbox: %s', async (kind) => {
  const transfer = await import('../src/draft-transfer')
  const key = mailbox(transferId, kind === 'foreign-account' ? 'other-account' : 'account-id', kind === 'expired' ? Date.now() - 1 : Date.now() + 60000)
  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(draftKey)).toBeNull()
  expect(localStorage.getItem(key)).toBeNull()
})

it.each(['true', 'false'])('restores the Plan choice %s with its draft text', async (plan) => {
  const transfer = await import('../src/draft-transfer')
  const key = mailbox()
  const batch = JSON.parse(localStorage.getItem(key)!)
  batch.drafts[`${draftKey}:plan`] = plan
  localStorage.setItem(key, JSON.stringify(batch))
  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(draftKey)).toBe('An original draft')
  expect(sessionStorage.getItem(`${draftKey}:plan`)).toBe(plan)
})

it.each([false, true])('can reload a quota-limited import after freeing space (localStorage write also blocked: %s)', async (blockLocal) => {
  const transfer = await import('../src/draft-transfer')
  const drafts = await import('../src/workspace-drafts')
  const key = mailbox()
  const batch = JSON.parse(localStorage.getItem(key)!)
  const scope = { accountId: batch.accountId, installationId: batch.id }
  batch.drafts[`${draftKey}:plan`] = 'true'
  localStorage.setItem(key, JSON.stringify(batch))

  const reject = () => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  }

  // Fail after writing text, so a partially imported revision cannot block retry.
  const write = sessionStorage.setItem.bind(sessionStorage)
  const sessionWrite = vi.spyOn(sessionStorage, 'setItem').mockImplementation((field, value) => {
    if (field !== draftKey)
      reject()
    write(field, value)
  })
  const localWrite = blockLocal ? vi.spyOn(localStorage, 'setItem').mockImplementation(reject) : undefined
  transfer.prepareDraftTransfer()
  if (blockLocal) {
    expect(() => transfer.restoreInstallationDrafts(scope.installationId, scope.accountId)).toThrow('Unable to persist')
    expect(sessionStorage.getItem(draftKey)).toBeNull()
    expect(window.history.state.cairnDraftTransferId).toBe(transferId)
    expect(localStorage.getItem(key)).not.toBeNull()
  }
  else {
    transfer.restoreInstallationDrafts(scope.installationId, scope.accountId)
    expect(drafts.readWorkspaceDraft(draftKey)).toEqual({ text: 'An original draft', plan: 'true' })
    expect(window.history.state.cairnDraftTransferId).toBeUndefined()
    expect(localStorage.getItem(key)).toBeNull()
  }

  const workingId = drafts.activeWorkingDraftId()
  sessionWrite.mockRestore()
  localWrite?.mockRestore()
  vi.resetModules()
  const reload = await import('../src/draft-transfer')
  const reloadedDrafts = await import('../src/workspace-drafts')
  reloadedDrafts.restoreAccountDrafts(undefined, workingId, scope)
  reload.restoreInstallationDrafts(scope.installationId, scope.accountId)
  expect(reloadedDrafts.readWorkspaceDraft(draftKey)).toEqual({ text: 'An original draft', plan: 'true' })
  expect(window.history.state.cairnDraftTransferId).toBeUndefined()
  expect(localStorage.getItem(key)).toBeNull()
})

it('keeps a newer ordinary draft with its own Plan choice', async () => {
  const transfer = await import('../src/draft-transfer')
  const key = mailbox()
  const batch = JSON.parse(localStorage.getItem(key)!)
  batch.drafts[`${draftKey}:plan`] = 'true'
  localStorage.setItem(key, JSON.stringify(batch))
  sessionStorage.setItem(draftKey, 'A newer ordinary draft')
  sessionStorage.setItem(`${draftKey}:plan`, 'false')
  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts('installation-id', 'account-id')
  expect(sessionStorage.getItem(draftKey)).toBe('A newer ordinary draft')
  expect(sessionStorage.getItem(`${draftKey}:plan`)).toBe('false')
})

it.each(['saved', 'rejected', 'signed-out'])('transfers unprefixed central drafts only with the current account and cleans up after acknowledgment: %s', async (outcome) => {
  const listeners = new EventTarget()
  const frame = {
    contentWindow: { postMessage: vi.fn() },
    remove: vi.fn(),
  }
  const begin = vi.fn()
  vi.stubGlobal('window', {
    location: new URL(`${origin}/installations/installation-id/chats`),
    addEventListener: listeners.addEventListener.bind(listeners),
    removeEventListener: listeners.removeEventListener.bind(listeners),
  })
  vi.stubGlobal('document', { ...document, createElement: () => frame, body: { append: begin } })
  const transfer = await import('../src/draft-transfer')
  const legacy = 'cairn-chat-draft:installation-id:'
  const newDraft = `${legacy}new:agent-id:`
  const otherInstallation = 'cairn-chat-draft:other-installation:new:agent-id:'
  const scopedNewDraft = 'cairn-chat-draft:account:account-id:-:installation-id:new:agent-id:'
  sessionStorage.setItem(newDraft, 'Legacy new-chat text')
  sessionStorage.setItem(`${newDraft}:plan`, 'true')
  sessionStorage.setItem(`${legacy}chat-id`, 'Legacy text for an existing chat')
  sessionStorage.setItem(`${legacy}chat-id:plan`, 'true')
  sessionStorage.setItem(otherInstallation, 'Unrelated installation draft')
  sessionStorage.setItem(draftKey, 'Existing scoped text')
  sessionStorage.setItem(`${draftKey}:plan`, 'false')
  sessionStorage.setItem(draftKey.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:'), '250')
  if (outcome === 'signed-out')
    localStorage.setItem('cairn-draft-generation:account-id', '123')

  const pending = transfer.transferInstallationDrafts('installation-id', new URL(child).hostname.split('.')[0]!, 'account-id')
  if (outcome === 'signed-out') {
    await expect(pending).resolves.toBeUndefined()
    expect(begin).not.toHaveBeenCalled()
    return
  }

  function deliver(data: object) {
    const event = new Event('message')
    Object.assign(event, { data, origin: child, source: frame.contentWindow })
    listeners.dispatchEvent(event)
  }

  expect(begin).toHaveBeenCalledWith(frame)
  deliver({ kind: 'cairn-drafts-ready' })
  const [message, target] = frame.contentWindow.postMessage.mock.calls[0]!
  expect(target).toBe(child)
  expect(message.drafts).toEqual({
    [draftKey]: 'Existing scoped text',
    [`${draftKey}:plan`]: 'false',
    [scopedNewDraft]: 'Legacy new-chat text',
    [`${scopedNewDraft}:plan`]: 'true',
  })
  expect(message.timestamps).toEqual({ [draftKey]: 250 })
  expect(sessionStorage.getItem(newDraft)).toBe('Legacy new-chat text')
  deliver({ kind: 'cairn-drafts-saved', transferId: message.transferId, ok: outcome === 'saved' })

  if (outcome === 'saved') {
    await expect(pending).resolves.toBe(message.transferId)
    for (const key of [newDraft, `${newDraft}:plan`, `${legacy}chat-id`, `${legacy}chat-id:plan`])
      expect(sessionStorage.getItem(key)).toBeNull()
  }
  else {
    await expect(pending).rejects.toThrow('They remain saved here')
    expect(sessionStorage.getItem(newDraft)).toBe('Legacy new-chat text')
    expect(sessionStorage.getItem(`${newDraft}:plan`)).toBe('true')
  }

  expect(sessionStorage.getItem(otherInstallation)).toBe('Unrelated installation draft')
})

it('preserves session timestamps through a mailbox so the newer slug draft and its Plan win', async () => {
  const transfer = await import('../src/draft-transfer')
  const {
    captureWorkspaceDraftScope,
    readWorkspaceDraft,
    reconcileConversationDraft,
    workspaceSessionDraftTimestamp,
  } = await import('../src/workspace-drafts')
  const scope = captureWorkspaceDraftScope('account-id', 'installation-id')
  const slugKey = draftKey.replace('chat-id', 'chat-slug')
  const metadataKey = (key: string) => key.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:')
  sessionStorage.setItem(draftKey, 'Older UUID draft')
  sessionStorage.setItem(`${draftKey}:plan`, 'false')
  sessionStorage.setItem(metadataKey(draftKey), '100')
  sessionStorage.setItem(slugKey, 'Newer slug draft')
  sessionStorage.setItem(`${slugKey}:plan`, 'true')
  sessionStorage.setItem(metadataKey(slugKey), JSON.stringify({ updatedAt: 200, snapshots: [{ id: 'local-only', key: slugKey }] }))

  const timestamps = {
    [draftKey]: workspaceSessionDraftTimestamp(draftKey),
    [slugKey]: workspaceSessionDraftTimestamp(slugKey),
  }
  expect(timestamps).toEqual({ [draftKey]: 100, [slugKey]: 200 })
  const drafts = {
    [draftKey]: sessionStorage.getItem(draftKey),
    [`${draftKey}:plan`]: sessionStorage.getItem(`${draftKey}:plan`),
    [slugKey]: sessionStorage.getItem(slugKey),
    [`${slugKey}:plan`]: sessionStorage.getItem(`${slugKey}:plan`),
  }
  vi.stubGlobal('sessionStorage', storage())
  const key = mailbox()
  localStorage.setItem(key, JSON.stringify({ ...JSON.parse(localStorage.getItem(key)!), drafts, timestamps }))

  transfer.prepareDraftTransfer()
  transfer.restoreInstallationDrafts(scope.installationId, scope.accountId)
  reconcileConversationDraft(slugKey, draftKey, scope)
  expect(readWorkspaceDraft(draftKey)).toEqual({ text: 'Newer slug draft', plan: 'true' })
  expect(sessionStorage.getItem(metadataKey(draftKey))).toBe('200')
  expect(readWorkspaceDraft(slugKey)).toEqual({ text: null, plan: null })
})
