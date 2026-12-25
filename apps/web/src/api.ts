import type {
  Agent,
  Project,
  Skill,
} from '../../../packages/contracts/contracts'
import type { McpView } from '../../../packages/contracts/mcp'
import {
  computed,
  onScopeDispose,
  reactive,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { getInstallationOverview } from '../../../packages/contracts/generated/getInstallationOverview'
import { listAgents } from '../../../packages/contracts/generated/listAgents'
import { listMcps } from '../../../packages/contracts/generated/listMcps'
import { listProjects } from '../../../packages/contracts/generated/listProjects'
import { listSkills } from '../../../packages/contracts/generated/listSkills'
import { listUsableAgents } from '../../../packages/contracts/generated/listUsableAgents'
import { canUseAgent } from './agent-use'
import { beaconAccountFetch } from './beacon-account-fetch'
import {
  beaconOrigin,
  clearTabWorkingDrafts,
  installationHost,
  installationSubdomains,
} from './beacon-location'
import { clearBeaconOAuthReturns, pruneBeaconOAuthReturns } from './beacon-oauth-return'
import { clientPerformance } from './client-performance'
import { ProtocolMismatch } from './direct-channel'
import {
  departDocument,
  documentLifetime,
  documentSignal,
  resumeDocument,
} from './document-lifetime'
import { clearHistoryCache } from './history-cache'
import { InstallationTransport } from './installation-transport'
import { observeTransport } from './transport-observation'
import { forgetAccountDrafts, forgetUnauthenticatedWorkspaceDrafts, rotateDraftGeneration } from './workspace-drafts'

// Resolve the beacon context before any shared view reads its local cache.
export const beaconEntry = typeof document !== 'undefined' && document.getElementById('app')?.hasAttribute('data-beacon')
export const installationRoute = beaconEntry ? installationHost || /^\/installations\/([\w-]+)(?:\/|$)/.exec(window.location.pathname)?.[1] || '' : ''

export const state = reactive({
  transportRoute: 'relay' as 'direct' | 'relay',
  protocolError: '',
  connectionLost: false,
  ready: false,
  authenticated: false,
  signingOut: false,
  redirecting: false,
  csrf: '',
  installationId: '',
  installationSlug: '',
  installationOnline: undefined as boolean | undefined,
  installationUpdateRequired: false,
  accountId: '',
  installationRole: 'owner' as 'owner' | 'member',
  agents: [] as Agent[],
  // Agents a member may use; null for the owner, who uses every agent (ADR-0075).
  usableAgents: null as string[] | null,
  projects: [] as Project[],
  skills: [] as Skill[],
  mcps: [] as McpView[],
  // Whether the lists above come from a successful load: until then nothing is reported gone.
  workspaceLoaded: false,
  toast: '',
  error: '',
})
watch(connectionScope, () => {
  state.protocolError = ''
}, { flush: 'sync' })
watch(() => state.signingOut || (state.ready && !state.authenticated), (clear) => {
  if (!clear)
    return
  void clearHistoryCache()
}, { flush: 'sync' })
export const installationTransport = new InstallationTransport(state, authenticationFailed)
watch(() => [state.ready, state.authenticated, state.installationId, state.signingOut, state.redirecting, state.installationOnline, documentLifetime.value.signal.aborted], () => {
  installationTransport.availabilityChanged(state.installationOnline)
  if (beaconEntry && state.ready && state.authenticated && !state.signingOut && !state.redirecting && !documentLifetime.value.signal.aborted)
    installationTransport.start()
  else if (typeof window !== 'undefined')
    installationTransport.stop()
}, { flush: 'sync' })

let toastTimer: ReturnType<typeof setTimeout> | undefined
export function notify(message: string) {
  if (!message)
    return
  state.toast = message
  if (toastTimer)
    clearTimeout(toastTimer)
  toastTimer = setTimeout(() => (state.toast = ''), 4500)
}

export class ApiError extends Error {
  constructor(message: string, readonly status: number, readonly explained = !!message.trim(), readonly retryAfter: string | null = null) { super(message) }
}

class ConnectionError extends Error {
  constructor(readonly original: unknown) { super(original instanceof Error ? original.message : String(original)) }
}

const relayUnavailable = new Set([
  'Installation unavailable',
  'Installation busy',
  'Installation busy or unavailable',
  'Installation request timed out',
  'Installation response timed out',
  'Installation connection lost',
])

function connectionScope() {
  return JSON.stringify([state.installationId, state.accountId, state.csrf])
}

const workspaceGeneration = ref(0)
const recovered = shallowRef<Promise<void>>()

interface Recovery {
  scope: string
  controller: AbortController
  promise: Promise<void>
  reconcile: boolean
  firstFailure: boolean
  announced: boolean
}

const recoveries = new Map<string, Recovery>()

// Announce the first successful probe and the one that actually restores
// the read. A permanently unavailable endpoint must not reload every list
// on every retry, or prevent another read from reporting a new recovery.
function announceRecovery(attempt: Recovery) {
  if (attempt.reconcile || attempt.announced)
    return
  attempt.announced = true
  recovered.value = attempt.promise
}

watch(() => [connectionScope(), state.authenticated, state.signingOut, documentLifetime.value.signal.aborted], () => {
  for (const [probe, recovery] of recoveries) {
    if (documentLifetime.value.signal.aborted || recovery.scope !== connectionScope() || !state.authenticated || state.signingOut) {
      recoveries.delete(probe)
      recovery.controller.abort()
    }
  }

  state.connectionLost = recoveries.size > 0
}, { flush: 'sync' })

function recoveryDelay(milliseconds: number, signal: AbortSignal) {
  return new Promise<void>((resolve, reject) => {
    let timer: ReturnType<typeof setTimeout>
    const abort = () => {
      clearTimeout(timer)
      reject(new ApiError('', 0))
    }

    timer = setTimeout(() => {
      signal.removeEventListener('abort', abort)
      resolve()
    }, milliseconds)
    signal.addEventListener('abort', abort, { once: true })
    if (signal.aborted)
      abort()
  })
}

function awaitRecovery(pending: Promise<void>, signal?: AbortSignal | null) {
  if (!signal)
    return pending
  return new Promise<void>((resolve, reject) => {
    const abort = () => {
      signal.removeEventListener('abort', abort)
      reject(signal.reason)
    }

    signal.addEventListener('abort', abort, { once: true })
    void pending.then(() => {
      signal.removeEventListener('abort', abort)
      resolve()
    }, (error) => {
      signal.removeEventListener('abort', abort)
      reject(error)
    })
    if (signal.aborted)
      abort()
  })
}

/** Probes a lost connection: the Beacon session, or the installation's generated overview. */
function connectionProbe(account: boolean): [string, (signal: AbortSignal) => Promise<unknown>] {
  if (account)
    return ['/api/account/session', signal => requestOnce('/api/account/session', { signal })]
  return [apiUrl('/overview'), signal => getInstallationOverview((path, options) => requestOnce(apiUrl(path), { ...options, signal }), {})]
}

function recoverConnection(
  scope: string,
  [probe, request]: ReturnType<typeof connectionProbe>,
  { reconcile, firstFailure }: Pick<Recovery, 'reconcile' | 'firstFailure'>,
) {
  const recovery = recoveries.get(probe)
  if (recovery?.scope === scope) {
    recovery.reconcile ||= reconcile
    recovery.firstFailure ||= firstFailure
    return recovery
  }

  const controller = new AbortController()
  const signal = documentSignal(controller.signal)
  state.connectionLost = true
  const promise = (async () => {
    let delay = 1000
    while (true) {
      await recoveryDelay(delay, signal)
      // Only bound the idempotent probe. A stalled body must not hold every
      // read in this scope until the browser's own network timeout.
      const probeController = new AbortController()
      const deadline = setTimeout(() => probeController.abort(), 10_000)
      try {
        await request(AbortSignal.any([signal, probeController.signal]))
        return
      }
      catch (error) {
        signal.throwIfAborted()
        if (!probeController.signal.aborted && !(error instanceof ConnectionError))
          throw error
      }
      finally {
        clearTimeout(deadline)
      }

      delay = Math.min(delay * 2, 10000)
    }
  })().finally(() => {
    if (recoveries.get(probe)?.controller === controller) {
      recoveries.delete(probe)
      state.connectionLost = recoveries.size > 0
    }
  })
  const attempt = {
    scope,
    controller,
    promise,
    reconcile,
    firstFailure,
    announced: false,
  }
  recoveries.set(probe, attempt)
  // Mutations are never replayed; reload lists to reconcile an uncertain result.
  void promise.then(async () => {
    if (signal.aborted || connectionScope() !== scope || !state.authenticated || state.signingOut)
      return
    if (attempt.reconcile)
      await refresh()
    else if (attempt.firstFailure)
      announceRecovery(attempt)
  }).catch((error) => {
    if (!signal.aborted && connectionScope() === scope && state.authenticated && !state.signingOut)
      state.error = (error as Error).message
  })
  return attempt
}

export function redirect(url: string) {
  const resume = () => {
    resumeDocument()
    state.redirecting = false
  }

  departDocument()
  state.redirecting = true
  // Restore polling if Back returns this document from the browser's page cache.
  window.addEventListener('pageshow', resume, { once: true })
  try {
    window.location.assign(url)
  }
  catch (error) {
    window.removeEventListener('pageshow', resume)
    resume()
    throw error
  }
}

function apiHeaders(options: RequestInit) {
  return {
    ...(options.body === undefined
      ? {}
      : { 'Content-Type': 'application/json' }),
    'X-CSRF-Token': state.csrf,
    ...options.headers,
  } as Record<string, string>
}

// Installation API paths go through the installation transport (direct or relay).
function transportPath(url: string) {
  const path = state.installationId && url.startsWith(apiUrl('/')) ? url.slice(apiUrl('').length) : undefined
  return path && !/^\/tokens(?:\/|$)/.test(path) ? path : undefined
}

async function apiResponse(url: string, options: RequestInit) {
  const requestOptions = { ...options, signal: documentSignal(options.signal), headers: apiHeaders(options) }
  const path = transportPath(url)
  const response = path
    ? await installationTransport.request(path, url, requestOptions)
    : url.startsWith('/api/account/')
      ? await beaconAccountFetch(url, requestOptions)
      : await fetch(url, requestOptions)
  requestOptions.signal.throwIfAborted()
  return response
}

function failure(status: number, data: any, retryAfter: string | null = null) {
  if (status === 401)
    authenticationFailed()
  const message = typeof data?.error === 'string' ? data.error : ''
  return new ApiError(message || 'Request failed. Please try again.', status, !!message.trim(), retryAfter)
}

async function requestOnce<T = any>(
  url: string,
  options: RequestInit = {},
  measurement = clientPerformance.capture(),
): Promise<T> {
  const generation = workspaceGeneration.value
  let response: Response
  let text: string
  try {
    response = await apiResponse(url, options)
    text = await response.text()
    options.signal?.throwIfAborted()
  }
  catch (error) {
    if (options.signal?.aborted)
      throw error
    if (error instanceof ProtocolMismatch)
      throw new ApiError(error.message, 426)
    throw new ConnectionError(error)
  }

  let data: any
  try {
    clientPerformance.probe('API')
    data = clientPerformance.measure('JSON_DECODE', () => JSON.parse(text), measurement)
  }
  catch (error) {
    if (response.status >= 502 && response.status <= 504)
      throw new ConnectionError(error)
    // A rate limiter outside Cairn may respond without a JSON error.
    if (response.status !== 429)
      throw error
  }

  if (!response.ok) {
    // A reply from the previous session cannot sign out a renewed one.
    if (response.status === 401 && generation === workspaceGeneration.value)
      authenticationFailed()
    // A refused change may come from access the owner just removed: show what remains.
    const method = (options.method || 'GET').toUpperCase()
    if (response.status === 403 && method !== 'GET' && method !== 'HEAD')
      void refreshUsableAgents()
    const message = typeof data?.error === 'string' ? data.error : ''
    const failure = new ApiError(message || 'Request failed. Please try again.', response.status, !!message.trim())
    if (response.status >= 502 && response.status <= 504 && (!message || relayUnavailable.has(message.replace(/\.$/, ''))))
      throw new ConnectionError(failure)
    throw failure
  }

  return data
}

interface ListRead {
  current: () => boolean
  retryAfter?: Promise<void>
}

async function requestApi<T = any>(url: string, options: RequestInit = {}, account = false, list?: ListRead): Promise<T> {
  options = { ...options, signal: documentSignal(options.signal) }
  const measurement = clientPerformance.capture()
  const method = (options.method || 'GET').toUpperCase()
  const finish = clientPerformance.begin(method === 'GET' || method === 'HEAD' ? 'API_READ' : 'API_WRITE', measurement)
  try {
    const result = await recoverableRequest<T>(url, options, account, measurement, list)
    options.signal?.throwIfAborted()
    finish?.('ok')
    return result
  }
  catch (error) {
    finish?.(options.signal?.aborted ? 'cancelled' : 'error')
    throw error
  }
}

async function recoverableRequest<T = any>(
  url: string,
  options: RequestInit,
  account: boolean,
  measurement: ReturnType<typeof clientPerformance.capture>,
  list?: ListRead,
): Promise<T> {
  const scope = connectionScope()
  const generation = workspaceGeneration.value
  const current = () => generation === workspaceGeneration.value && (!list || list.current())
  let retry: Recovery | undefined
  while (true) {
    try {
      const result = await requestOnce<T>(url, options, measurement)
      if (retry && current())
        announceRecovery(retry)
      return result
    }
    catch (error) {
      const active = !!state.installationId && current() && state.authenticated && !state.signingOut
      if (!(error instanceof ConnectionError))
        throw error
      if (!active)
        throw error.original

      const method = (options.method || 'GET').toUpperCase()
      const mutation = method !== 'GET' && method !== 'HEAD'
      const pending = recoverConnection(scope, connectionProbe(account), {
        reconcile: mutation && !account,
        firstFailure: !mutation && !retry,
      })
      if (mutation) {
        notify('Connection unavailable. Please try again.')
        throw new ApiError('', 0)
      }

      if (list)
        list.retryAfter = pending.promise
      await awaitRecovery(pending.promise, options.signal)
      if (options.signal?.aborted)
        throw options.signal.reason
      if (!current() || !state.authenticated || state.signingOut)
        throw new ApiError('', 0)
      retry = pending
    }
  }
}

/** A binary installation resource, through the same transport and credentials as `api()`. */
export async function apiBlob(url: string, options: RequestInit = {}): Promise<Blob> {
  const signal = documentSignal(options.signal)
  const response = await apiResponse(apiUrl(url), { ...options, signal })
  if (!response.ok) {
    const data = await response.json().catch(() => null)
    signal.throwIfAborted()
    throw failure(response.status, data)
  }

  const blob = await response.blob()
  signal.throwIfAborted()
  return blob
}

/**
 * Uploads a file body like `api()` and reports progress. File bodies never use the direct channel
 * (it only carries string bodies), so `api()` would use `fetch` with these same headers.
 */
export function apiUpload<T = any>(url: string, body: Blob, options: { method?: string, headers?: Record<string, string>, onProgress?: (fraction: number) => void } = {}): Promise<T> {
  const signal = documentSignal()
  const target = apiUrl(url)
  const method = options.method ?? 'PUT'
  const headers = apiHeaders({ body, headers: options.headers })
  if (typeof XMLHttpRequest === 'undefined')
    return requestApi<T>(target, { method, headers, body })
  return new Promise<T>((resolve, reject) => {
    const request = new XMLHttpRequest()
    request.open(method, target)
    for (const [name, value] of Object.entries(headers))
      request.setRequestHeader(name, value)
    request.upload.onprogress = (event) => {
      if (event.lengthComputable && event.total > 0)
        options.onProgress?.(event.loaded / event.total)
    }

    const abort = () => request.abort()
    signal.addEventListener('abort', abort, { once: true })
    request.onloadend = () => signal.removeEventListener('abort', abort)
    request.onerror = () => reject(new TypeError('Upload failed. Check your connection and try again.'))
    request.onabort = () => reject(new DOMException('Upload cancelled.', 'AbortError'))
    request.onload = () => {
      if (signal.aborted) {
        reject(signal.reason)
        return
      }

      let data: any = null
      try {
        data = JSON.parse(request.responseText)
      }
      catch {}

      if (request.status < 200 || request.status >= 300) {
        reject(failure(request.status, data))
        return
      }

      const route = request.getResponseHeader('x-cairn-transport')
      const path = transportPath(target)
      if (path && (route === 'direct' || route === 'relay'))
        observeTransport(route, path, method)
      resolve(data)
    }

    request.send(body)
  })
}

export function api<T = any>(url: string, options: RequestInit = {}): Promise<T> {
  return requestApi<T>(apiUrl(url), options)
}

/** A background API check whose caller owns the retry policy. */
export async function apiOnce<T>(url: string, options: RequestInit): Promise<T> {
  const signal = documentSignal(options.signal)
  const response = await apiResponse(apiUrl(url), { ...options, signal })
  const data = await response.json().catch((error) => {
    if (response.ok)
      throw error
  })
  signal.throwIfAborted()
  if (!response.ok)
    throw failure(response.status, data, response.headers.get('Retry-After'))

  return data
}

export function accountApi<T = any>(url: string, options: RequestInit = {}): Promise<T> {
  return requestApi<T>(`/api/account${url}`, options, true)
}

export function apiUrl(path: string) {
  if (beaconEntry && state.installationId && /^\/tokens(?:\/|$)/.test(path))
    return `/api/installations/${encodeURIComponent(state.installationId)}${path}`

  const prefix = state.installationId
    ? `/api/installations/${encodeURIComponent(state.installationId)}/api`
    : '/api'
  return `${prefix}${path}`
}

// Installation responses describe assets relative to their own API. Keep
// external links intact and route these assets through the current relay.
export function apiResourceUrl(value: string) {
  if (!state.installationId || !value)
    return value
  try {
    const url = new URL(value, window.location.origin)
    if ((url.origin === window.location.origin || url.origin === beaconOrigin) && url.pathname.startsWith('/api/') && !url.pathname.startsWith('/api/installations/') && !url.pathname.startsWith('/api/public/'))
      return apiUrl(`${url.pathname.slice(4)}${url.search}${url.hash}`)
  }
  catch {}

  return value
}

export function ownerPage(path: string) {
  return ['/plugins', '/mcps', '/connections', '/nodes', '/authorize'].includes(path) || path.startsWith('/plugins/') || path.startsWith('/mcps/') || path.startsWith('/agents/')
}

type ListStatus = { phase: 'loading' | 'ready' } | { phase: 'error', message: string }

let workspaceRequest = 0

// Each list can succeed independently. A later failed request must not discard
// an earlier success, but an older response must never undo a newer success.
function workspaceList<T>(read: (get: typeof api) => Promise<T>, apply: (items: T) => void) {
  const status = ref<ListStatus>({ phase: 'loading' })
  const loaded = ref(false)
  let started = 0
  let applied = 0
  let pending: Promise<void> | undefined
  let latest: { read: ListRead, result: Promise<void> } | undefined

  async function load(request: number, list: ListRead, quiet: boolean) {
    const generation = workspaceGeneration.value
    const get: typeof api = (path, options) => requestApi(apiUrl(path), options, false, list)

    // A failure a background read repeats stays on screen, with its button, until this read settles.
    if (!quiet || status.value.phase !== 'error')
      status.value = { phase: 'loading' }
    try {
      const items = await read(get)
      if (request > applied && state.authenticated && !state.signingOut) {
        apply(items)
        applied = request
        loaded.value = true
        if (request === started)
          status.value = { phase: 'ready' }
      }
    }
    catch (error) {
      // A save can be awaiting this read when reconnection replaces it.
      // Report the replacement's outcome without retrying the obsolete GET.
      if (!list.current() && latest && generation === workspaceGeneration.value)
        return latest.result
      if (list.current()) {
        status.value = { phase: 'error', message: (error as Error).message }
        loaded.value = false
      }

      throw error
    }
    finally {
      if (request === started)
        pending = undefined
    }
  }

  function start(quiet: boolean) {
    const request = ++started
    const read: ListRead = { current: () => request === started }
    pending = load(request, read, quiet)
    latest = { read, result: pending }
    return pending
  }

  const refresh = () => start(false)

  return {
    status,
    // Whether the last read that settled succeeded: a failed list knows nothing until a new answer.
    loaded,
    refresh,
    join: ({ quiet = false } = {}) => pending ?? start(quiet),
    recover(probe: Promise<void>) {
      if (latest?.read.retryAfter === probe) {
        if (pending)
          return pending
        if (status.value.phase === 'ready')
          return Promise.resolve()
      }

      return refresh()
    },
    fence() {
      applied = ++started
      pending = undefined
      latest = undefined
    },
  }
}

const agents = workspaceList(get => listAgents(get, {}), output => state.agents = output.agents)
const projects = workspaceList(get => listProjects(get, {}), output => state.projects = output.projects)
const skills = workspaceList(get => listSkills(get, {}), items => state.skills = items)
const usableAgents = workspaceList(get => listUsableAgents(get, {}), output => state.usableAgents = output.agentIds)
export const usableAgentStatus = usableAgents.status
export const refreshAgentList = agents.refresh
export const refreshSkills = skills.refresh

let mcpHistory: {
  scope: string
  listed: Set<string>
  removed: Map<string, number>
  version: number
} | undefined

function mcpListHistory() {
  const scope = connectionScope()
  if (mcpHistory?.scope !== scope) {
    mcpHistory = {
      scope,
      listed: new Set(),
      removed: new Map(),
      version: 0,
    }
  }

  return mcpHistory
}

async function readMcps(get: typeof api) {
  return state.installationRole === 'owner' ? (await listMcps(get, {})).mcps : []
}

const mcps = workspaceList(readMcps, (items) => {
  const history = mcpListHistory()
  if (state.installationRole === 'owner') {
    // Only a list can establish that a previous create was visible on the server.
    const currentIds = new Set(items.map(item => item.id))
    for (const id of history.listed) {
      if (!currentIds.has(id))
        history.removed.set(id, ++history.version)
    }

    history.listed = currentIds
  }

  state.mcps = items
})
export const refreshMcps = mcps.refresh

export function captureMcpRemovals() {
  const history = mcpListHistory()
  const started = history.version
  return (id: string) => mcpHistory === history && (history.removed.get(id) ?? 0) > started
}

export function fenceMcpRefresh() {
  mcps.fence()
}

export function forgetDeletedMcp(id: string) {
  const history = mcpListHistory()
  history.listed.delete(id)
  history.removed.set(id, ++history.version)
  fenceMcpRefresh()
  state.mcps = state.mcps.filter(item => item.id !== id)
}

export function rememberMcpView(view: McpView, { allowInsert = false } = {}): McpView | undefined {
  const index = state.mcps.findIndex(item => item.id === view.id)
  if (index < 0) {
    if (!allowInsert)
      return
    fenceMcpRefresh()
    state.mcps.push(view)
    return view
  }

  const previous = state.mcps[index]!
  if (previous.revision > view.revision || (previous.revision === view.revision
    && (previous.checkedAt ?? 0) > (view.checkedAt ?? 0))) {
    return previous
  }

  fenceMcpRefresh()
  state.mcps.splice(index, 1, view)
  return view
}

const resources = {
  agents,
  projects,
  skills,
  mcps,
}
const lists = Object.values(resources)

function resourceStatus(kind: keyof typeof resources) {
  return computed<ListStatus>(() => {
    const status = resources[kind].status.value
    if (state.installationOnline === false && !state[kind].length && status.phase === 'ready')
      return { phase: 'loading' }
    return status
  })
}

export const listStatus = reactive({
  agents: resourceStatus('agents'),
  projects: resourceStatus('projects'),
  skills: resourceStatus('skills'),
  mcps: resourceStatus('mcps'),
})

/** Whether a list says what the installation holds, also while it is read again. An empty one says nothing once the installation is out of reach. */
export function listKnown(kind: keyof typeof resources) {
  return resources[kind].loaded.value && listStatus[kind].phase !== 'error' && (state[kind].length > 0 || state.installationOnline !== false)
}

// A tab can miss a whole outage while asleep. Recheck a cached empty
// list on entry, without duplicating a workspace read already in flight.
export function checkResourceList(kind: keyof typeof resources, options: { quiet?: boolean } = {}) {
  if (state.installationOnline === false || !state.authenticated || state.signingOut)
    return
  if (kind === 'mcps' || !state[kind].length || listStatus[kind].phase === 'error')
    void resources[kind].join(options).catch(() => {})
}

// Invalidate synchronously, including when a session leaves and returns to
// the same scope before Vue renders the next frame.
watch([connectionScope, () => state.authenticated, () => state.signingOut, () => state.installationRole], () => {
  workspaceGeneration.value++
  workspaceRequest++
  mcpHistory = undefined
  for (const list of [...lists, usableAgents]) {
    list.fence()
    list.status.value = { phase: 'loading' }
  }

  state.workspaceLoaded = false
}, { flush: 'sync' })

// Renewing the same session keeps open editors and the last usable rows
// intact. Never retain them across accounts, installations or role changes.
watch([() => state.accountId, () => state.installationId, () => state.installationRole, () => state.authenticated], () => {
  for (const list of lists)
    list.loaded.value = false
  state.usableAgents = null
  state.agents = []
  state.projects = []
  state.skills = []
  state.mcps = []
}, { flush: 'sync' })

// The agent list can arrive before a member's permissions.
export function canStartChatAs(agentId: string) {
  return state.installationRole === 'owner' || (state.usableAgents !== null && canUseAgent(state.usableAgents, agentId))
}

/** A member's usable agents change whenever the owner gives or removes access (ADR-0075). */
export function refreshUsableAgents() {
  if (state.installationRole !== 'member' || !state.authenticated || state.signingOut)
    return Promise.resolve()
  // The last known list stays; the server still decides.
  return usableAgents.join().catch(() => {})
}

async function loadWorkspace(probe?: Promise<void>) {
  const request = ++workspaceRequest
  const visibleLists = state.installationRole === 'member' ? [...lists, usableAgents] : lists
  const reads = visibleLists.map(list => probe ? list.recover(probe) : list.refresh())

  try {
    await Promise.all(reads)
    if (request === workspaceRequest && state.authenticated && !state.signingOut)
      state.workspaceLoaded = true
  }
  catch (error) {
    if (request === workspaceRequest)
      state.workspaceLoaded = false
    throw error
  }
}

export function refresh() {
  return loadWorkspace()
}

export function useWorkspaceRefresh() {
  const active = () => state.authenticated && !state.signingOut && !state.redirecting && !documentLifetime.value.signal.aborted

  function reload() {
    if (active() && state.installationOnline !== false)
      void refresh().catch(() => {})
  }

  // The browser can miss a transition or misjudge reachability. Invalidate
  // cached empty results on disconnect, but let each fresh read settle.
  function offline() {
    for (const kind of Object.keys(resources) as (keyof typeof resources)[]) {
      const { status, loaded } = resources[kind]
      if (!state[kind].length) {
        loaded.value = false
        if (status.value.phase === 'ready')
          status.value = { phase: 'error', message: 'Connection unavailable.' }
      }
    }
  }

  if (typeof window !== 'undefined') {
    window.addEventListener('offline', offline)
    window.addEventListener('online', reload)
    onScopeDispose(() => {
      window.removeEventListener('offline', offline)
      window.removeEventListener('online', reload)
    })
  }

  watch([workspaceGeneration, documentLifetime, () => state.redirecting, () => state.installationOnline], reload, { immediate: true })

  watch(recovered, (probe) => {
    if (probe && active())
      void loadWorkspace(probe).catch(() => {})
  })
}

export function date(value: number | null | undefined) {
  return value
    ? new Intl.DateTimeFormat(undefined, {
        dateStyle: 'medium',
        timeStyle: 'short',
      }).format(value)
    : '—'
}

export function relative(value: number) {
  const mins = Math.round((Date.now() - value) / 60000)
  if (mins < 1)
    return 'Just now'
  if (mins < 60)
    return `${mins}m ago`
  if (mins < 1440)
    return `${Math.floor(mins / 60)}h ago`
  return date(value)
}

export function duration(start: number | null, end: number | null) {
  if (!start)
    return '—'
  const seconds = Math.floor(((end ?? Date.now()) - start) / 1000)
  return seconds < 60
    ? `${seconds}s`
    : `${Math.floor(seconds / 60)}m ${seconds % 60}s`
}

export function finishAccountSignOut(accountId = state.accountId) {
  rotateDraftGeneration(accountId, installationSubdomains ? beaconOrigin : undefined)
  forgetAccountDrafts(accountId)
  clearBeaconOAuthReturns()
  clearTabWorkingDrafts()
  state.authenticated = false
  state.csrf = ''
}

export function endUnauthenticatedBeaconSession({ preserveOAuthReturns = false } = {}) {
  forgetUnauthenticatedWorkspaceDrafts(state.accountId, installationSubdomains ? beaconOrigin : undefined)
  if (preserveOAuthReturns)
    pruneBeaconOAuthReturns()
  else
    clearBeaconOAuthReturns()
  clearTabWorkingDrafts()
  state.authenticated = false
  state.csrf = ''
}

function authenticationFailed() {
  if (beaconEntry && state.authenticated)
    endUnauthenticatedBeaconSession()
  else
    state.authenticated = false
}

export function accountSessionEnded() {
  if (state.redirecting)
    return

  finishAccountSignOut()
  redirect(`${beaconOrigin}/`)
}

export async function logoutAccount() {
  const accountId = state.accountId
  const alreadySigningOut = state.signingOut
  state.signingOut = true
  try {
    const response = await beaconAccountFetch('/api/account/logout', {
      method: 'POST',
      headers: { 'X-CSRF-Token': state.csrf },
    })
    if (!response.ok && response.status !== 401)
      throw new Error('Unable to sign out. Please try again.')

    finishAccountSignOut(accountId)
  }
  finally {
    state.signingOut = alreadySigningOut
  }
}

export async function signOut() {
  if (state.signingOut)
    return
  state.signingOut = true
  try {
    await logoutAccount()
    window.location.assign(`${beaconOrigin}/`)
  }
  catch (e) {
    notify((e as Error).message)
  }
  finally {
    state.signingOut = false
  }
}
