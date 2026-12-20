import { documentLifetime } from './document-lifetime'

// Hosts the fixed workspace client program (packages/interactive/workspace.js) for one
// interactive block. The program owns every workspace decision; this host only renders
// its view, dispatches the single request it asks for, schedules its ticks while the panel
// is visible and keeps the last confirmed model per account, chat and block revision.

export interface WorkspaceScenario {
  draft: string
  values: Record<string, unknown>
}

export interface WorkspaceBlock {
  id: string
  revision: string
  source: string
  values: Record<string, unknown>
  scenarios: WorkspaceScenario[]
  anchor: string
  draft: string
  valid: boolean
}

/**
 * Optional presentation the program attaches to lines and buttons. Hosts draw it natively;
 * a bubble's author and details live only in `who` and `meta`. Unknown styles fall back to
 * plain text or a default button.
 */
export interface WorkspaceLook {
  /** Lines: status, callout, title, meta, note, chip, bubble, decision, code, added, removed. Buttons: tab, primary, danger, quiet, chip. */
  style?: string
  /** ok, warn, danger, info, sun or sky. */
  tone?: string
  /** A decorative emoji drawn before the text. */
  icon?: string
  /** Consecutive items sharing this value render inside one card. */
  card?: string
  /** A bubble's or decision's author. */
  who?: string
  /** A bubble's details, shown above its text. */
  meta?: string
  /** The current tab. */
  selected?: boolean
  /** The exact instant behind a relative time, for a tooltip. */
  title?: string
}

export type WorkspaceItem
  = | ({ text: string } & WorkspaceLook)
    | ({ action: string, text: string } & WorkspaceLook)
    | {
      name: string
      text: string
      limit: number
      multiline: boolean
    }

/** Opaque to the host, apart from the form values it binds and the flags it must honor. */
export interface WorkspaceModel {
  form?: Record<string, string>
  stale?: boolean
  revoked?: boolean
  message?: string
  [key: string]: unknown
}

export interface WorkspaceRequest {
  manage: boolean
  args: Record<string, unknown>
}

export interface WorkspaceOutput {
  model: WorkspaceModel
  view: WorkspaceItem[]
  request?: WorkspaceRequest
  delay?: number
  copyLink?: string
  restore?: { values: Record<string, unknown>, scenarios: WorkspaceScenario[] }
}

export interface WorkspaceFailure {
  status?: number
  message: string
}

/** Cached models never cross an installation, account, permission, chat, block or block revision. */
export interface WorkspacePartition {
  installationId: string
  accountId: string
  // Owner-only pages, proposals and policy never reach a member's copy.
  role: string
  chatId: string
  // An agent may repeat a block id in a later message: each message keeps its own session.
  messageId: string
  blockId: string
  revision: string
}

export interface WorkspaceDeps {
  program: (input: string, interactive: (input: string) => string) => string
  interactive: (input: string) => string
  /** Resolves with the `data` field of the installation reply. */
  request: (manage: boolean, chatId: string, args: Record<string, unknown>) => Promise<unknown>
  storage?: () => Storage | undefined
  setTimer?: (run: () => void, milliseconds: number) => unknown
  clearTimer?: (timer: unknown) => void
  now?: () => number
  uuid?: () => string
  signal?: () => AbortSignal
}

export interface WorkspaceHost {
  owner: boolean
  fr: boolean
  block: () => WorkspaceBlock
  restore: (restore: NonNullable<WorkspaceOutput['restore']>) => void
  copyLink: (blockId: string) => void
  changed: () => void
}

const CACHE_PREFIX = 'cairn-reply-workspace:'
const CACHE_TTL = 7 * 24 * 60 * 60 * 1000
const CACHE_MAX = 256 * 1024
// Pending dialogs and in-flight requests belong to this page only.
const TRANSIENT = ['waiting', 'confirm', 'review', 'saving', 'stale', 'revoked']

function defaultStorage() {
  try {
    return globalThis.localStorage
  }
  catch {
    return undefined
  }
}

function blockPrefix(partition: WorkspacePartition) {
  const parts = [partition.installationId, partition.accountId, partition.role, partition.chatId, partition.messageId, partition.blockId]
  return `${CACHE_PREFIX}${parts.map(encodeURIComponent).join(':')}:`
}

export function workspaceCacheKey(partition: WorkspacePartition) {
  return blockPrefix(partition) + encodeURIComponent(partition.revision)
}

function storageKeys(storage: Storage) {
  const keys: string[] = []
  for (let i = 0; i < storage.length; i++) {
    const key = storage.key(i)
    if (key !== null)
      keys.push(key)
  }

  return keys
}

/** Removes this block's cached models: every revision, or every revision but the current one. */
export function purgeWorkspaceCache(storage: Storage | undefined, partition: WorkspacePartition, { keepCurrent = false } = {}) {
  if (!storage)
    return
  try {
    const prefix = blockPrefix(partition)
    const current = workspaceCacheKey(partition)
    for (const key of storageKeys(storage)) {
      if (key.startsWith(prefix) && !(keepCurrent && key === current))
        storage.removeItem(key)
    }
  }
  catch { /* Storage denial only loses the offline copy. */ }
}

export function clearWorkspaceCache(storage: Storage | undefined = defaultStorage()) {
  if (!storage)
    return
  try {
    for (const key of storageKeys(storage)) {
      if (key.startsWith(CACHE_PREFIX))
        storage.removeItem(key)
    }
  }
  catch {}
}

export function readWorkspaceCache(storage: Storage | undefined, partition: WorkspacePartition, now = Date.now()): WorkspaceModel | undefined {
  if (!storage)
    return undefined
  // An earlier revision of this block can no longer be restored.
  purgeWorkspaceCache(storage, partition, { keepCurrent: true })
  const key = workspaceCacheKey(partition)
  try {
    const saved = JSON.parse(storage.getItem(key) ?? 'null')
    const fresh = Number.isFinite(saved?.savedAt) && now - saved.savedAt < CACHE_TTL
    if (fresh && saved.model && typeof saved.model === 'object' && !Array.isArray(saved.model))
      return saved.model
    if (saved)
      storage.removeItem(key)
  }
  catch {
    try {
      storage.removeItem(key)
    }
    catch {}
  }

  return undefined
}

export function writeWorkspaceCache(storage: Storage | undefined, partition: WorkspacePartition, model: WorkspaceModel, now = Date.now()) {
  if (!storage)
    return
  const kept: WorkspaceModel = { ...model }
  for (const key of TRANSIENT)
    delete kept[key]
  const key = workspaceCacheKey(partition)
  try {
    const text = JSON.stringify({ savedAt: now, model: kept })
    purgeWorkspaceCache(storage, partition, { keepCurrent: true })
    sweepWorkspaceCache(storage, now)
    if (text.length > CACHE_MAX)
      storage.removeItem(key)
    else
      storage.setItem(key, text)
  }
  catch {
    // Quota or denial: the panel still works online, and no older copy outlives it.
    try {
      storage.removeItem(key)
    }
    catch {}
  }
}

/** Removes every expired snapshot, including blocks nobody reopens. */
function sweepWorkspaceCache(storage: Storage, now: number) {
  for (const key of storageKeys(storage)) {
    if (!key.startsWith(CACHE_PREFIX))
      continue
    try {
      const savedAt = JSON.parse(storage.getItem(key) ?? 'null')?.savedAt
      if (!Number.isFinite(savedAt) || now - savedAt >= CACHE_TTL)
        storage.removeItem(key)
    }
    catch {
      storage.removeItem(key)
    }
  }
}

export interface WorkspaceAnnouncement {
  text: string
  /** Danger lines and unknown outcomes interrupt; other outcomes wait for a pause. */
  assertive: boolean
}

type WorkspaceLine = { text: string } & WorkspaceLook

function isLine(item: WorkspaceItem | undefined): item is WorkspaceLine {
  return !!item && !('name' in item) && !('action' in item)
}

/**
 * What the panel's live region says: the program's message line ("Saved", a refusal, a
 * conflict) and, after a lost answer, the unknown-outcome notice just before its check button.
 */
export function workspaceAnnouncement(model: WorkspaceModel, view: WorkspaceItem[]): WorkspaceAnnouncement {
  const message = typeof model.message === 'string' && model.message
    ? view.find((item): item is WorkspaceLine => isLine(item) && item.text === model.message) ?? { text: model.message }
    : undefined
  const check = view.findIndex(item => 'action' in item && item.action === 'retry')
  const unknown = check > 0 && isLine(view[check - 1]) ? view[check - 1] as WorkspaceLine : undefined
  const text = [message?.text, unknown?.text].filter(Boolean).join('\n')
  const alert = !!message && (message.tone === 'danger' || model.alert === model.message)
  return { text, assertive: !!text && (alert || !!unknown) }
}

/** Maps an API rejection: an HTTP status when the installation answered, none when the outcome is unknown. */
export function workspaceFailure(error: unknown, fr = false): WorkspaceFailure {
  const status = typeof error === 'object' && error !== null && 'status' in error && typeof error.status === 'number' ? error.status : 0
  const message = error instanceof Error ? error.message.trim() : ''
  if (status > 0)
    return { status, message: message || (fr ? 'La demande a échoué. Réessayez.' : 'Request failed. Please try again.') }
  return { message: fr ? 'Connexion indisponible. Le résultat est inconnu.' : 'Connection unavailable. The outcome is unknown.' }
}

export const blockLinkParam = 'block'

/** A link to this chat that opens and highlights the block's workspace. */
export function blockLink(href: string, blockId: string) {
  const url = new URL(href)
  url.hash = ''
  url.search = ''
  url.searchParams.set(blockLinkParam, blockId)
  return url.href
}

let consumedLink = ''
let pendingLink = ''
let claims: Array<() => void> = []

/**
 * The address no longer names a block. The router calls this on every navigation, so following
 * an opened link again works after visiting a page without replies, where nothing claims links.
 */
export function releaseBlockLink() {
  consumedLink = ''
  pendingLink = ''
  claims = []
}

/**
 * Follows a link to the block: `open` runs for the latest message holding that block ID (the
 * last to claim it before `defer` runs), since an agent may repeat a block ID in a later
 * message. Each opened link is handled once, until the address no longer names a block:
 * following it again then opens it again.
 */
export function claimBlockLink(href: string, blockId: string, open: () => void, defer: (run: () => void) => void = run => setTimeout(run, 0)): () => void {
  let url: URL
  try {
    url = new URL(href)
  }
  catch {
    return () => {}
  }

  const linked = url.searchParams.get(blockLinkParam)
  if (linked === null)
    releaseBlockLink()
  if (linked !== blockId || consumedLink === url.href)
    return () => {}

  const target = url.href
  if (pendingLink !== target) {
    pendingLink = target
    claims = []
    defer(() => {
      if (pendingLink !== target)
        return
      const latest = claims.at(-1)
      consumedLink = latest ? target : ''
      pendingLink = ''
      claims = []
      latest?.()
    })
  }

  claims.push(open)
  return () => {
    const i = claims.lastIndexOf(open)
    if (i >= 0)
      claims.splice(i, 1)
    if (pendingLink === target && !claims.length)
      pendingLink = ''
  }
}

export class WorkspaceSession {
  model: WorkspaceModel = {}
  view: WorkspaceItem[] = []
  busy = false
  open = false
  private revoked = false
  private onScreen = false
  private pageVisible = true
  private delay = 0
  private timer: unknown
  private host?: WorkspaceHost
  private last?: { block: WorkspaceBlock, owner: boolean, fr: boolean }
  private disposed = false
  private readonly deps: Required<WorkspaceDeps>

  constructor(public partition: WorkspacePartition, deps: WorkspaceDeps) {
    this.deps = {
      storage: defaultStorage,
      setTimer: (run, milliseconds) => setTimeout(run, milliseconds),
      clearTimer: timer => clearTimeout(timer as ReturnType<typeof setTimeout>),
      now: () => Date.now(),
      uuid: () => crypto.randomUUID(),
      signal: () => documentLifetime.value.signal,
      ...deps,
    }
  }

  get attached() {
    return this.host !== undefined
  }

  get timerArmed() {
    return this.timer !== undefined
  }

  /** Connects the mounted panel. The returned function detaches it and pauses ticks. */
  attach(host: WorkspaceHost) {
    this.host = host
    this.arm()
    return () => {
      if (this.host !== host)
        return
      this.host = undefined
      this.onScreen = false
      this.arm()
    }
  }

  /** Opens the panel from the cached model, marked stale, then asks the program to load it. */
  show() {
    this.open = true
    this.revoked = false
    if (this.model.book && !this.model.stale) {
      this.dispatch('render')
      this.arm()
      return
    }

    if (!this.model.book && !this.busy) {
      const cached = readWorkspaceCache(this.deps.storage(), this.partition, this.deps.now())
      if (cached)
        this.model = { ...cached, stale: true }
    }

    if (!this.dispatch(this.busy ? 'render' : 'open'))
      this.arm()
  }

  hide() {
    this.open = false
    this.arm()
  }

  setVisibility(change: { onScreen?: boolean, pageVisible?: boolean }) {
    const active = this.active()
    if (change.onScreen !== undefined)
      this.onScreen = change.onScreen
    if (change.pageVisible !== undefined)
      this.pageVisible = change.pageVisible
    if (active !== this.active())
      this.arm()
  }

  setField(name: string, value: string) {
    this.model.form = { ...this.model.form, [name]: value }
    this.dispatch('render')
  }

  /**
   * Runs the program for an event. A user action or tick is ignored while a request is in
   * flight, so a repeated click can never send a second request for this block.
   */
  dispatch(event?: string, extra: { response?: unknown, failure?: WorkspaceFailure } = {}) {
    const settled = event === 'received' || event === 'failed'
    if (this.disposed || (this.busy && !settled && event !== 'render' && event !== undefined))
      return false
    // Once access ended, block edits must not replace the revocation notice with a Reload prompt.
    if (this.revoked && event === 'render')
      return false
    if (this.host)
      this.last = { block: this.host.block(), owner: this.host.owner, fr: this.host.fr }
    if (!this.last)
      return false

    const input = {
      event,
      model: this.model,
      block: this.last.block,
      owner: this.last.owner,
      chat: this.partition.chatId,
      uuid: this.deps.uuid(),
      now: this.deps.now(),
      fr: this.last.fr,
      ...extra,
    }
    let output: WorkspaceOutput
    try {
      output = JSON.parse(this.deps.program(JSON.stringify(input), this.deps.interactive))
    }
    catch {
      // The answer arrived, so nothing waits any more. A write already sent keeps its
      // unknown outcome to check, even when the program cannot evaluate the answer. Only
      // writes with a requestId replay and settle that marker; receipts and the policy
      // recover by their own checks.
      const pending = this.model.waiting as { requestId?: unknown } | undefined
      if (settled && pending) {
        const model: WorkspaceModel = { ...this.model }
        delete model.waiting
        if (typeof pending.requestId === 'string') {
          model.retry = pending
          writeWorkspaceCache(this.deps.storage(), this.partition, model, this.deps.now())
        }

        this.model = model
      }

      // The block stays usable; the button evaluates the program again, as on Android.
      this.view = [
        { text: this.last.fr ? 'Espace de travail indisponible. Le bloc reste utilisable.' : 'Workspace unavailable. The block stays usable.' },
        { action: !this.model.book && !this.model.retry ? 'open' : 'render', text: this.last.fr ? 'Réessayer' : 'Retry' },
      ]
      this.schedule(0)
      this.host?.changed()
      return true
    }

    this.view = output.view ?? []
    if (output.model?.revoked) {
      // Access ended or the block is gone: forget the copy and keep only the explanation.
      purgeWorkspaceCache(this.deps.storage(), this.partition)
      this.revoked = true
      this.model = { message: output.model.message, alert: output.model.message }
      this.schedule(0)
      this.host?.changed()
      return true
    }

    this.revoked = false
    this.model = output.model ?? {}
    // Every answer is kept, so a write checked or settled since never comes back.
    if (settled)
      writeWorkspaceCache(this.deps.storage(), this.partition, this.model, this.deps.now())
    if (output.restore)
      this.host?.restore(output.restore)
    if (output.copyLink)
      this.host?.copyLink(output.copyLink)
    this.schedule(output.delay ?? 0)
    if (output.request)
      this.send(output.request)
    this.host?.changed()
    return true
  }

  /** Stops the session; with `gone`, a mounted panel drops its content and says why. */
  dispose(gone = false) {
    this.disposed = true
    if (gone && this.host) {
      const notice = this.host.fr ? 'Cette conversation n’est plus disponible.' : 'This conversation is no longer available.'
      this.model = { message: notice, alert: notice }
      this.view = [{
        text: notice,
        style: 'callout',
        tone: 'danger',
        icon: '⛔',
      }]
      this.busy = false
      this.host.changed()
    }

    this.host = undefined
    this.delay = 0
    this.arm()
  }

  private send(request: WorkspaceRequest) {
    this.busy = true
    const fr = this.last?.fr ?? false
    const lifetime = this.deps.signal()
    let pending: Promise<unknown>
    try {
      pending = this.deps.request(request.manage, this.partition.chatId, request.args)
    }
    catch (error) {
      pending = Promise.reject(error)
    }

    pending.then((response) => {
      this.busy = false
      this.dispatch('received', { response })
    }, (error) => {
      this.busy = false
      // A pagehide / BFCache abort ends the fetch locally without leaving an unknown-outcome
      // marker in localStorage; clear waiting so a restored page can reload cleanly.
      const aborted = typeof error === 'object' && error !== null && 'name' in error && error.name === 'AbortError'
      if (aborted && lifetime.aborted) {
        const model: WorkspaceModel = { ...this.model }
        delete model.waiting
        if (model.book)
          model.stale = true
        this.model = model
        this.dispatch('render')
        return
      }

      this.dispatch('failed', { failure: workspaceFailure(error, fr) })
    })
  }

  private active() {
    return this.open && this.onScreen && this.pageVisible && !!this.host && !this.disposed
  }

  // An output that keeps the delay keeps the pending deadline, so typing, block
  // changes or playback never postpone a subscription or an autosave.
  private schedule(delay: number) {
    const next = delay > 0 ? delay : 0
    if (next === this.delay && this.timer !== undefined)
      return
    this.delay = next
    this.arm()
  }

  // At most one timer per block. Leaving the screen pauses it; returning restarts the delay.
  private arm() {
    if (this.timer !== undefined) {
      this.deps.clearTimer(this.timer)
      this.timer = undefined
    }

    if (!this.delay || !this.active())
      return
    this.timer = this.deps.setTimer(() => {
      this.timer = undefined
      if (this.active() && !this.busy)
        this.dispatch('tick')
    }, this.delay)
  }
}

const sessions = new Map<string, WorkspaceSession>()

function sessionKey(partition: WorkspacePartition) {
  return JSON.stringify([partition.installationId, partition.accountId, partition.role, partition.chatId, partition.messageId, partition.blockId])
}

const MAX_SESSIONS = 32

/**
 * The block's session, kept across re-renders of the message list. A new block
 * revision drops the old model and its snapshots, as on Android; at most 32
 * sessions stay in memory and an open or busy one is never evicted.
 */
export function replyWorkspace(partition: WorkspacePartition, deps: WorkspaceDeps) {
  const key = sessionKey(partition)
  let session = sessions.get(key)
  if (session && session.partition.revision !== partition.revision) {
    session.dispose()
    sessions.delete(key)
    purgeWorkspaceCache(deps.storage ? deps.storage() : defaultStorage(), partition, { keepCurrent: true })
    session = undefined
  }

  if (session) {
    // Most recently used last.
    sessions.delete(key)
    sessions.set(key, session)
    return session
  }

  session = new WorkspaceSession(partition, deps)
  sessions.set(key, session)
  while (sessions.size > MAX_SESSIONS) {
    let evicted = false
    for (const [oldest, candidate] of sessions) {
      // An open panel that is no longer mounted can go; one on screen or busy cannot.
      if ((candidate.open && candidate.attached) || candidate.busy || candidate === session)
        continue
      candidate.dispose()
      sessions.delete(oldest)
      evicted = true
      break
    }

    if (!evicted)
      break
  }

  return session
}

export function peekReplyWorkspace(partition: WorkspacePartition) {
  return sessions.get(sessionKey(partition))
}

/** A deleted chat: drop its models in memory and its snapshots for every account on this device. */
export function forgetChatWorkspaces(installationId: string, chatId: string, storage: Storage | undefined = defaultStorage()) {
  for (const [key, session] of sessions) {
    if (session.partition.installationId === installationId && session.partition.chatId === chatId) {
      session.dispose(true)
      sessions.delete(key)
    }
  }

  if (!storage)
    return
  try {
    for (const key of storageKeys(storage)) {
      if (!key.startsWith(CACHE_PREFIX))
        continue
      const [installation, , , chat] = key.slice(CACHE_PREFIX.length).split(':')
      if (installation === encodeURIComponent(installationId) && chat === encodeURIComponent(chatId))
        storage.removeItem(key)
    }
  }
  catch {}
}

/** Sign-out: drop every model in memory and on this device. */
export function clearReplyWorkspaces(storage: Storage | undefined = defaultStorage()) {
  for (const session of sessions.values())
    session.dispose()
  sessions.clear()
  clearWorkspaceCache(storage)
}
