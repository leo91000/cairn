import type { Ref } from 'vue'
import type { Account, Accounts, Provider } from '../../../packages/contracts/accounts'
import type { ChatView } from '../../../packages/contracts/chats'
import type { Agent, Skill } from '../../../packages/contracts/contracts'
import type { McpView } from '../../../packages/contracts/mcp'
import type { ExecutionNode, RunnerObservation, UnreadyObservations } from '../../../packages/contracts/nodes'
import type { Catalog, PluginEntry } from './plugins'
import type { Fil } from './signal'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onScopeDispose,
  reactive,
  shallowReactive,
  shallowRef,
  watch,
} from 'vue'
import { listCodingAgentAccounts } from '../../../packages/contracts/generated/listCodingAgentAccounts'
import { listPluginPackages } from '../../../packages/contracts/generated/listPluginPackages'
import {
  fleetClock,
  fleetSummary,
  nodeHealth,
  observeRunner,
  observeUnready,
} from '../../../packages/contracts/nodes'
import { connectsWithKey } from './accounts'
import {
  api,
  checkResourceList,
  listKnown,
  state,
} from './api'
import { chatList } from './chat-list'
import { needsAttention } from './mcp-tools'
import { connectionState } from './plugins'

/** What the list of the space says below the name of a place. */
export interface SpaceNote {
  text: string
  tone?: 'danger' | 'warning'
}

export interface SpaceReads {
  accounts?: Accounts
  plugins?: Catalog
  nodes?: ExecutionNode[]
}

type SpaceRead = keyof SpaceReads

const reads = shallowReactive<SpaceReads>({})
// A page that reads one of them itself keeps the list beside it up to date: it is not read twice.
const owned = reactive<Record<SpaceRead, number>>({ accounts: 0, plugins: 0, nodes: 0 })
const readKinds: SpaceRead[] = ['accounts', 'plugins', 'nodes']
let scope = 0
// Only the latest read of each kind counts.
const latest: Record<SpaceRead, number> = { accounts: 0, plugins: 0, nodes: 0 }
const readAt: Record<SpaceRead, number> = { accounts: 0, plugins: 0, nodes: 0 }
const refreshEvery = 60_000
// Listing the machines is what refreshes the built-in runner's contact: read as often as the machines page, or
// one missed answer reads as a runner lost for a minute.
const machinesEvery = 10_000
// Past this silence, nobody watched the machines: two readings no longer prove what happened between them.
const machinesGap = 3 * machinesEvery
// Going from page to page opens the list again and again: what was read a moment ago is not asked for each time.
const reopenedWithin = 5_000

/** Lends the reads of a page to the list beside it, for as long as the page is open. */
export function shareSpaceRead<K extends SpaceRead>(kind: K) {
  let open = true
  owned[kind]++
  onBeforeUnmount(() => {
    open = false
    owned[kind]--
  })
  return (value: SpaceReads[K]) => {
    // An answer that arrives after the page closed can be another installation's.
    if (!open)
      return
    latest[kind]++
    reads[kind] = value
    readAt[kind] = Date.now()
  }
}

/** The plugins and their connections, kept current while a page shows them. */
export function usePluginCatalog() {
  const catalog = shallowRef<Catalog>({ packages: [], capabilities: [], connections: [] })
  const loaded = shallowRef(false)
  const error = shallowRef('')
  const share = shareSpaceRead('plugins')
  let timer: ReturnType<typeof setTimeout> | undefined
  let started = 0
  let disposed = false

  function retry() {
    // `error` tells the page.
    void load().catch(() => {})
  }

  /** Throws when the plugins cannot be read; an older answer never replaces a newer one. */
  async function load() {
    const request = ++started
    clearTimeout(timer)
    try {
      const value = await listPluginPackages(api, {})
      if (request !== started || disposed)
        return
      catalog.value = value
      loaded.value = true
      error.value = ''
      share(value)
    }
    catch (e) {
      if (request === started && !disposed) {
        error.value = (e as Error).message
        share(undefined)
      }

      throw e
    }
    finally {
      if (request === started && !disposed)
        timer = setTimeout(retry, refreshEvery)
    }
  }

  retry()
  onBeforeUnmount(() => {
    disposed = true
    clearTimeout(timer)
  })
  return {
    catalog,
    loaded,
    error,
    load,
    retry,
  }
}

/** An account no run can use until its owner acts. */
export function accountNeedsOwner(account: Pick<Account, 'state' | 'status'>) {
  return account.state !== 'ready' || account.status === 'signIn' || account.status === 'reconnect'
}

type WaitingChat = Pick<ChatView, 'status' | 'accountRequired'> & { execution?: Pick<NonNullable<ChatView['execution']>, 'accountRequired'> | null }

/** Coding agents without an account a run can use, when an agent works with them or a conversation waits for one. */
export function awaitedProviders(accounts: Accounts, agents: readonly Pick<Agent, 'provider'>[], chats: readonly WaitingChat[]): Provider[] {
  const used = new Set<Provider>(agents.map(agent => agent.provider || 'codex'))
  for (const chat of chats) {
    // A conversation may use another coding agent than its agent's own.
    const waitsFor = chat.accountRequired ?? chat.execution?.accountRequired
    if (waitsFor && (chat.status === 'running' || chat.status === 'queued'))
      used.add(waitsFor)
  }

  return (accounts.required ?? []).filter(provider => used.has(provider))
}

/** A plugin to review, or whose connections failed or have people waiting. */
export function pluginNeedsOwner(entry: PluginEntry, connections: Catalog['connections']) {
  return ['needs_approval', 'invalid', 'update'].includes(entry.status)
    || connections.some(connection => connection.pluginId === entry.id && (connection.requests.length > 0 || connectionState(connection).tone === 'coral'))
}

const plural = (count: number, one: string, many = `${one}s`) => `${count} ${count === 1 ? one : many}`

export function projectsNote(projects: readonly unknown[], fil: Fil): SpaceNote {
  const working = new Set(fil.live.filter(item => item.kind === 'running').map(item => item.projectId).filter(Boolean)).size
  return { text: working ? `${projects.length}, ${working} at work` : String(projects.length) }
}

export function skillsNote(skills: readonly Pick<Skill, 'valid'>[]): SpaceNote {
  const broken = skills.filter(skill => !skill.valid).length
  return broken ? { text: `${skills.length}, ${broken} to fix`, tone: 'warning' } : { text: String(skills.length) }
}

export function connectionsNote(
  accounts: Accounts | undefined,
  plugins: Catalog | undefined,
  mcps: readonly McpView[] | undefined,
  agents: readonly Pick<Agent, 'provider'>[] | undefined,
  chats: readonly WaitingChat[] = [],
): SpaceNote | undefined {
  const signIns = accounts?.accounts.filter(accountNeedsOwner) ?? []
  // A coding agent without any account waits for one; one that must sign in again is already counted.
  const missing = accounts ? awaitedProviders(accounts, agents ?? [], chats).filter(provider => !signIns.some(account => account.provider === provider)) : []
  const tools = (plugins?.packages.filter(entry => pluginNeedsOwner(entry, plugins.connections)).length ?? 0)
    + (mcps?.filter(needsAttention).length ?? 0)
  const waiting = signIns.length + missing.length + tools
  // A key to replace is not a sign-in.
  if (waiting && waiting === signIns.length && !signIns.some(account => connectsWithKey(account.provider, account.modelProvider)))
    return { text: `${waiting} ${waiting === 1 ? 'needs' : 'need'} a sign-in`, tone: 'danger' }
  if (waiting)
    return { text: `${waiting} ${waiting === 1 ? 'needs' : 'need'} you`, tone: 'danger' }
  // A part that could not be read is not a part without problems.
  if (!accounts || !plugins || !mcps || !agents)
    return undefined
  const used = plugins.packages.filter(entry => plugins.connections.some(connection => connection.pluginId === entry.id)).length + mcps.length
  return { text: `${plural(accounts.accounts.length, 'account')}, ${plural(used, 'tool')}` }
}

export function machinesNote(nodes: ExecutionNode[], runner: RunnerObservation | null, unready: UnreadyObservations, now = Date.now()): SpaceNote {
  const clock = fleetClock(nodes, runner)
  const summary = fleetSummary(nodes, now, clock, runner, unready)
  if (!summary.machines)
    return { text: 'None yet' }
  if (summary.attention)
    return { text: `${summary.machines}, ${summary.attention} ${summary.attention === 1 ? 'needs' : 'need'} you`, tone: 'danger' }

  const busy = nodes.filter(node => nodeHealth(node, now, clock, runner, unready).state === 'busy').length
  if (busy)
    return { text: `${summary.machines}, ${busy} nearly full`, tone: 'warning' }
  return { text: summary.totalSlots ? `${summary.machines}, ${summary.usedSlots} of ${summary.totalSlots} slots taken` : String(summary.machines) }
}

/** Keeps the notes of the space current while its list is on screen. */
export function useSpaceNotes(active: Ref<boolean>, fil: Ref<Fil>) {
  const runner = shallowRef<RunnerObservation | null>(null)
  const unready = shallowRef<UnreadyObservations>({})
  let machinesReadAt = 0
  let allReadAt = 0
  let mcpsReadAt = 0
  let disposed = false
  let timer: ReturnType<typeof setTimeout> | undefined

  function forgetReadings() {
    mcpsReadAt = 0
    for (const kind of readKinds)
      readAt[kind] = 0
  }

  // Another account or installation never shows what the previous one had.
  watch([() => state.accountId, () => state.installationId, () => state.installationRole, () => state.authenticated], () => {
    scope++
    for (const kind of readKinds)
      delete reads[kind]
    runner.value = null
    unready.value = {}
    forgetReadings()
  }, { flush: 'sync' })

  watch(() => reads.nodes, (nodes) => {
    if (!nodes)
      return

    const now = Date.now()
    const watched = now - machinesReadAt <= machinesGap
    machinesReadAt = now
    runner.value = observeRunner(nodes, watched ? runner.value : null, now)
    unready.value = observeUnready(nodes, watched ? unready.value : {}, now, fleetClock(nodes, runner.value), runner.value)
  })

  async function read<K extends SpaceRead>(kind: K, load: () => Promise<SpaceReads[K]>) {
    if (owned[kind])
      return
    const started = scope
    const request = ++latest[kind]
    const current = () => started === scope && request === latest[kind] && !owned[kind]
    try {
      const value = await load()
      if (current()) {
        reads[kind] = value
        readAt[kind] = Date.now()
      }
    }
    catch {
      // The page of each place reports its own failure. An old figure would hide one.
      if (current())
        delete reads[kind]
    }
  }

  async function poll(all = true, reopened = false) {
    clearTimeout(timer)
    // The page that opens with the list says first what it reads itself.
    await nextTick()
    if (disposed || !active.value)
      return
    if (state.installationRole === 'owner' && !document.hidden) {
      const fresh = (kind: SpaceRead) => reopened && !!reads[kind] && Date.now() - readAt[kind] < reopenedWithin
      const due = fresh('nodes') ? [] : [read('nodes', () => api<ExecutionNode[]>('/nodes'))]
      if (all) {
        const freshServers = reopened && listKnown('mcps') && Date.now() - mcpsReadAt < reopenedWithin
        // The next reading is then a full one.
        allReadAt = freshServers || fresh('accounts') || fresh('plugins') ? 0 : Date.now()
        // A server can break or be fixed elsewhere: from the Android app, by an agent or in another tab.
        if (!freshServers) {
          mcpsReadAt = Date.now()
          checkResourceList('mcps', { quiet: true })
        }

        if (!fresh('accounts'))
          due.push(read('accounts', () => listCodingAgentAccounts(api, {})))
        if (!fresh('plugins'))
          due.push(read('plugins', () => listPluginPackages(api, {})))
      }

      await Promise.all(due)
    }

    clearTimeout(timer)
    if (!disposed && active.value)
      timer = setTimeout(() => void poll(Date.now() - allReadAt >= refreshEvery), machinesEvery)
  }

  function visible() {
    if (!document.hidden && active.value)
      void poll()
  }

  watch([active, () => state.installationId, () => state.installationRole], () => {
    clearTimeout(timer)
    if (active.value)
      void poll(true, true)
  }, { immediate: true, flush: 'post' })
  document.addEventListener('visibilitychange', visible)
  onScopeDispose(() => {
    disposed = true
    forgetReadings()
    clearTimeout(timer)
    document.removeEventListener('visibilitychange', visible)
  })

  return computed<Record<string, SpaceNote | undefined>>(() => {
    return {
      '/projects': listKnown('projects') ? projectsNote(state.projects, fil.value) : undefined,
      '/connections': connectionsNote(reads.accounts, reads.plugins, listKnown('mcps') ? state.mcps : undefined, listKnown('agents') ? state.agents : undefined, chatList.value),
      '/nodes': reads.nodes ? machinesNote(reads.nodes, runner.value, unready.value) : undefined,
      '/skills': listKnown('skills') ? skillsNote(state.skills) : undefined,
    }
  })
}
