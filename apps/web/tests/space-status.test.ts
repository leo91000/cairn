import type { Account, Accounts } from '../../../packages/contracts/accounts'
import type { McpView } from '../../../packages/contracts/mcp'
import type { ExecutionNode } from '../../../packages/contracts/nodes'
import type { Catalog, PluginConnection, PluginEntry } from '../src/plugins'
import type { Fil, FilItem } from '../src/signal'
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import {
  createRenderer,
  effectScope,
  nextTick,
  shallowRef,
} from 'vue'
import { api, checkResourceList, state } from '../src/api'
import {
  awaitedProviders,
  connectionsNote,
  machinesNote,
  pluginNeedsOwner,
  projectsNote,
  shareSpaceRead,
  skillsNote,
  useSpaceNotes,
} from '../src/space-status'

vi.mock('../src/api', async () => {
  const { reactive } = await import('vue')
  return {
    api: vi.fn(),
    checkResourceList: vi.fn(),
    listKnown: () => true,
    state: reactive({
      authenticated: true,
      accountId: 'me',
      installationId: 'first',
      installationRole: 'owner',
      projects: [],
      skills: [],
      mcps: [],
      agents: [],
    }),
  }
})

const empty: Fil = {
  forYou: [],
  live: [],
  waiting: [],
  recent: [],
}

function account(overrides: Partial<Account> = {}) {
  return {
    id: 'account',
    provider: 'codex',
    state: 'ready',
    status: 'ready',
    ...overrides,
  } as Account
}

const accounts = (list: Account[], required: Accounts['required'] = []): Accounts => ({ accounts: list, signIn: null, required })

function connection(overrides: Partial<PluginConnection> = {}) {
  return {
    id: 'connection',
    pluginId: 'discord',
    enabled: true,
    requests: [],
    status: { state: 'connected' },
    ...overrides,
  } as unknown as PluginConnection
}

const catalog = (packages: Partial<PluginEntry>[] = [], connections: PluginConnection[] = []) => ({ packages, capabilities: [], connections } as unknown as Catalog)

function mcp(overrides: Partial<McpView> = {}) {
  return {
    enabled: true,
    state: 'connected',
    auth: 'none',
    ...overrides,
  } as McpView
}

function node(overrides: Partial<ExecutionNode> = {}) {
  return {
    id: 'node',
    name: 'Workstation',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    capabilities: { backend: 'firecracker', kvm: true },
    limits: { cpu: 4, memoryMiB: 8192, diskMiB: 51200 },
    slots: 4,
    executionReady: true,
    runtimeId: 'runtime',
    lastSeen: 0,
    occupiedSlots: 1,
    availableSlots: 3,
    agents: [{ id: 'agent', name: 'Main agent', allNodes: false }],
    staleDisks: { count: 0, diskMiB: 0 },
    storage: { reserveMiB: 0, reservePercent: 0 },
    ...overrides,
  } as unknown as ExecutionNode
}

describe('what each place of the space says', () => {
  it('counts the projects agents are working in, each once', () => {
    // One that waits for a free runner is not worked on yet.
    const live = [
      { kind: 'running', projectId: 'a' },
      { kind: 'running', projectId: 'a' },
      { kind: 'running', projectId: 'b' },
      { kind: 'running', projectId: null },
      { kind: 'queued', projectId: 'c' },
    ] as FilItem[]

    expect(projectsNote([1, 2, 3], empty)).toEqual({ text: '3' })
    expect(projectsNote([1, 2, 3], { ...empty, live })).toEqual({ text: '3, 2 at work' })
  })

  it('says how many skills cannot be used', () => {
    expect(skillsNote([{ valid: true }, { valid: true }])).toEqual({ text: '2' })
    expect(skillsNote([{ valid: true }, { valid: false }])).toEqual({ text: '2, 1 to fix', tone: 'warning' })
  })

  it('says how many connections wait for a sign-in, or for something else', () => {
    const reconnect = account({ status: 'reconnect' })

    expect(connectionsNote(accounts([account(), reconnect]), catalog(), [], [])).toEqual({ text: '1 needs a sign-in', tone: 'danger' })
    expect(connectionsNote(accounts([account({ status: 'signIn' }), reconnect]), catalog(), [], [])).toEqual({ text: '2 need a sign-in', tone: 'danger' })
    expect(connectionsNote(accounts([reconnect]), catalog([{ id: 'discord', status: 'invalid' }]), [], [])).toEqual({ text: '2 need you', tone: 'danger' })
    expect(connectionsNote(accounts([account()]), catalog(), [mcp({ state: 'error' })], [])).toEqual({ text: '1 needs you', tone: 'danger' })
  })

  it('does not ask to sign in where a key has to be replaced', () => {
    const key = account({ provider: 'opencode', status: 'reconnect' })

    expect(connectionsNote(accounts([key]), catalog(), [], [])).toEqual({ text: '1 needs you', tone: 'danger' })
  })

  it('counts a coding agent without any account once, and only when an agent uses it', () => {
    const none = accounts([], ['codex', 'claude'])

    expect(awaitedProviders(none, [{ provider: 'claude' }], [])).toEqual(['claude'])
    expect(connectionsNote(none, catalog(), [], [{ provider: 'claude' }])).toEqual({ text: '1 needs you', tone: 'danger' })
    expect(connectionsNote(none, catalog(), [], [])).toEqual({ text: '0 accounts, 0 tools' })

    // The account that must sign in again is the one the coding agent waits for.
    const again = accounts([account({ provider: 'claude', status: 'reconnect' })], ['claude'])
    expect(connectionsNote(again, catalog(), [], [{ provider: 'claude' }])).toEqual({ text: '1 needs a sign-in', tone: 'danger' })
  })

  it('counts the coding agent a conversation waits for, even when no agent uses it by default', () => {
    const none = accounts([], ['codex', 'claude', 'opencode'])
    const agents = [{ provider: 'codex' as const }]

    expect(awaitedProviders(none, agents, [{ status: 'queued', accountRequired: 'claude' }])).toEqual(['codex', 'claude'])
    expect(awaitedProviders(none, agents, [{ status: 'running', execution: { accountRequired: 'opencode' } }])).toEqual(['codex', 'opencode'])
    // A finished conversation waits for nothing.
    expect(awaitedProviders(none, agents, [{ status: 'cancelled', accountRequired: 'claude' }])).toEqual(['codex'])
    expect(connectionsNote(accounts([account()], ['claude']), catalog(), [], agents, [{ status: 'queued', accountRequired: 'claude' }])).toEqual({ text: '1 needs you', tone: 'danger' })
  })

  it('counts the accounts and the tools in use when nothing waits', () => {
    const plugins = catalog([{ id: 'discord', status: 'active' }, { id: 'slack', status: 'active' }], [connection(), connection({ id: 'other' })])

    expect(connectionsNote(accounts([account()]), plugins, [mcp()], [])).toEqual({ text: '1 account, 2 tools' })
  })

  it('does not call the connections fine when one of them could not be read', () => {
    expect(connectionsNote(undefined, catalog(), [], [])).toBeUndefined()
    expect(connectionsNote(accounts([]), undefined, [], [])).toBeUndefined()
    expect(connectionsNote(accounts([]), catalog(), undefined, [])).toBeUndefined()
    expect(connectionsNote(accounts([], ['codex']), catalog(), [], undefined)).toBeUndefined()
    // What is known to wait is still said.
    expect(connectionsNote(accounts([account({ status: 'reconnect' })]), undefined, undefined, [])?.tone).toBe('danger')
  })

  it('knows a plugin that waits for its owner', () => {
    const entry = { id: 'discord', status: 'active' } as PluginEntry

    expect(pluginNeedsOwner(entry, [connection()])).toBe(false)
    expect(pluginNeedsOwner({ ...entry, status: 'needs_approval' }, [])).toBe(true)
    expect(pluginNeedsOwner(entry, [connection({ requests: [{}] as PluginConnection['requests'] })])).toBe(true)
    expect(pluginNeedsOwner(entry, [connection({ status: { state: 'disconnected', message: null } })])).toBe(true)
    // A connection its owner paused, and another plugin's problem, ask for nothing here.
    expect(pluginNeedsOwner(entry, [connection({ enabled: false, status: { state: 'disconnected', message: null } })])).toBe(false)
    expect(pluginNeedsOwner(entry, [connection({ pluginId: 'slack', status: { state: 'disconnected', message: null } })])).toBe(false)
  })

  it('says how full the machines are, and which need someone', () => {
    expect(machinesNote([], null, {})).toEqual({ text: 'None yet' })
    expect(machinesNote([node()], null, {}, 0)).toEqual({ text: '1, 1 of 4 slots taken' })
    expect(machinesNote([node(), node({ id: 'other', status: 'offline' })], null, {}, 3_600_000)).toMatchObject({ text: '2, 1 needs you', tone: 'danger' })
  })
})

describe('the notes beside a page', () => {
  const paths = () => vi.mocked(api).mock.calls.map(call => String(call[0]))

  beforeEach(() => {
    vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }))
    vi.mocked(api).mockImplementation(async (path: string) => {
      if (path.includes('nodes'))
        return [node()]
      return path.includes('plugin') ? catalog() : accounts([account()])
    })
  })

  afterEach(() => {
    vi.mocked(api).mockReset()
    vi.unstubAllGlobals()
    Object.assign(state, { installationId: 'first', installationRole: 'owner' })
  })

  it('reads nothing while the list is hidden, and starts when it shows', async () => {
    const effect = effectScope()
    const active = shallowRef(false)
    const notes = effect.run(() => useSpaceNotes(active, shallowRef(empty)))!
    await nextTick()
    await nextTick()
    expect(api).not.toHaveBeenCalled()

    active.value = true
    await vi.waitFor(() => expect(notes.value['/connections']).toEqual({ text: '1 account, 0 tools' }))
    expect(notes.value['/nodes']?.text).toContain('slots taken')
    expect(checkResourceList).toHaveBeenCalledWith('mcps', { quiet: true })
    effect.stop()
  })

  it('opens again on what it has just read, then reads everything soon after', async () => {
    vi.useFakeTimers()
    const effect = effectScope()
    const active = shallowRef(true)
    const notes = effect.run(() => useSpaceNotes(active, shallowRef(empty)))!
    await vi.advanceTimersByTimeAsync(1_000)
    expect(paths()).toHaveLength(3)

    for (let visit = 0; visit < 3; visit++) {
      active.value = false
      await vi.advanceTimersByTimeAsync(500)
      active.value = true
      await vi.advanceTimersByTimeAsync(500)
    }

    expect(paths()).toHaveLength(3)
    expect(checkResourceList).toHaveBeenCalledTimes(1)
    expect(notes.value['/nodes']?.text).toContain('slots taken')

    await vi.advanceTimersByTimeAsync(10_000)
    expect(paths()).toHaveLength(6)
    expect(checkResourceList).toHaveBeenCalledTimes(2)

    active.value = false
    await vi.advanceTimersByTimeAsync(6_000)
    active.value = true
    await vi.advanceTimersByTimeAsync(500)
    expect(paths()).toHaveLength(9)

    // Another installation never opens on the previous one's readings.
    Object.assign(state, { installationId: 'second' })
    await vi.advanceTimersByTimeAsync(500)
    expect(paths()).toHaveLength(12)
    effect.stop()
    vi.useRealTimers()
  })

  it('stops for good when the workspace closes while it reads', async () => {
    vi.useFakeTimers()
    let answer: () => void = () => {}
    vi.mocked(api).mockImplementation((path: string) => new Promise((resolve) => {
      if (path.includes('nodes'))
        answer = () => resolve([node()])
      else
        resolve(path.includes('plugin') ? catalog() : accounts([account()]))
    }))
    const effect = effectScope()
    effect.run(() => useSpaceNotes(shallowRef(true), shallowRef(empty)))
    await vi.waitFor(() => expect(paths().some(path => path.includes('nodes'))).toBe(true))
    effect.stop()
    answer()
    vi.mocked(api).mockClear()

    await vi.advanceTimersByTimeAsync(180_000)
    expect(api).not.toHaveBeenCalled()
    vi.useRealTimers()
  })

  it('judges the machines on readings as close as those of their page', async () => {
    vi.useFakeTimers()
    // The built-in runner answers every listing but those of a given moment.
    let lastSeen = Date.now()
    let silent = false
    vi.mocked(api).mockImplementation(async (path: string) => {
      if (!path.includes('nodes'))
        return path.includes('plugin') ? catalog() : accounts([account()])
      if (!silent)
        lastSeen = Date.now()
      return [node({ local: true, lastSeen })]
    })
    const effect = effectScope()
    const active = shallowRef(true)
    const notes = effect.run(() => useSpaceNotes(active, shallowRef(empty)))!
    await vi.advanceTimersByTimeAsync(30_000)
    expect(notes.value['/nodes']?.text).toBe('1, 1 of 4 slots taken')

    // One missed answer is not a lost runner, and the rest is still read once a minute.
    silent = true
    await vi.advanceTimersByTimeAsync(10_000)
    silent = false
    await vi.advanceTimersByTimeAsync(10_000)
    expect(notes.value['/nodes']?.text).toBe('1, 1 of 4 slots taken')
    expect(paths().filter(path => path.includes('plugin'))).toHaveLength(1)

    // Two silences with nobody watching in between are not one long silence.
    silent = true
    await vi.advanceTimersByTimeAsync(20_000)
    active.value = false
    await vi.advanceTimersByTimeAsync(600_000)
    active.value = true
    await vi.advanceTimersByTimeAsync(20_000)
    expect(notes.value['/nodes']?.text).toBe('1, 1 of 4 slots taken')

    await vi.advanceTimersByTimeAsync(60_000)
    expect(notes.value['/nodes']?.text).toBe('1, 1 needs you')
    effect.stop()
    vi.useRealTimers()
  })

  it('forgets the previous installation at once and asks a member\'s nothing', async () => {
    const effect = effectScope()
    const notes = effect.run(() => useSpaceNotes(shallowRef(true), shallowRef(empty)))!
    await vi.waitFor(() => expect(notes.value['/nodes']).toBeDefined())
    vi.mocked(api).mockClear()

    Object.assign(state, { installationId: 'second', installationRole: 'member' })
    expect(notes.value['/nodes']).toBeUndefined()
    expect(notes.value['/connections']).toBeUndefined()
    await new Promise(resolve => setTimeout(resolve, 10))
    expect(api).not.toHaveBeenCalled()
    effect.stop()
  })

  it('keeps the latest answer when an older one arrives after it', async () => {
    const answers: ((nodes: ExecutionNode[]) => void)[] = []
    vi.mocked(api).mockImplementation((path: string) => path.includes('nodes')
      ? new Promise<ExecutionNode[]>(resolve => answers.push(resolve))
      : Promise.reject(new Error('Offline')))
    const effect = effectScope()
    const notes = effect.run(() => useSpaceNotes(shallowRef(true), shallowRef(empty)))!
    await vi.waitFor(() => expect(answers).toHaveLength(1))
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.waitFor(() => expect(answers).toHaveLength(2))

    answers[1]([])
    await vi.waitFor(() => expect(notes.value['/nodes']?.text).toBe('None yet'))
    answers[0]([node()])
    await new Promise(resolve => setTimeout(resolve, 10))
    expect(notes.value['/nodes']?.text).toBe('None yet')
    effect.stop()
  })

  it('drops an answer that arrives after the installation changed', async () => {
    let answer: (nodes: ExecutionNode[]) => void = () => {}
    vi.mocked(api).mockImplementation((path: string) => path.includes('nodes')
      ? new Promise<ExecutionNode[]>((resolve) => {
          answer = resolve
        })
      : Promise.reject(new Error('Offline')))
    const effect = effectScope()
    const notes = effect.run(() => useSpaceNotes(shallowRef(true), shallowRef(empty)))!
    await vi.waitFor(() => expect(paths().some(path => path.includes('nodes'))).toBe(true))

    Object.assign(state, { installationId: 'second', installationRole: 'member' })
    answer([node()])
    await new Promise(resolve => setTimeout(resolve, 10))
    expect(notes.value['/nodes']).toBeUndefined()
    effect.stop()
  })

  it('shows what the open page read instead of reading it again', async () => {
    let share: (nodes: ExecutionNode[]) => void = () => {}
    const closePage = openPage(() => {
      share = shareSpaceRead('nodes') as typeof share
    })
    const effect = effectScope()
    const notes = effect.run(() => useSpaceNotes(shallowRef(true), shallowRef(empty)))!
    await vi.waitFor(() => expect(notes.value['/connections']).toBeDefined())
    expect(paths().some(path => path.includes('nodes'))).toBe(false)

    share([node({ occupiedSlots: 3, availableSlots: 1 })])
    await nextTick()
    expect(notes.value['/nodes']?.text).toBe('1, 3 of 4 slots taken')
    closePage()
    effect.stop()
  })
})

/** Mounts a component without a page to draw in, and returns what removes it. */
function openPage(setup: () => void) {
  const ignore = () => {}
  const { createApp } = createRenderer<object, object>({
    createElement: () => ({}),
    createText: () => ({}),
    createComment: () => ({}),
    insert: ignore,
    remove: ignore,
    patchProp: ignore,
    setText: ignore,
    setElementText: ignore,
    parentNode: () => null,
    nextSibling: () => null,
  })
  const app = createApp({
    setup() {
      setup()
      return () => null
    },
  })
  app.mount({})
  return () => app.unmount()
}
