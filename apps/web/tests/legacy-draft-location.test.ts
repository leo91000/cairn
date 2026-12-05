import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  captureLegacyDraft,
  forgetLegacyAccountDrafts,
  forwardLegacyDraft,
  legacyDraftForNavigation,
  legacyDraftHandoffParam,
  legacyDraftSignInReturnPath,
  restoreLegacyDraft,
  takeLegacyDraft,
} from '../src/legacy-draft-location'
import { rotateDraftGeneration } from '../src/workspace-drafts'

afterEach(() => vi.unstubAllGlobals())

it('strips legacy draft text before the app starts and delivers it once to the original composer', () => {
  const path = '/installations/quiet-cedar/chats/bright-otter'
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  const state = { position: 2 }
  const replaceState = vi.fn()
  vi.stubGlobal('window', {
    location: new URL(`https://cairn.test${path}?agent=research&draft=private%20draft&draft=duplicate#reply`),
    history: { state, replaceState },
  })

  captureLegacyDraft()
  expect(replaceState).toHaveBeenCalledWith({ ...state, cairnLegacyDraftHandoffId: expect.any(String) }, '', `https://cairn.test${path}?agent=research#reply`)
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(path)).toBe('private draft')
  expect(takeLegacyDraft(path)).toBeUndefined()
})

it.each([false, true])('persists the incoming draft at URL scrub and restores it after reload before sign-in (session quota: %s)', async (full) => {
  const path = '/installations/quiet-cedar/chats'
  const url = new URL(`https://cairn.test${path}?draft=sample`)
  const history = {
    state: {} as Record<string, unknown>,
    replaceState(state: Record<string, unknown>, _title: string, href?: string) {
      this.state = state
      if (href)
        url.href = href
    },
  }
  vi.stubGlobal('window', { location: url, history })
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  if (full)
    vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('Storage full', 'QuotaExceededError') })

  captureLegacyDraft()
  forgetLegacyAccountDrafts(undefined, { preserveIncoming: true })
  expect(url.search).toBe('')
  const id = history.state.cairnLegacyDraftHandoffId
  expect(id).toMatch(/^[a-f0-9-]{36}$/)
  expect(JSON.stringify(history.state)).not.toContain('sample')
  const key = `cairn-legacy-draft-handoff:${id}`
  const persisted = full ? localStorage : sessionStorage
  expect(JSON.parse(persisted.getItem(key)!)).toMatchObject({ path, text: 'sample' })

  vi.resetModules()
  const reloaded = await import('../src/legacy-draft-location')
  reloaded.captureLegacyDraft()
  reloaded.forgetLegacyAccountDrafts(undefined, { preserveIncoming: true })
  const returnPath = reloaded.legacyDraftSignInReturnPath(new URL(url))
  expect(returnPath).toBe(`${path}?${legacyDraftHandoffParam}=${id}`)
  reloaded.restoreLegacyDraft('account-id')
  expect(reloaded.takeLegacyDraft(path)).toBe('sample')
  expect(persisted.getItem(key)).toBeNull()
})

it.each([false, true])('keeps the active legacy sign-in handoff after cancellation and reload (session quota: %s)', async (full) => {
  const path = '/installations/quiet-cedar/chats'
  const location = new URL(`https://cairn.test${path}?draft=retry-sample`)
  const history = {
    state: null,
    replaceState: vi.fn((state, _title, url?) => {
      history.state = state
      if (url)
        location.href = url
    }),
  }
  vi.stubGlobal('window', { location, history })
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  if (full)
    vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('Storage full', 'QuotaExceededError') })

  captureLegacyDraft()
  const firstReturn = legacyDraftSignInReturnPath(new URL(location.href))
  const staleKey = `cairn-legacy-draft-handoff:${crypto.randomUUID()}`
  localStorage.setItem(staleKey, JSON.stringify({ path, text: 'Stale', expiresAt: Date.now() - 1 }))
  const otherTabKey = `cairn-legacy-draft-handoff:${crypto.randomUUID()}`
  localStorage.setItem(otherTabKey, JSON.stringify({ path, text: 'Other tab', expiresAt: Date.now() + 60000 }))
  const cancelled = new URL(firstReturn, location.origin)
  cancelled.searchParams.set('sign_in_error', 'oauth')
  location.href = cancelled.href
  captureLegacyDraft()
  forgetLegacyAccountDrafts(undefined, { preserveIncoming: true })
  expect(localStorage.getItem(staleKey)).toBeNull()

  location.searchParams.delete('sign_in_error')
  expect(location.searchParams.has(legacyDraftHandoffParam)).toBe(false)
  expect(JSON.stringify(history.state)).not.toContain('retry-sample')
  vi.resetModules()
  const reload = await import('../src/legacy-draft-location')
  reload.captureLegacyDraft()
  reload.forgetLegacyAccountDrafts(undefined, { preserveIncoming: true })
  const retryReturn = reload.legacyDraftSignInReturnPath(new URL(location.href))
  expect(retryReturn).toBe(firstReturn)
  expect(retryReturn).not.toContain('retry-sample')
  location.href = new URL(retryReturn, location.origin).href
  reload.captureLegacyDraft()
  reload.restoreLegacyDraft('account-id')
  expect(reload.takeLegacyDraft(path)).toBe('retry-sample')
  expect(history.state).toEqual({ cairnLegacyDraftHandoffId: undefined })
  expect(sessionStorage.length + localStorage.length).toBe(1)
  expect(localStorage.getItem(otherTabKey)).not.toBeNull()
})

it('only sends the origin as the referrer for Beacon account requests', async () => {
  const { beaconAccountFetch } = await import('../src/beacon-account-fetch')
  const fetch = vi.fn().mockResolvedValue(new Response())
  vi.stubGlobal('fetch', fetch)

  await beaconAccountFetch('/api/account/session', { credentials: 'same-origin' })

  expect(fetch).toHaveBeenCalledWith('/api/account/session', {
    credentials: 'same-origin',
    referrerPolicy: 'origin',
  })
})

it.each([false, true])('recovers the sign-in handoff from the departing history entry after Back and reload (session quota: %s)', async (full) => {
  const path = '/installations/quiet-cedar/chats'
  const url = new URL(`https://cairn.test${path}?draft=sample`)
  const history = {
    state: { position: 2 },
    replaceState(state: { position: number }, _title: string, href?: string) {
      this.state = state
      if (href)
        url.href = href
    },
  }
  vi.stubGlobal('window', { location: url, history })
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  if (full)
    vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('Storage full', 'QuotaExceededError') })

  captureLegacyDraft()
  const callback = legacyDraftSignInReturnPath(new URL(url))
  const id = new URL(callback, url.origin).searchParams.get(legacyDraftHandoffParam)
  expect(id).toMatch(/^[a-f0-9-]{36}$/)
  expect(history.state).toEqual({ position: 2, cairnLegacyDraftHandoffId: id })
  expect(url.search).toBe('')

  vi.resetModules()
  const reloaded = await import('../src/legacy-draft-location')
  reloaded.captureLegacyDraft()
  reloaded.forgetLegacyAccountDrafts(undefined, { preserveIncoming: true })
  expect(reloaded.legacyDraftSignInReturnPath(new URL(url))).toBe(callback)
  reloaded.restoreLegacyDraft('account-id')
  expect(reloaded.takeLegacyDraft(path)).toBe('sample')
})

function storage(full = false) {
  const entries = new Map<string, string>()
  return {
    get length() { return entries.size },
    key: (index: number) => [...entries.keys()][index] ?? null,
    getItem: (key: string) => entries.get(key) ?? null,
    setItem(key: string, value: string) {
      if (full)
        throw new DOMException('Storage full', 'QuotaExceededError')
      entries.set(key, value)
    },
    removeItem: (key: string) => entries.delete(key),
  }
}

it('carries only an opaque ID through a path-based OAuth return', () => {
  const path = '/installations/quiet-cedar/chats'
  const initial = new URL(`https://cairn.test${path}?draft=Private%20sample&bookmark=yes#reply`)
  const history = {
    state: null,
    replaceState: vi.fn((_state, _title, url) => { window.location.href = url }),
  }
  vi.stubGlobal('window', { location: initial, history })
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  captureLegacyDraft()

  const returned = legacyDraftSignInReturnPath(new URL(window.location.href))
  const callback = new URL(returned, initial.origin)
  expect(callback.pathname).toBe(path)
  expect(callback.hash).toBe('#reply')
  expect(callback.searchParams.get('bookmark')).toBe('yes')
  expect(callback.searchParams.get(legacyDraftHandoffParam)).toMatch(/^[a-f0-9-]{36}$/)
  expect(decodeURIComponent(returned)).not.toContain('Private sample')
  expect(returned).not.toContain('draft=')

  vi.stubGlobal('window', { location: callback, history })
  captureLegacyDraft()
  expect(window.location.search).toBe('?bookmark=yes')
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(path)).toBe('Private sample')
  expect(takeLegacyDraft(path)).toBeUndefined()
})

it.each([false, true])('restores a legacy draft once after signing in with a clean return URL (session quota: %s)', async (full) => {
  vi.resetModules()
  const origin = 'https://quiet-cedar.cairn.test'
  const source = new URL(`${origin}/chats?draft=Example#reply`)
  const replaceState = vi.fn()
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  if (full)
    vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('Storage full', 'QuotaExceededError') })

  vi.stubGlobal('document', { getElementById: () => ({ getAttribute: (name: string) => name === 'data-beacon-origin' ? 'https://cairn.test' : 'true' }) })
  const { sanitizeWorkspaceReturnUrl, workspaceReturn } = await import('../src/beacon-location')
  vi.stubGlobal('window', { location: source, history: { state: null, replaceState } })
  captureLegacyDraft()
  const target = sanitizeWorkspaceReturnUrl(source)
  forwardLegacyDraft(target)
  expect(target.href).not.toContain('Example')
  expect(target.hash).toBe('#reply')
  expect(target.searchParams.get(legacyDraftHandoffParam)).toMatch(/^[a-f0-9-]{36}$/)
  const installations = [{ id: 'id', slug: 'quiet-cedar' }]
  expect(workspaceReturn(target.href, installations)).toBe(target.href)
  expect(workspaceReturn(target.href, [])).toBeUndefined()

  vi.stubGlobal('window', { location: new URL('/chats', target), history: { state: null, replaceState } })
  captureLegacyDraft()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft('/chats')).toBeUndefined()

  vi.stubGlobal('window', { location: target, history: { state: null, replaceState } })
  captureLegacyDraft()
  expect(replaceState).toHaveBeenLastCalledWith({
    cairnLegacyDraftHandoffId: target.searchParams.get(legacyDraftHandoffParam),
  }, '', `${origin}/chats#reply`)
  expect(takeLegacyDraft(target.pathname)).toBeUndefined()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(target.pathname)).toBe('Example')
  expect(sessionStorage.length + localStorage.length).toBe(0)
  captureLegacyDraft()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(target.pathname)).toBeUndefined()
})

it.each(['expired', 'other chat'])('discards a legacy sign-in handoff that is %s', (condition) => {
  const source = new URL('https://quiet-cedar.cairn.test/chats?draft=Example')
  const target = new URL('/chats', source)
  const replaceState = vi.fn()
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('window', { location: source, history: { state: null, replaceState } })
  captureLegacyDraft()
  forwardLegacyDraft(target)
  if (condition === 'expired') {
    const key = sessionStorage.key(0)!
    const saved = JSON.parse(sessionStorage.getItem(key)!)
    sessionStorage.setItem(key, JSON.stringify({ ...saved, expiresAt: Date.now() - 1 }))
  }
  else {
    target.pathname = '/chats/other'
  }

  vi.stubGlobal('window', { location: target, history: { state: null, replaceState } })
  captureLegacyDraft()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(target.pathname)).toBeUndefined()
  expect(sessionStorage.length + localStorage.length).toBe(0)
})

it('rejects a pending legacy handoff on an installation after the account signs out on Beacon', () => {
  const source = new URL('https://quiet-cedar.cairn.test/chats?draft=Example')
  const target = new URL('/chats', source)
  const history = { state: null, replaceState: vi.fn() }
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('document', { cookie: '' })
  vi.stubGlobal('window', { location: source, history })
  captureLegacyDraft()
  forwardLegacyDraft(target)
  expect(target.searchParams.has(legacyDraftHandoffParam)).toBe(true)

  const installationStorage = localStorage
  vi.stubGlobal('localStorage', storage())
  rotateDraftGeneration('account-id', 'https://cairn.test')
  vi.stubGlobal('localStorage', installationStorage)
  vi.stubGlobal('window', { location: target, history })
  captureLegacyDraft()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft('/chats')).toBeUndefined()
  expect(sessionStorage.length + localStorage.length).toBe(0)
})

it('leaves cross-origin draft contents for the mailbox and preserves the destination URL', () => {
  const source = new URL('https://cairn.test/installations/uuid/chats?draft=Example')
  const target = new URL('https://quiet-cedar.cairn.test/chats#reply')
  vi.stubGlobal('window', { location: source, history: { state: null, replaceState: vi.fn() } })
  captureLegacyDraft()
  forwardLegacyDraft(target)
  expect(target.href).toBe('https://quiet-cedar.cairn.test/chats#reply')
  expect(legacyDraftForNavigation(target)).toEqual({ path: '/chats', text: 'Example' })
})

it.each(['account-id', 'foreign-account'])('keeps canonical same-origin navigation clean and scoped to the current account: %s', (accountId) => {
  const source = new URL('https://cairn.test/installations/uuid/chats?draft=Example')
  const target = new URL('/installations/quiet-cedar/chats#reply', source)
  const history = { state: null, replaceState: vi.fn() }
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('window', { location: source, history })
  captureLegacyDraft()
  forwardLegacyDraft(target, 'account-id')
  expect(target.href).toBe('https://cairn.test/installations/quiet-cedar/chats#reply')

  vi.stubGlobal('window', { location: target, history })
  captureLegacyDraft()
  restoreLegacyDraft(accountId)
  expect(takeLegacyDraft(target.pathname)).toBe(accountId === 'account-id' ? 'Example' : undefined)
  expect(sessionStorage.length).toBe(0)
})

it('invalidates pending legacy sign-in handoffs when their conversation is permanently deleted', async () => {
  const { forgetConversationDrafts, reconcileMissingConversationDrafts } = await import('../src/workspace-drafts')
  const path = '/chats/chat-deleted'
  const source = new URL(`https://quiet-cedar.cairn.test${path}?draft=Deleted+draft`)
  const target = new URL(path, source)
  const history = {
    state: null as Record<string, unknown> | null,
    replaceState: vi.fn((state) => {
      history.state = state
    }),
  }
  vi.stubGlobal('sessionStorage', storage())
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('window', { location: source, history })

  // Direct permanent deletion scrubs stored handoffs and blocks restoration via tombstone.
  captureLegacyDraft()
  forwardLegacyDraft(target)
  forgetConversationDrafts('installation', 'chat-deleted', 'deleted-slug')
  vi.stubGlobal('window', { location: target, history })
  captureLegacyDraft()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(path)).toBeUndefined()

  // Remote permanent deletion is also discovered and scrubbed by list reconciliation.
  const remotePath = '/chats/remote-deleted'
  const remoteSource = new URL(`https://quiet-cedar.cairn.test${remotePath}?draft=Remote+deleted`)
  const remoteTarget = new URL(remotePath, remoteSource)
  vi.stubGlobal('window', { location: remoteSource, history: { state: null, replaceState: vi.fn() } })
  captureLegacyDraft()
  forwardLegacyDraft(remoteTarget)
  const scope = { accountId: 'account-id', installationId: 'installation' }
  const confirmed = vi.fn(async (id: string) => id === 'remote-deleted')
  await reconcileMissingConversationDrafts(scope, [], confirmed, new AbortController().signal)
  expect(confirmed).toHaveBeenCalledWith('remote-deleted')

  vi.stubGlobal('window', { location: remoteTarget, history: { state: null, replaceState: vi.fn() } })
  captureLegacyDraft()
  restoreLegacyDraft('account-id')
  expect(takeLegacyDraft(remotePath)).toBeUndefined()
})

it('does not query or erase another installation’s legacy handoff in a path-based deployment', async () => {
  const { forgetConversationDrafts, reconcileMissingConversationDrafts } = await import('../src/workspace-drafts')
  const betaPath = '/installations/beta/chats/shared-chat'
  const betaSource = new URL(`https://cairn.test${betaPath}?draft=Beta+unsent+draft`)
  const betaTarget = new URL(betaPath, betaSource)
  const history = {
    state: null as Record<string, unknown> | null,
    replaceState: vi.fn((state) => {
      history.state = state
    }),
  }

  // Session storage is full so beta's sign-in handoff lives in shared localStorage.
  vi.stubGlobal('sessionStorage', storage(true))
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('window', { location: betaSource, history })
  captureLegacyDraft()
  forwardLegacyDraft(betaTarget)

  // Another tab opens installation alpha in the same origin and reconciles / deletes a same-named chat.
  vi.stubGlobal('window', { location: new URL('https://cairn.test/installations/alpha/chats'), history: { state: null, replaceState: vi.fn() } })
  const alphaScope = { accountId: 'account-id', installationId: 'alpha-id', installationSlug: 'alpha' }
  const confirmed = vi.fn(async () => true)
  await reconcileMissingConversationDrafts(alphaScope, [], confirmed, new AbortController().signal)
  expect(confirmed).not.toHaveBeenCalled()

  forgetConversationDrafts('alpha-id', 'shared-chat', undefined, 'alpha')

  // Beta's tab completes sign-in and recovers its draft intact.
  vi.stubGlobal('window', { location: betaTarget, history })
  captureLegacyDraft()
  restoreLegacyDraft('account-id', 'beta-id', 'beta')
  expect(takeLegacyDraft(betaPath, 'beta-id', 'beta')).toBe('Beta unsent draft')
})
