import { readFileSync } from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'
import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import * as vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'

// Run the actual navigation and transport together, with only the draft handoff held.
async function navigationSetup() {
  vi.resetModules()
  const location = Object.assign(new URL('https://cairn.test/installations/install/mcps/callback?code=fixture-code#return'), { assign: vi.fn() })
  vi.stubGlobal('window', Object.assign(new EventTarget(), { location }))
  vi.stubGlobal('document', Object.assign(new EventTarget(), {
    getElementById: () => ({ hasAttribute: () => true }),
    hidden: false,
  }))
  vi.stubGlobal('navigator', { onLine: true })

  class Peer {
    createDataChannel() { return Object.assign(new EventTarget(), { close() {} }) }
    async createOffer() { return { sdp: `v=0\r\na=fingerprint:sha-256 ${'AA:'.repeat(31)}AA\r\n` } }
    close() {}
  }

  vi.stubGlobal('RTCPeerConnection', Peer)
  const installation = {
    id: 'install',
    slug: 'quiet-cedar',
    name: 'Installation',
    online: true,
    role: 'owner',
  }
  const account = {
    authenticated: true,
    account: { id: 'account' },
    csrf: 'fixture',
    installations: [installation],
  }
  let failAvailability = false
  const fetch = vi.fn(async (path: string) => {
    if (path === '/api/installations' && failAvailability)
      throw new Error('transient')
    if (path === '/api/account/session')
      return Response.json(account)
    if (path === '/api/installations')
      return Response.json([installation])
    return Response.json({ available: false })
  })
  vi.stubGlobal('fetch', fetch)
  const api = await import('../src/api')
  const beaconSession = await import('../src/beacon-session')
  const workspaceDrafts = await import('../src/workspace-drafts')
  const transfer = Promise.withResolvers<string | undefined>()
  const handoff = vi.fn(() => transfer.promise)
  const imports: Record<string, any> = {
    'vue': {
      ...vue,
      onMounted() {},
      provide() {},
    },
    'vue-router': { useRouter: () => ({}) },
    './analytics': {
      analytics: {
        attachRouter: () => () => {},
        configure() {},
        identify() {},
        reset() {},
        resetIfIdentified() {},
        setContext() {},
        track() {},
        trackScreen() {},
        trackRoute() {},
      },
    },
    './api': api,
    './beacon-session': beaconSession,
    './beacon-location': {
      beaconOrigin: location.origin,
      centralAccount: true,
      installationRoute: 'install',
      installationHost: '',
      installationSubdomains: true,
      installationUrl: (_slug: string, path: string) => new URL(path, 'https://quiet-cedar.cairn.test').href,
      workspaceReturn() {},
    },
    './client-performance': {
      clientPerformance: {
        capture() {},
        begin() {},
        probe() {},
        measure: (_name: string, read: () => unknown) => read(),
      },
    },
    './client-performance-runtime': { startClientPerformance: () => ({ stop() {} }) },
    './draft-transfer': { transferInstallationDrafts: handoff, transferParameter: 'cairn_draft_transfer' },
    './navigation-focus': { useBusyFocus() {} },
    './workspace-drafts': workspaceDrafts,
  }
  const run = (source: string) => {
    const code = ts.transpileModule(source, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText
    const exports: any = {}
    vm.runInNewContext(code, {
      exports,
      URL,
      URLSearchParams,
      Error,
      AbortController,
      window,
      document,
      fetch,
      setTimeout,
      clearTimeout,
      require: (path: string) => imports[path] ?? {},
    })
    return exports
  }

  const read = (file: string) => readFileSync(new URL(`../src/${file}`, import.meta.url), 'utf8')
  const { useInstallationAvailability } = run(read('installation-availability.ts'))
  let refreshAvailability!: () => Promise<void>
  imports['./installation-availability'] = {
    useInstallationAvailability(session: unknown) {
      const availability = useInstallationAvailability(session)
      refreshAvailability = availability.refreshAvailability
      return availability
    },
  }
  const exports = run(compileScript(parse(read('BeaconApp.vue')).descriptor, { id: 'installation-navigation-test' }).content)
  const scope = vue.effectScope()
  const page = scope.run(() => exports.default.setup({}, { expose() {} }))
  await page.loadSession()
  const authorizations = () => fetch.mock.calls.filter(([path]) => path.endsWith('/direct/authorize'))
  const availability = () => fetch.mock.calls.filter(([path]) => path === '/api/installations')
  const destination = 'https://quiet-cedar.cairn.test/mcps/callback?code=fixture-code#return'
  return {
    ...api,
    page,
    refreshAvailability,
    fetch,
    authorizations,
    availability,
    failPolls(value: boolean) { failAvailability = value },
    handoff,
    transfer,
    destination,
    location,
    scope,
  }
}

afterEach(async () => {
  const { state } = await import('../src/api')
  state.authenticated = false
  vi.unstubAllGlobals()
})

it('keeps direct authorization stopped while canonical navigation waits for browser drafts', async () => {
  const fixture = await navigationSetup()
  try {
    await vue.nextTick()
    await new Promise(resolve => setTimeout(resolve, 0))
    expect(fixture.handoff).toHaveBeenCalledWith('install', 'quiet-cedar', 'account')
    expect(fixture.authorizations()).toEqual([])
    expect(fixture.state.redirecting).toBe(true)
    expect(fixture.location.assign).not.toHaveBeenCalled()
    fixture.transfer.resolve('opaque-handoff')
    const destination = new URL(fixture.destination)
    destination.searchParams.set('cairn_draft_transfer', 'opaque-handoff')
    await vi.waitFor(() => expect(fixture.location.assign).toHaveBeenCalledWith(destination.href))
    expect(fixture.authorizations()).toEqual([])
  }
  finally {
    fixture.transfer.resolve(undefined)
    await vue.nextTick()
    fixture.scope.stop()
  }
})

it('resumes direct authorization and availability polls if the draft handoff fails before navigation', async () => {
  const fixture = await navigationSetup()
  try {
    expect(fixture.availability()).toEqual([])
    fixture.transfer.reject(new Error('Draft handoff failed'))
    await vi.waitFor(() => expect(fixture.page.navigationPending.value).toBe(false))
    expect(fixture.state.redirecting).toBe(false)
    expect(fixture.page.error.value).toBe('Draft handoff failed')
    expect(fixture.location.assign).not.toHaveBeenCalled()
    await vi.waitFor(() => expect(fixture.authorizations()).toHaveLength(1))
    expect(fixture.availability()).toHaveLength(1)
  }
  finally {
    fixture.scope.stop()
  }
})

it.each(['Private palette phrase', ''])('marks a keyboard conversation destination and waits for opaque transfer when it has text (%j)', async (text) => {
  vi.resetModules()
  const location = new URL('https://cairn.test/installations/quiet-cedar/settings/account')
  vi.stubGlobal('window', { location })
  vi.stubGlobal('document', { getElementById: () => ({ getAttribute: (name: string) => name === 'data-beacon-subdomains' ? 'true' : null }) })
  const redirect = vi.fn()
  const transfer = Promise.withResolvers<string>()
  const handoff = vi.fn(() => transfer.promise)
  vi.doMock('../src/api', () => ({
    installationRoute: 'quiet-cedar',
    state: {
      authenticated: true,
      ready: true,
      accountId: 'account',
      installationId: 'install',
    },
    redirect,
  }))
  vi.doMock('../src/draft-transfer', () => ({ transferInstallationDrafts: handoff, transferParameter: 'cairn_draft_transfer' }))

  try {
    const { startConversationFromCentralAccount } = await import('../src/router')
    const navigating = startConversationFromCentralAccount(text, true)
    const expected = new URL('https://quiet-cedar.cairn.test/chats?cairn_workspace_keyboard=destination#new-message')
    if (text) {
      expect(handoff).toHaveBeenCalledWith('install', 'quiet-cedar', 'account', { conversationText: text })
      expect(redirect).not.toHaveBeenCalled()
      transfer.resolve('opaque-handoff')
      expected.searchParams.set('cairn_draft_transfer', 'opaque-handoff')
    }
    else {
      expect(handoff).not.toHaveBeenCalled()
    }

    expect(await navigating).toBe(true)
    expect(redirect).toHaveBeenCalledExactlyOnceWith(expected.href)
  }
  finally {
    vi.doUnmock('../src/api')
    vi.doUnmock('../src/draft-transfer')
    vi.unstubAllGlobals()
    vi.resetModules()
  }
})

it('marks keyboard settings destinations leaving central Account without marking pointer clicks', async () => {
  vi.resetModules()
  const location = new URL('https://cairn.test/installations/quiet-cedar/settings/account')
  vi.stubGlobal('window', { location })
  vi.stubGlobal('document', { getElementById: () => ({ getAttribute: (name: string) => name === 'data-beacon-subdomains' ? 'true' : null }) })
  vi.doMock('../src/api', () => ({
    installationRoute: 'quiet-cedar',
    state: {
      authenticated: true,
      ready: true,
      accountId: 'account',
      installationId: 'install',
    },
    redirect: vi.fn(),
  }))

  try {
    const { workspaceNavigationTarget } = await import('../src/router')
    const resolved = {
      path: '/connections',
      fullPath: '/connections',
      query: {},
      hash: '',
    } as any
    expect(workspaceNavigationTarget(resolved, true)).toEqual({
      path: '/connections',
      query: { cairn_workspace_keyboard: 'destination' },
      hash: '',
    })
    expect(workspaceNavigationTarget(resolved, false)).toBe('/connections')
  }
  finally {
    vi.doUnmock('../src/api')
    vi.unstubAllGlobals()
    vi.resetModules()
  }
})

it('does not drop an online installation on one failed Beacon status check', async () => {
  const fixture = await navigationSetup()
  try {
    fixture.transfer.reject(new Error('Stay here'))
    await vi.waitFor(() => expect(fixture.availability()).toHaveLength(1))
    expect(fixture.state.installationOnline).toBe(true)
    fixture.failPolls(true)
    await fixture.refreshAvailability()
    expect(fixture.state.installationOnline).toBe(true)
    Object.assign(document, { hidden: true })
    fixture.page.session.value = { ...fixture.page.session.value }
    await vi.waitFor(() => expect(fixture.state.redirecting).toBe(false))
    Object.assign(document, { hidden: false })
    await fixture.refreshAvailability()
    expect(fixture.state.installationOnline).toBe(true)
    await fixture.refreshAvailability()
    expect(fixture.state.installationOnline).toBe(false)
    fixture.failPolls(false)
    await fixture.refreshAvailability()
    expect(fixture.state.installationOnline).toBe(true)
    fixture.fetch.mockResolvedValueOnce(Response.json([{ id: 'install', online: false }]))
    await fixture.refreshAvailability()
    expect(fixture.state.installationOnline).toBe(false)
  }
  finally {
    fixture.scope.stop()
  }
})

it('reschedules availability when an unresponsive Beacon poll times out', async () => {
  vi.useFakeTimers()
  const fixture = await navigationSetup()
  try {
    fixture.transfer.reject(new Error('Stay here'))
    await vi.waitFor(() => expect(fixture.availability()).toHaveLength(1))
    let signal: AbortSignal | undefined
    fixture.fetch.mockImplementationOnce((...args: any[]) => new Promise((_resolve, reject) => {
      signal = args[1].signal
      signal!.addEventListener('abort', () => reject(signal!.reason))
    }))
    const pending = fixture.refreshAvailability()
    await vi.advanceTimersByTimeAsync(10000)
    expect(signal?.aborted).toBe(true)
    await pending
    await vi.advanceTimersByTimeAsync(6000)
    expect(fixture.availability()).toHaveLength(3)
  }
  finally {
    fixture.scope.stop()
    vi.useRealTimers()
  }
})
