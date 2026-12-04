import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { defaultAgent } from '../src/agent-use'
import { phoneSettingsFocusParam, phoneSettingsReturnSection } from '../src/settings-paths'

async function location(origin: string, current: string, enabled = true) {
  vi.resetModules()
  vi.stubGlobal('window', { location: new URL(current) })
  vi.stubGlobal('document', { getElementById: () => ({ getAttribute: (name: string) => name === 'data-beacon-origin' ? origin : name === 'data-beacon-subdomains' ? String(enabled) : null }) })
  return import('../src/beacon-location')
}

afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('accepts a single Account focus target on the Settings return URL', () => {
  expect(phoneSettingsReturnSection('/settings', `?${phoneSettingsFocusParam}=account`)).toBe('account')
  expect(phoneSettingsReturnSection('/settings/installations', `?${phoneSettingsFocusParam}=account`)).toBeUndefined()
  expect(phoneSettingsReturnSection('/settings', `?${phoneSettingsFocusParam}=installation`)).toBeUndefined()
  expect(phoneSettingsReturnSection('/settings', `?${phoneSettingsFocusParam}=account&${phoneSettingsFocusParam}=account`)).toBeUndefined()
})

it('uses a subdomain and preserves a deep path, query and fragment', async () => {
  const links = await location('https://cairn.test', 'https://quiet-cedar-1234abcd.cairn.test/chats/bright-otter')
  expect(links.installationHost).toBe('quiet-cedar-1234abcd')
  expect(links.centralAccount).toBe(false)
  expect(links.installationUrl('quiet-cedar-1234abcd', '/chats/bright-otter?draft=hello#reply')).toBe('https://quiet-cedar-1234abcd.cairn.test/chats/bright-otter?draft=hello#reply')
  expect(() => links.installationUrl('quiet-cedar-1234abcd', '//evil.test')).toThrow('Invalid installation path')
})

it('marks a keyboard return without replacing the subdomain, workspace query, or fragment', async () => {
  const links = await location('https://cairn.test', 'https://cairn.test/installations/quiet-cedar-1234abcd/settings/account')
  const destination = new URL(links.installationUrl('quiet-cedar-1234abcd', '/rules?source=account#rules'))
  links.markWorkspaceKeyboardReturn(destination)

  const marker = links.workspaceKeyboardReturnParam
  expect(links.isWorkspaceKeyboardReturn(destination.searchParams.get(marker))).toBe(true)
  expect(links.isWorkspaceKeyboardReturn(['1', '1'])).toBe(false)
  expect(links.isWorkspaceKeyboardReturn('true')).toBe(false)
  destination.searchParams.delete(marker)
  expect(destination.href).toBe('https://quiet-cedar-1234abcd.cairn.test/rules?source=account#rules')
  expect(links.isWorkspaceKeyboardReturn(destination.searchParams.get(marker))).toBe(false)
})

it('keeps path routing available before wildcard DNS and TLS are enabled', async () => {
  const links = await location('https://cairn.test', 'https://cairn.test/', false)
  expect(links.installationHost).toBe('')
  expect(links.installationUrl('quiet-cedar-1234abcd', '/chats/test')).toBe('https://cairn.test/installations/quiet-cedar-1234abcd/chats/test')
})

it('only restores account return links to accessible installations', async () => {
  const links = await location('https://cairn.test', 'https://cairn.test/')
  const installations = [{ id: 'uuid', slug: 'quiet-cedar-1234abcd' }]
  expect(links.workspaceReturn('https://quiet-cedar-1234abcd.cairn.test/chats/test', installations)).toBe('https://quiet-cedar-1234abcd.cairn.test/chats/test')
  expect(links.workspaceReturn('/installations/uuid/chats/test', installations)).toBe('https://cairn.test/installations/uuid/chats/test')
  for (const target of ['https://evil.test', 'https://quiet-cedar-1234abcd.cairn.test.evil.test', 'https://another.cairn.test', 'https://quiet-cedar-1234abcd.cairn.test:8443/', 'https://user:password@quiet-cedar-1234abcd.cairn.test', '/installations/unknown/'])
    expect(links.workspaceReturn(target, installations)).toBeUndefined()
})

it('uses the installation workspace when an Account bookmark has no usable return URL', async () => {
  const slug = 'quiet-cedar-1234abcd'
  const links = await location('https://cairn.test', `https://cairn.test/installations/${slug}/settings/account`)
  const installation = { id: 'uuid', slug }
  const installations = [installation]
  const home = `https://${slug}.cairn.test/`
  const rules = `${home}rules?source=account#rules`

  expect(links.accountWorkspaceDestination(installation, installations, null, null)).toBe(home)
  expect(links.accountWorkspaceDestination(installation, installations, 'https://unauthorized.cairn.test/rules', null)).toBe(home)
  expect(links.accountWorkspaceDestination(installation, installations, rules, `${home}settings`)).toBe(rules)
  expect(links.accountWorkspaceDestination(installation, installations, null, `${home}settings`)).toBe(`${home}settings`)
})

it('keeps account settings and confirmation on the central origin', async () => {
  const links = await location('https://cairn.test', 'https://quiet-cedar-1234abcd.cairn.test/settings/sensitive')
  const url = new URL(links.accountSettingsUrl('quiet-cedar-1234abcd', true))
  expect(url.origin).toBe('https://cairn.test')
  expect(url.pathname).toBe('/installations/quiet-cedar-1234abcd/settings/account')
  expect(url.searchParams.get('confirm_identity')).toBe('1')
  expect(url.searchParams.get('return_to')).toBe('https://quiet-cedar-1234abcd.cairn.test/settings/sensitive')
})

it('marks a keyboard arrival in Beacon Account while preserving the installation return links', async () => {
  const links = await location('https://cairn.test', 'https://quiet-cedar-1234abcd.cairn.test/settings')
  const url = new URL(links.accountSettingsUrl('quiet-cedar-1234abcd', false, undefined, undefined, true))
  const marker = links.accountKeyboardFocusParam
  expect(links.accountSettingsLocation(true)).toEqual({ path: '/settings/account', query: { [marker]: '1' } })
  expect(links.accountSettingsLocation(false)).toEqual({ path: '/settings/account', query: {} })
  expect(url.searchParams.get(marker)).toBe('1')
  expect(url.searchParams.get('return_to')).toBe('https://quiet-cedar-1234abcd.cairn.test/settings')
  expect(url.searchParams.get('workspace_return')).toBe('https://quiet-cedar-1234abcd.cairn.test/')
  expect(new URL(links.accountSettingsUrl('quiet-cedar-1234abcd')).searchParams.has(marker)).toBe(false)
})

it('keeps drafts and transient secrets out of Account return URLs and workspace storage', async () => {
  const slug = 'quiet-cedar-1234abcd'
  const origin = `https://${slug}.cairn.test`
  const links = await location('https://cairn.test', `${origin}/chats?draft=private&access_token=secret&agent=agent-1`)
  const setItem = vi.fn()
  vi.stubGlobal('sessionStorage', { setItem })

  expect(links.rememberWorkspacePath('/chats?agent=agent-1&draft=private&draft=second&code=secret&state=secret&cairn_draft_transfer=secret#reply')).toBe(true)
  expect(setItem).toHaveBeenCalledWith('cairn-workspace-return:local:local', '/chats?agent=agent-1#reply')
  const account = new URL(links.accountSettingsUrl(slug))
  expect(account.searchParams.get('workspace_return')).toBe(`${origin}/chats?agent=agent-1#reply`)
  expect(account.searchParams.get('return_to')).toBe(`${origin}/chats?agent=agent-1`)
})

it('sanitizes older workspace return paths before reading or forwarding them', async () => {
  const slug = 'quiet-cedar-1234abcd'
  const origin = `https://${slug}.cairn.test`
  const unsafe = '/rules?rule=rule-1&draft=private&code=secret&return_to=%2Fchats%3Fdraft%3Dprivate#access_token=secret'
  const marker = 'cairn_workspace_return'
  const links = await location('https://cairn.test', `${origin}/settings?${marker}=${encodeURIComponent(unsafe)}`)
  vi.stubGlobal('sessionStorage', { getItem: () => unsafe })
  expect(links.storedWorkspacePath()).toBe('/rules?rule=rule-1')
  expect(links.consumeWorkspaceReturnPath()).toBe('/rules?rule=rule-1')
  expect(links.workspaceReturn(`${origin}${unsafe}`, [{ id: 'id', slug }])).toBe(`${origin}/rules?rule=rule-1`)
  expect(links.workspaceReturn(`${origin}/chats/bright-otter?source=oauth&draft=private#reply`, [{ id: 'id', slug }])).toBe(`${origin}/chats/bright-otter?source=oauth#reply`)

  vi.stubGlobal('window', { location: new URL(`https://cairn.test/settings/account?workspace_return=${encodeURIComponent(`${origin}${unsafe}`)}`) })
  expect(links.forwardWorkspaceReturn(new URL(`${origin}/settings`), slug).searchParams.get(marker)).toBe('/rules?rule=rule-1')
})

it('restores a workspace return from history when session storage is full', async () => {
  const origin = 'https://quiet-cedar-1234abcd.cairn.test'
  const current = `${origin}/settings/account`
  const links = await location('https://cairn.test', current)
  const history = {
    state: { position: 2 },
    replaceState(state: { position: number }) {
      this.state = state
    },
  }
  vi.stubGlobal('window', { location: new URL(current), history })
  const getItem = vi.fn<() => string | null>(() => null)
  vi.stubGlobal('sessionStorage', {
    getItem,
    setItem() {
      throw new DOMException('Storage full', 'QuotaExceededError')
    },
    removeItem: vi.fn(),
  })

  const path = '/chats/bright-otter?bookmark=yes#reply'
  expect(links.rememberWorkspacePath(path, 'account', 'installation')).toBe(false)
  expect(history.state.position).toBe(2)

  vi.resetModules()
  const reloaded = await import('../src/beacon-location')
  expect(reloaded.storedWorkspacePath('account', 'installation')).toBe(path)
  expect(reloaded.storedWorkspacePath('another', 'installation')).toBeUndefined()
  expect(reloaded.storedWorkspacePath('account', 'another')).toBeUndefined()
  getItem.mockImplementation(() => {
    throw new DOMException('Storage unavailable', 'SecurityError')
  })
  expect(reloaded.storedWorkspacePath('account', 'installation')).toBe(path)
  reloaded.clearStoredWorkspacePath('account', 'installation')
  expect(reloaded.storedWorkspacePath('account', 'installation')).toBeUndefined()
  expect(history.state).toEqual({ position: 2 })
})

it('prefers the latest workspace return as session storage fills and recovers', async () => {
  const current = 'https://quiet-cedar-1234abcd.cairn.test/'
  const links = await location('https://cairn.test', current)
  const history = {
    state: { position: 2 },
    replaceState(state: { position: number }) {
      this.state = state
    },
  }
  vi.stubGlobal('window', { location: new URL(current), history })
  const storage = new Map<string, string>()
  const setItem = vi.fn((key: string, value: string) => {
    storage.set(key, value)
  })
  vi.stubGlobal('sessionStorage', { getItem: (key: string) => storage.get(key) ?? null, setItem })

  expect(links.rememberWorkspacePath('/')).toBe(true)
  setItem.mockImplementationOnce(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })
  expect(links.rememberWorkspacePath('/rules')).toBe(false)
  expect(history.state).toEqual({
    position: 2,
    cairnWorkspaceReturn: { accountId: 'local', installationId: 'local', path: '/rules' },
  })
  expect(links.storedWorkspacePath()).toBe('/rules')

  expect(links.rememberWorkspacePath('/chats/1')).toBe(true)
  expect(history.state).toEqual({ position: 2 })
  expect(links.storedWorkspacePath()).toBe('/chats/1')
})

function fullSessionStorage() {
  vi.stubGlobal('sessionStorage', {
    getItem: () => null,
    setItem() { throw new DOMException('Storage full', 'QuotaExceededError') },
  })
}

function useLocalStorage() {
  const items = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    get length() { return items.size },
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => items.set(key, value),
    removeItem: (key: string) => items.delete(key),
    key: (index: number) => [...items.keys()][index] ?? null,
  })
  return items
}

it.each(['link', 'history'])('returns a quota-limited draft from installation-only storage via %s', async (source) => {
  const central = 'https://cairn.test'
  const slug = 'quiet-cedar-1234abcd'
  const workspace = `https://${slug}.cairn.test/chats`
  const key = 'cairn-chat-draft:installation:new:agent:'
  const text = 'Private invitation to the rehearsal'
  fullSessionStorage()
  const storage = useLocalStorage()
  const leaving = await location(central, workspace)
  const workspaceLocation = new URL(workspace)
  const history = {
    state: { position: 1 },
    replaceState(state: { position: number }, _title: string, url?: string) {
      this.state = state
      if (url)
        workspaceLocation.href = url
    },
  }
  vi.stubGlobal('window', { location: workspaceLocation, history })
  const { accountDraftReturnParam, saveWorkspaceDraft } = await import('../src/workspace-drafts')
  leaving.rememberWorkspacePath('/chats', 'account', 'installation')
  saveWorkspaceDraft(key, text, 'true')

  const accountUrl = new URL(leaving.accountSettingsUrl(slug, false, 'account', 'installation'))
  const id = accountUrl.searchParams.get(accountDraftReturnParam)
  expect(id).toBeTruthy()
  expect(accountUrl.origin).toBe(central)
  expect(accountUrl.searchParams.get('workspace_return')).toBe(workspace)
  expect(decodeURIComponent(accountUrl.href).replaceAll('+', ' ')).not.toContain(text)
  expect(workspaceLocation.searchParams.get(accountDraftReturnParam)).toBe(id)
  expect(decodeURIComponent(workspaceLocation.href).replaceAll('+', ' ')).not.toContain(text)
  expect(storage.size).toBe(1)
  expect(history.state).toMatchObject({ position: 1, cairnDraftReturnId: id })
  expect(JSON.stringify(history.state)).not.toContain(text)

  const beacon = await location(central, accountUrl.href)
  expect(beacon.captureAccountDraftReturn()).toBeUndefined()
  const installation = { id: 'installation', slug }
  const returnUrl = beacon.accountWorkspaceDestination(installation, [installation], workspace, null, id)!
  expect(new URL(returnUrl).searchParams.get(accountDraftReturnParam)).toBe(id)
  const arrivalUrl = source === 'history' ? workspace : returnUrl
  const arriving = await location(central, arrivalUrl)
  const current = new URL(arrivalUrl)
  const preservedState = source === 'history'
    ? { position: 1, cairnWorkspaceReturn: { accountId: 'account', installationId: 'installation', path: '/chats' } }
    : { position: 2 }
  const arrivingHistory = {
    state: source === 'history' ? history.state : preservedState,
    replaceState: vi.fn((state: { position: number }, _title: string, url?: string) => {
      arrivingHistory.state = state
      if (url)
        current.href = url
    }),
  }
  vi.stubGlobal('window', { location: current, history: arrivingHistory })
  const returnedId = arriving.captureAccountDraftReturn()
  expect(returnedId).toBe(id)
  expect(current.href).toBe(workspace)
  arriving.rememberAccountDraftReturn(returnedId!)
  expect(arrivingHistory.state).toMatchObject(preservedState)
  // Reload before the session request has succeeded or a composer has mounted.
  vi.resetModules()
  const reloading = await import('../src/beacon-location')
  expect(reloading.captureAccountDraftReturn()).toBe(id)
  const {
    readWorkspaceDraft,
    restoreAccountDrafts,
    restoreWorkspaceDraft,
    saveWorkspaceDraft: editRestoredDraft,
  } = await import('../src/workspace-drafts')
  restoreAccountDrafts(undefined, 'account', 'installation')
  restoreAccountDrafts(returnedId, 'another-account', 'installation')
  expect(readWorkspaceDraft(key).text).toBeNull()
  const duringAccountVisit = Date.now() + 6 * 60 * 60 * 1000
  vi.spyOn(Date, 'now').mockReturnValue(duringAccountVisit)
  restoreAccountDrafts(returnedId, 'account', 'installation')
  expect(readWorkspaceDraft(key)).toEqual({ text, plan: 'true', accountFallback: true })
  restoreWorkspaceDraft(key)
  expect(storage.size).toBe(1)

  const edited = `${text} tomorrow`
  editRestoredDraft(key, edited, 'true')
  vi.resetModules()
  const reload = await import('../src/workspace-drafts')
  expect(reload.readWorkspaceDraft(key).text).toBeNull()
  reload.restoreAccountDrafts(returnedId, 'account', 'installation')
  expect(reload.readWorkspaceDraft(key)).toEqual({ text: edited, plan: 'true', accountFallback: true })

  if (source === 'history') {
    reload.saveWorkspaceDraft(key, '', 'false')
    expect(storage.size).toBe(0)
    return
  }

  const session = new Map<string, string>()
  vi.stubGlobal('sessionStorage', {
    getItem: (key: string) => session.get(key) ?? null,
    setItem: (key: string, value: string) => session.set(key, value),
  })
  reload.restoreWorkspaceDraft(key)
  expect(storage.size).toBe(1)
  expect(reload.readWorkspaceDraft(key)).toEqual({ text: edited, plan: 'true' })
  reload.saveWorkspaceDraft(key, '', 'false')
  expect(storage.size).toBe(0)
})

const quotaDraftKey = 'cairn-chat-draft:installation:new:agent:'

it.each(['path', 'subdomain'])('restores a quota-limited ordinary composer from history on a %s installation', async (topology) => {
  const origin = 'https://cairn.test'
  const url = topology === 'path' ? `${origin}/installations/quiet-cedar/chats` : 'https://quiet-cedar.cairn.test/chats'
  const scope = { accountId: 'account', installationId: 'installation' }
  fullSessionStorage()
  const storage = useLocalStorage()
  const links = await location(origin, url, topology === 'subdomain')
  const history = {
    state: { position: 1 },
    replaceState(state: { position: number }) {
      this.state = state
    },
  }
  vi.stubGlobal('window', { location: new URL(url), history })

  const leaving = await import('../src/workspace-drafts')
  const id = leaving.saveWorkspaceDraft(quotaDraftKey, 'Draft before navigation', 'true', { scope })
  expect(id).toBeTruthy()
  links.rememberAccountDraftReturn(id!)
  expect(storage.size).toBe(1)

  vi.resetModules()
  const reloading = await import('../src/beacon-location')
  const restored = await import('../src/workspace-drafts')
  restored.restoreAccountDrafts(reloading.captureAccountDraftReturn(), scope.accountId, scope.installationId)
  expect(restored.readWorkspaceDraft(quotaDraftKey)).toEqual({ text: 'Draft before navigation', plan: 'true', accountFallback: true })
  restored.saveWorkspaceDraft(quotaDraftKey, '', 'false', { scope })
  expect(storage.size).toBe(0)
})

it.each(['session', 'Account return'])('loads the permitted agent’s text and Plan from %s after Main is ruled out', async (source) => {
  vi.resetModules()
  useLocalStorage()
  const session = new Map<string, string>()
  vi.stubGlobal('sessionStorage', {
    getItem: (key: string) => session.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (source === 'Account return')
        throw new DOMException('Storage full', 'QuotaExceededError')
      session.set(key, value)
    },
  })
  const agents = [{ id: 'main' }, { id: 'research' }]
  const scope = { accountId: 'member', installationId: 'installation' }
  const leaving = await import('../src/workspace-drafts')
  const draftKey = (agentId: string) => leaving.workspaceDraftKey(scope.installationId, undefined, agentId, '')
  const id = leaving.saveWorkspaceDraft(draftKey('research'), 'Collect the sources', 'true', { scope })

  vi.resetModules()
  const returning = await import('../src/workspace-drafts')
  returning.restoreAccountDrafts(id, scope.accountId, scope.installationId)
  expect(returning.readWorkspaceDraft(draftKey(defaultAgent(null, agents)))).toEqual({ text: null, plan: null })
  expect(returning.readWorkspaceDraft(draftKey(defaultAgent(['research'], agents)))).toMatchObject({ text: 'Collect the sources', plan: 'true' })
})

async function stashQuotaLimitedDraft(text: string) {
  // A fresh tab shares local storage and starts with its own in-memory draft.
  vi.resetModules()
  const { saveWorkspaceDraft, stashAccountDrafts } = await import('../src/workspace-drafts')
  saveWorkspaceDraft(quotaDraftKey, text, 'true')
  return stashAccountDrafts('account', 'installation')
}

it('recovers the first quota-limited draft after eleven other outstanding Account visits', async () => {
  fullSessionStorage()
  const storage = useLocalStorage()
  let now = Date.now()
  vi.spyOn(Date, 'now').mockImplementation(() => now)
  const first = await stashQuotaLimitedDraft('First unsent draft')
  for (let index = 1; index < 12; index++) {
    now++
    expect(await stashQuotaLimitedDraft(`Unsent draft ${index}`)).toBeDefined()
  }

  vi.resetModules()
  const { readWorkspaceDraft, restoreAccountDrafts } = await import('../src/workspace-drafts')
  restoreAccountDrafts(first, 'account', 'installation')
  expect(readWorkspaceDraft(quotaDraftKey)).toEqual({ text: 'First unsent draft', plan: 'true', accountFallback: true })
  expect(storage.size).toBe(12)
})

it('evicts the oldest backups one at a time after a local storage quota error', async () => {
  fullSessionStorage()
  const storage = useLocalStorage()
  const used = () => [...storage].reduce((size, [key, value]) => size + key.length + value.length, 0)
  let now = Date.now()
  vi.spyOn(Date, 'now').mockImplementation(() => now)
  const first = await stashQuotaLimitedDraft('Draft one')
  const firstSize = used()
  now++
  const second = await stashQuotaLimitedDraft('Draft two')
  now++
  const third = await stashQuotaLimitedDraft('Draft tri')
  const capacity = used()
  const setItem = vi.spyOn(localStorage, 'setItem').mockImplementation((key, value) => {
    if (used() + key.length + value.length > capacity)
      throw new DOMException('Storage full', 'QuotaExceededError')
    storage.set(key, value)
  })
  now++
  const fourth = await stashQuotaLimitedDraft('x'.repeat(firstSize))

  expect(fourth).toBeDefined()
  expect(setItem).toHaveBeenCalledTimes(3)
  expect(storage.has(`cairn-account-drafts:${first}`)).toBe(false)
  expect(storage.has(`cairn-account-drafts:${second}`)).toBe(false)
  expect(storage.has(`cairn-account-drafts:${third}`)).toBe(true)
})

it('keeps existing Account backups if a write fails for a reason other than quota', async () => {
  fullSessionStorage()
  const storage = useLocalStorage()
  const first = await stashQuotaLimitedDraft('Keep me')
  vi.spyOn(localStorage, 'setItem').mockImplementationOnce(() => {
    throw new DOMException('Storage denied', 'SecurityError')
  })

  expect(await stashQuotaLimitedDraft('Other draft')).toBeUndefined()
  expect(storage.has(`cairn-account-drafts:${first}`)).toBe(true)
})

it.each(['', 'Draft for a Plan request'])('recovers Plan after returning from Account and clearing the draft text %j', async (text) => {
  fullSessionStorage()
  const storage = useLocalStorage()
  const key = 'cairn-chat-draft:installation:new:agent:'
  vi.resetModules()
  const leaving = await import('../src/workspace-drafts')
  leaving.saveWorkspaceDraft(key, text, 'true')
  const id = leaving.stashAccountDrafts('account', 'installation')
  expect(id).toBeDefined()

  vi.resetModules()
  const returning = await import('../src/workspace-drafts')
  returning.restoreAccountDrafts(id, 'account', 'installation')
  expect(returning.readWorkspaceDraft(key)).toEqual({ text, plan: 'true', accountFallback: true })
  returning.saveWorkspaceDraft(key, '', 'true')

  vi.resetModules()
  const reloading = await import('../src/workspace-drafts')
  reloading.restoreAccountDrafts(id, 'account', 'installation')
  expect(reloading.readWorkspaceDraft(key)).toEqual({ text: '', plan: 'true', accountFallback: true })
  reloading.saveWorkspaceDraft(key, '', 'false')
  expect(storage.size).toBe(0)
})

it('drops a sent Plan draft fallback and clears stale session text when storage is full', async () => {
  const storage = useLocalStorage()
  const key = 'cairn-chat-draft:installation:new:agent:'
  const session = new Map([[key, 'Older session draft']])
  vi.stubGlobal('sessionStorage', {
    getItem: (key: string) => session.get(key) ?? null,
    setItem() { throw new DOMException('Storage full', 'QuotaExceededError') },
    removeItem: (key: string) => session.delete(key),
  })
  vi.resetModules()
  const { readWorkspaceDraft, saveWorkspaceDraft, stashAccountDrafts } = await import('../src/workspace-drafts')
  saveWorkspaceDraft(key, 'Plan draft to send', 'true')
  const id = stashAccountDrafts('account', 'installation')
  expect(storage.has(`cairn-account-drafts:${id}`)).toBe(true)

  saveWorkspaceDraft(key, '', 'true', { sent: true })
  expect(storage.size).toBe(0)
  expect(stashAccountDrafts('account', 'installation')).toBeUndefined()
  expect(session.has(key)).toBe(false)
  expect(readWorkspaceDraft(key)).toEqual({ text: '', plan: 'true' })
})

it('clears the same Account draft after its conversation slug resolves to a UUID', async () => {
  fullSessionStorage()
  const storage = useLocalStorage()
  vi.resetModules()
  const { readWorkspaceDraft, saveWorkspaceDraft, stashAccountDrafts } = await import('../src/workspace-drafts')
  const slugKey = 'cairn-chat-draft:installation:bright-otter'
  const chatKey = 'cairn-chat-draft:installation:081bc0ba-a13d-433c-a2c4-b351b567e0d3'
  saveWorkspaceDraft(slugKey, 'Draft before chat detail loaded', 'false')
  stashAccountDrafts('account', 'installation')

  const draft = readWorkspaceDraft(slugKey)
  saveWorkspaceDraft(chatKey, draft.text, draft.plan, { previousKey: slugKey })
  expect(readWorkspaceDraft(slugKey).text).toBeNull()
  expect(readWorkspaceDraft(chatKey)).toMatchObject(draft)
  saveWorkspaceDraft(chatKey, '', 'false')
  expect(storage.size).toBe(0)
})

it.each([
  { quotaFull: false, text: 'Plan before access loads' },
  { quotaFull: true, text: 'Plan before access loads' },
  { quotaFull: true, text: '' },
  { quotaFull: false, text: 'Ordinary draft', plan: 'false' },
])('migrates a provisional draft after the Account visit ($quotaFull, $text)', async ({ quotaFull, text, plan = 'true' }) => {
  const scope = { accountId: 'member', installationId: 'installation' }
  const storage = useLocalStorage()
  const session = new Map<string, string>()
  vi.stubGlobal('sessionStorage', {
    getItem: (key: string) => session.get(key) ?? null,
    setItem(key: string, value: string) {
      if (quotaFull)
        throw new DOMException('Storage full', 'QuotaExceededError')
      session.set(key, value)
    },
    removeItem: (key: string) => session.delete(key),
  })
  vi.resetModules()
  const leaving = await import('../src/workspace-drafts')
  const provisional = leaving.workspaceDraftKey(scope.installationId, undefined, 'main', '')
  const authorized = leaving.workspaceDraftKey(scope.installationId, undefined, 'research', '')
  session.set(provisional, 'Stale Main draft')
  session.set(`${provisional}:plan`, 'false')

  leaving.saveWorkspaceDraft(provisional, text, plan, { scope })
  const id = leaving.stashAccountDrafts(scope.accountId, scope.installationId)
  expect(!!id).toBe(quotaFull)

  vi.resetModules()
  const returning = await import('../src/workspace-drafts')
  returning.restoreAccountDrafts(id, scope.accountId, scope.installationId)
  returning.migrateWorkspaceDraft(provisional, authorized, scope)

  vi.resetModules()
  const reloading = await import('../src/workspace-drafts')
  reloading.restoreAccountDrafts(id, scope.accountId, scope.installationId)
  expect(reloading.readWorkspaceDraft(provisional)).toEqual({ text: null, plan: null })
  expect(reloading.readWorkspaceDraft(authorized)).toMatchObject({ text, plan })
  expect(storage.size).toBe(quotaFull ? 1 : 0)
})

it('preserves both drafts if the authorized agent already has a draft', async () => {
  fullSessionStorage()
  useLocalStorage()
  const scope = { accountId: 'member', installationId: 'installation' }
  const {
    migrateWorkspaceDraft,
    readWorkspaceDraft,
    saveWorkspaceDraft,
    workspaceDraftKey,
  } = await import('../src/workspace-drafts')
  const provisional = workspaceDraftKey(scope.installationId, undefined, 'main', '')
  const authorized = workspaceDraftKey(scope.installationId, undefined, 'research', '')
  saveWorkspaceDraft(provisional, 'Provisional draft', 'true', { scope })
  saveWorkspaceDraft(authorized, 'Existing draft', 'false', { scope })
  migrateWorkspaceDraft(provisional, authorized, scope)
  expect(readWorkspaceDraft(provisional)).toMatchObject({ text: 'Provisional draft', plan: 'true' })
  expect(readWorkspaceDraft(authorized)).toMatchObject({ text: 'Existing draft', plan: 'false' })
})

it('removes expired account drafts and keeps in-memory edits when both stores are full', async () => {
  fullSessionStorage()
  const storage = useLocalStorage()
  const central = 'https://cairn.test'
  const slug = 'quiet-cedar-1234abcd'
  const workspace = `https://${slug}.cairn.test/chats`
  const links = await location(central, workspace)
  const {
    accountDraftReturnParam,
    readWorkspaceDraft,
    restoreAccountDrafts,
    saveWorkspaceDraft,
  } = await import('../src/workspace-drafts')
  const key = 'cairn-chat-draft:installation:new:agent:'
  storage.set('cairn-account-drafts:expired', JSON.stringify({ expiresAt: Date.now() - 1 }))
  restoreAccountDrafts(undefined, 'account', 'installation')
  expect(storage.size).toBe(0)

  vi.spyOn(localStorage, 'setItem').mockImplementation(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })
  saveWorkspaceDraft(key, 'Still in the composer', 'false')
  expect(new URL(links.accountSettingsUrl(slug, false, 'account', 'installation')).searchParams.has(accountDraftReturnParam)).toBe(false)
  expect(readWorkspaceDraft(key)).toEqual({ text: 'Still in the composer', plan: 'false' })
})
