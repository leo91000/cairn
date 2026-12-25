import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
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

it('uses a single custom DNS label while keeping enrollment on Beacon', async () => {
  for (const slug of ['a', 'leo', 'a--b', '1'.repeat(63)]) {
    const links = await location('https://cairn.test', `https://${slug}.cairn.test/settings/installation`)
    expect(links.installationHost).toBe(slug)
    expect(links.installationUrl(slug, '/chats?x=1#reply')).toBe(`https://${slug}.cairn.test/chats?x=1#reply`)
    const { formatInstallationCommand } = await import('../src/beacon-session')
    expect(formatInstallationCommand('claim')).toContain('https://cairn.test/install.sh')
  }

  for (const slug of ['a.b', 'a-', '-a', 'xn--bcher-kva', '1'.repeat(64)]) {
    const links = await location('https://cairn.test', `https://${slug}.cairn.test/`)
    expect(links.installationHost).toBe('')
  }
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

it.each(['/', '/rules', '/runs', '/settings'])('forwards the Account snapshot with keyboard navigation to %s', async (path) => {
  const slug = 'quiet-cedar-1234abcd'
  const id = crypto.randomUUID()
  const origin = 'https://cairn.test'
  const workspace = `https://${slug}.cairn.test`
  const links = await location(origin, `${origin}/installations/${slug}/settings/account?cairn_account_drafts=${id}&workspace_return=${workspace}/chats`)
  const target = new URL(links.installationUrl(slug, path))
  target.searchParams.set(links.workspaceKeyboardReturnParam, links.workspaceKeyboardDestination)

  links.forwardWorkspaceReturn(target, slug)
  expect(target.searchParams.get('cairn_account_drafts')).toBe(id)
  expect(target.searchParams.get(links.workspaceKeyboardReturnParam)).toBe(links.workspaceKeyboardDestination)
  expect(target.searchParams.get(links.workspaceReturnParam)).toBe(path === '/settings' ? '/chats' : null)
  expect(links.forwardWorkspaceReturn(new URL('https://another.cairn.test/rules'), slug).searchParams.has('cairn_account_drafts')).toBe(false)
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

it('returns to the tab of an agent page, and drops a value that is not one', async () => {
  const { sanitizeWorkspaceReturnUrl } = await import('../src/beacon-location')
  const back = (path: string) => sanitizeWorkspaceReturnUrl(new URL(path, 'https://harbor.example.test')).search
  expect(back('/agents/agent-1?tab=access')).toBe('?tab=access')
  expect(back('/agents/agent-1?section=nodes')).toBe('?section=nodes')
  expect(back('/agents/agent-1?tab=a%20secret')).toBe('')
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

it.each(['path', 'subdomain'])('adds the opaque Account snapshot to the %s return link', async (topology) => {
  const origin = 'https://cairn.test'
  const slug = 'quiet-cedar-1234abcd'
  const links = await location(origin, `${origin}/installations/${slug}/settings/account`, topology === 'subdomain')
  const installation = { id: 'installation', slug }
  const workspace = links.installationUrl(slug, '/chats/bright-otter?agent=research')
  const id = '12345678-1234-1234-1234-123456789abc'
  const destination = links.accountWorkspaceDestination(installation, [installation], `${workspace}&draft=private`, null, id)
  expect(destination).toBe(`${workspace}&cairn_account_drafts=${id}`)
})

it.each(['url', 'history'])('captures the opaque Account return from the workspace %s', async (source) => {
  const workspace = 'https://cairn.test/installations/quiet-cedar/chats'
  const id = '12345678-1234-1234-1234-123456789abc'
  const url = source === 'url' ? `${workspace}?cairn_account_drafts=${id}` : workspace
  const links = await location('https://cairn.test', url, false)
  const state = source === 'history' ? { cairnDraftReturnId: id } : null
  const replaceState = vi.fn()
  vi.stubGlobal('window', { location: new URL(url), history: { state, replaceState } })
  expect(links.captureAccountDraftReturn()).toBe(id)
  if (source === 'url')
    expect(replaceState).toHaveBeenCalledWith(state, '', workspace)
})

it('remembers per-installation working draft pointers across installation switches in the same tab', async () => {
  const links = await location('https://cairn.test', 'https://cairn.test/installations/alpha/chats', false)
  const alphaId = '11111111-1111-1111-1111-111111111111'
  const betaId = '22222222-2222-2222-2222-222222222222'
  const history = {
    state: null as Record<string, unknown> | null,
    replaceState(next: Record<string, unknown>) { this.state = next },
  }
  const win = { location: new URL('https://cairn.test/installations/alpha/chats'), history, name: '' }
  vi.stubGlobal('window', win)

  links.rememberWorkingDraft(alphaId, 'account:acc:1:alpha:')
  expect(links.tabWorkingDraftId('account:acc:1:alpha:')).toBe(alphaId)

  // Switching to Beta in the same tab starts a fresh history entry while keeping Alpha's pointer.
  history.state = null
  links.rememberWorkingDraft(betaId, 'account:acc:1:beta:')
  expect(links.tabWorkingDraftId('account:acc:1:alpha:')).toBe(alphaId)
  expect(links.tabWorkingDraftId('account:acc:1:beta:')).toBe(betaId)

  // Clearing Alpha's draft removes only Alpha's pointer, and sign-out clears the tab map.
  links.rememberWorkingDraft(undefined, 'account:acc:1:alpha:')
  expect(links.tabWorkingDraftId('account:acc:1:alpha:')).toBeUndefined()
  expect(links.tabWorkingDraftId('account:acc:1:beta:')).toBe(betaId)
  links.clearTabWorkingDrafts()
  expect(win.name).toBe('')

  // External non-Cairn window.name values are left untouched.
  win.name = 'external-embedder'
  links.rememberWorkingDraft(alphaId, 'account:acc:1:alpha:')
  expect(win.name).toBe('external-embedder')
  expect(links.tabWorkingDraftId('account:acc:1:alpha:')).toBeUndefined()
})
