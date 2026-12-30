import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ChatActivityPage } from '../../../packages/contracts/generated/typescript/ChatActivityPage'
import type { ReadChatActivityInput } from '../../../packages/contracts/generated/typescript/ReadChatActivityInput'
import type {
  HistoryPage,
  LiveBatch,
  LiveState,
  TimelineEntry,
} from '../../../packages/contracts/live'
import type { FoldedActivity } from './activity'
import type { CachedHistory, ReadingPosition } from './history-cache'
import type { LiveStatus } from './live-connection'
import {
  computed,
  onScopeDispose,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { clearDetails } from './activity-details'
import { api, ApiError, state } from './api'
import {
  cacheScope,
  clearHistoryCache,
  knownScope,
  peekHistory,
  prepareHistory,
  readHistory,
  removeHistory,
  writeHistory,
} from './history-cache'
import { readLargeEvents, readLargeTimeline } from './large-timeline'
import { liveConnection } from './live-connection'
import { nextLiveState } from './live-state'
import { useLiveSync } from './live-sync'
import { LiveTimeline, unfoldEvents } from './live-timeline'
import { clearSubagentSteps } from './subagent-steps'

/** A revalidation that takes longer than this says so; a quick one stays silent. */
const SLOW_UPDATE = 1000
/** Saving serializes the whole conversation: streaming output saves at most this often. */
const SAVE_DELAY = 2000
const SCROLL_QUIET_MS = 200
const MAX_SAVE_DELAY = 10000

/** Saved conversations belong to the signed-in session of an installation. */
export function cacheSession() {
  return state.installationId ? `${state.installationId}:${state.csrf}` : state.csrf
}

/** Reads a saved conversation into memory, so opening it shows it before the next paint. */
export async function warmHistory(path: string) {
  if (!state.authenticated || state.signingOut || !state.csrf)
    return
  const session = cacheSession()
  const scope = knownScope(session) ?? await cacheScope(session).catch(() => undefined)
  if (scope)
    await prepareHistory(scope, path)
}

/** What a conversation's stream would send first, read ahead of opening it. */
export interface OpeningBatches { batches: LiveBatch[], cursor: number }

/**
 * The saved copy a fresh reader would hold after the opening batches, as the stream applies
 * them; nothing when they do not complete the window.
 */
export async function openingHistory(path: string, opening: OpeningBatches, signal?: AbortSignal): Promise<CachedHistory | undefined> {
  let accumulator = new LiveTimeline()
  let detail: LiveState | undefined
  let history: string | undefined
  let oldest = 0
  let older = false
  let complete = false
  for (const batch of opening.batches) {
    const [large, events] = await Promise.all([
      readLargeTimeline(path, batch.largeEntries ?? [], signal),
      readLargeEvents(path, batch.events, signal),
    ])
    if (batch.reset) {
      accumulator = new LiveTimeline()
      oldest = 0
      older = false
    }

    accumulator.apply(events, [...(batch.entries ?? []), ...large.map(entry => ({ kind: 'upsert' as const, entry }))])
    detail = nextLiveState(detail, batch.state, batch.chatChanges)
    history = batch.history
    if (batch.oldest !== undefined && (batch.reset || !oldest || batch.oldest <= oldest)) {
      oldest = batch.oldest
      older = batch.hasOlder ?? false
    }

    complete = !batch.more
  }

  if (!complete || !detail || !history || opening.cursor < accumulator.cursor)
    return undefined
  return {
    version: 2,
    cursor: opening.cursor,
    history,
    state: detail,
    events: accumulator.events,
    entries: accumulator.entries(),
    oldest,
    hasOlder: older,
    savedAt: Date.now(),
  }
}

// One read-ahead at a time: a newer one replaces it.
let ahead: { path: string, controller: AbortController } | undefined
let aheadTurn = 0

/**
 * Reads a conversation's opening ahead of opening it, as a pointer resting on its Fil row
 * does, and saves it: opening then shows it at once and the stream resumes from its cursor.
 * A saved copy, even an outdated one, resumes from its own cursor and keeps its loaded pages
 * and position: only a conversation without one is read, and never offline or signed out.
 */
export async function readAhead(path: string, chatId: string) {
  if (ahead?.path === path)
    return
  cancelReadAhead()
  const turn = aheadTurn
  if (!state.authenticated || state.signingOut || !state.csrf || (typeof navigator !== 'undefined' && navigator.onLine === false))
    return
  const session = cacheSession()
  const scope = knownScope(session) ?? await cacheScope(session).catch(() => undefined)
  if (!scope || turn !== aheadTurn)
    return
  const saved = await prepareHistory(scope, path)
  if (saved || turn !== aheadTurn)
    return

  const controller = new AbortController()
  ahead = { path, controller }
  try {
    const opening = await api<OpeningBatches>(`/chats/${encodeURIComponent(chatId)}/opening`, { signal: controller.signal })
    const record = await openingHistory(path, opening, controller.signal)
    if (!record || controller.signal.aborted || session !== cacheSession() || state.signingOut)
      return
    // A reader that saved the conversation meanwhile keeps its own copy.
    if (peekHistory(scope, path))
      return
    await writeHistory(scope, path, { ...record, position: undefined })
    if (turn === aheadTurn)
      await prepareHistory(scope, path)
  }
  catch { /* Opening reads the stream as before. */ }
  finally {
    if (ahead?.controller === controller)
      ahead = undefined
  }
}

/** Stops a read-ahead in progress, as when the reader opens the conversation itself. */
export function cancelReadAhead() {
  aheadTurn++
  ahead?.controller.abort()
  ahead = undefined
}

/** The end of the history: activity reads never stop before it. */
const HISTORY_END = 9_007_199_254_740_991

/** The calls a folded run stands for, read in pages. */
export async function readFolded(path: string, folded: FoldedActivity, signal?: AbortSignal): Promise<ChatEvent[]> {
  const events: ChatEvent[] = []
  let after = folded.from - 1
  for (;;) {
    const input: ReadChatActivityInput = {
      chatId: folded.chatId,
      after,
      before: Math.min(folded.to + 1, HISTORY_END),
      finishedFrom: folded.first,
    }
    const page = await api<ChatActivityPage>(`${path.replace(/\/stream$/, '')}/activity`, {
      method: 'POST',
      body: JSON.stringify(input),
      signal,
    })
    events.push(...await readLargeEvents(path, page.events, signal))
    if (!page.hasMore || page.nextAfter <= after)
      break
    after = page.nextAfter
  }

  return events
}

export interface LiveRunOptions {
  /**
   * Whether a saved conversation still matches what the server holds. Every saved copy
   * shows at once; an outdated one says it is updating until the stream completes it.
   */
  current?: (saved: CachedHistory) => boolean
  /** An explicit request to join the latest messages overrides a previously paused reader. */
  joinLatest?: () => boolean
  /** The stream also carries the conversation list, so the tab needs no second stream. */
  list?: boolean
  /** Where the stream's state is saved, when another path names it better than the one opened. */
  savedAs?: (state: LiveState) => string | undefined
  /** Whether the stream's state is saved at all; the list stream's list is saved apart. */
  save?: boolean
}

// A view shows its own stream only: switching paths clears the previous data at once, so
// a saved conversation shows immediately and anything else waits for its first snapshot.
export function useLiveRun(path: () => string | undefined, options: LiveRunOptions = {}) {
  // Each accepted batch publishes a new immutable snapshot. Proxying every event
  // and timeline card on first display only repeats that work on revalidation.
  const snapshot = shallowRef<LiveState>()
  const events = shallowRef<ChatEvent[]>([])
  /** Timeline cards, in the order they first appeared. */
  const timeline = shallowRef<TimelineEntry[]>([])
  const status = ref<LiveStatus>('connecting')
  const slow = ref(false)
  const sync = useLiveSync(options.current)
  const replayRevision = ref(0)
  const {
    catchingUp,
    restored,
    synced,
    stale,
  } = sync
  // A conversation owns the shell's list while connecting, then only while its stream
  // can deliver it. Terminal failures release that job.
  const carriesList = ref(false)
  const error = ref('')
  // A checkpoint for the next mount, persistence and reconnect. Making this
  // reactive would render the chat and every loaded row on each scroll event.
  let position: ReadingPosition | undefined
  const hasOlder = ref(false)
  const loadingOlder = ref(false)
  const olderError = ref('')
  let fetchOlder: (() => Promise<void>) | undefined
  const loadOlder = () => fetchOlder?.()
  let unfold: ((folded: FoldedActivity) => Promise<void>) | undefined
  /** Replaces a folded run of calls by the calls it stands for, saved with the history. */
  const expandFolded = async (folded: FoldedActivity) => {
    if (!unfold)
      throw new Error('The conversation is not open')
    await unfold(folded)
  }

  let connection: ReturnType<typeof liveConnection> | undefined
  let disposed = false
  let generation = 0
  let persist: (() => void) | undefined
  let saveTimer: ReturnType<typeof setTimeout> | undefined
  let lastScroll = -Infinity
  let slowTimer: ReturnType<typeof setTimeout> | undefined

  function scheduleSave() {
    if (saveTimer !== undefined)
      return
    // A long timeline can take several frames to serialize. Wait for a
    // pause in scrolling, with a deadline even for a continuous gesture.
    // Navigation, hiding the page and disposal still flush immediately.
    const deadline = performance.now() + MAX_SAVE_DELAY

    function save() {
      const delay = Math.min(lastScroll + SCROLL_QUIET_MS, deadline) - performance.now()
      if (delay > 0) {
        saveTimer = setTimeout(save, Math.ceil(delay))
        return
      }

      saveTimer = undefined
      persist?.()
    }

    saveTimer = setTimeout(save, SAVE_DELAY)
  }

  function savePosition(value: ReadingPosition, key?: string) {
    if (key && key !== path())
      return
    position = value
    if (!value.follow)
      lastScroll = performance.now()
    scheduleSave()
  }

  function setStatus(value: LiveStatus) {
    status.value = value
    clearTimeout(slowTimer)
    slow.value = false
    if (value === 'connecting')
      slowTimer = setTimeout(() => slow.value = true, SLOW_UPDATE)
  }

  async function open(value: string, current: number, session: string) {
    // A conversation read earlier in this page shows in the same task, before any paint.
    let scope = knownScope(session)
    let cached = scope ? peekHistory(scope, value) : undefined
    if (!cached) {
      scope = await cacheScope(session).catch(() => undefined)
      cached = scope ? await readHistory(scope, value) : undefined
      if (disposed || current !== generation)
        return
    }

    if (options.list) {
      // A bounded diagnostic for the most recent opening. Keep IDs and content out.
      performance.clearMarks('cairn:conversation-source')
      performance.mark('cairn:conversation-source', { detail: cached ? 'cached' : 'uncached' })
    }

    let accumulator: LiveTimeline | undefined
    let detail = cached?.state
    let cursor = cached?.cursor ?? 0
    let history = cached?.history
    let oldest = cached?.oldest ?? 0
    // Applied with the complete snapshot, so a resumed view keeps its own pagination meanwhile.
    let older = cached?.hasOlder ?? false
    // Counts history replacements: a page requested before one no longer joins the rows.
    let replacements = 0
    // The stream and the rendered feed must agree on whether to skip a long backlog.
    position = options.joinLatest?.() ? undefined : cached?.position

    // A saved window is already ordered for display. Index it only if the
    // stream changes the timeline or the reader requests another page.
    function changes() {
      if (accumulator)
        return accumulator.copy()
      const next = new LiveTimeline()
      next.restore(events.value, cursor, timeline.value)
      return next
    }

    function show() {
      if (!accumulator)
        return
      events.value = accumulator.events
      timeline.value = accumulator.entries()
    }

    if (cached) {
      hasOlder.value = older
      sync.restore(cached)
      snapshot.value = cached.state
      events.value = cached.events
      timeline.value = cached.entries
    }

    // A copy opened under another path is also saved where other openings look for it.
    const saved = () => [...new Set([value, (detail && options.savedAs?.(detail)) || value])]
    persist = () => {
      if (options.save === false || !scope || !sync.complete || !detail || !history || current !== generation || !state.authenticated || state.signingOut)
        return
      const record = {
        version: 2 as const,
        cursor,
        history,
        state: detail,
        events: events.value,
        entries: timeline.value,
        oldest,
        hasOlder: older,
        savedAt: Date.now(),
        position,
      }
      void writeHistory(scope, saved(), record)
    }

    fetchOlder = async () => {
      if (!history || !hasOlder.value || loadingOlder.value)
        return
      const expected = history
      const before = oldest
      const baseline = replacements
      loadingOlder.value = true
      olderError.value = ''
      try {
        const page = await api<HistoryPage>(`${value.replace(/\/stream$/, '')}/history?before=${before}&history=${encodeURIComponent(expected)}`)
        const large = await readLargeTimeline(value, page.largeEntries ?? [])
        const events = await readLargeEvents(value, page.events)
        if (disposed || current !== generation || history !== expected || page.history !== expected || replacements !== baseline)
          return
        if (page.hasOlder && page.oldest >= before)
          throw new Error('Invalid history page')
        const candidate = changes()
        candidate.merge(events, [...page.entries, ...large])
        accumulator = candidate
        oldest = page.oldest
        older = page.hasOlder
        hasOlder.value = older
        replayRevision.value++
        show()
        scheduleSave()
      }
      catch (e) {
        if (current === generation)
          olderError.value = e instanceof Error ? e.message : 'Unable to load history'
      }
      finally {
        if (current === generation)
          loadingOlder.value = false
      }
    }

    unfold = async (folded) => {
      const baseline = replacements
      const calls = await readFolded(value, folded)
      if (disposed || current !== generation)
        return
      // The history was replaced meanwhile: expand the run if it is still folded there, as
      // Android does, or say so.
      const stillFolded = (accumulator?.events ?? events.value).some(event => event.id === folded.eventId && event.type === 'activity.folded')
      if (replacements !== baseline && !stillFolded)
        throw new Error('The history changed. Try again.')
      const candidate = changes()
      candidate.expand(folded.eventId, calls)
      accumulator = candidate
      replayRevision.value++
      // A copy shown while the stream completes it opens as well; the stream shows the rest.
      if (sync.complete)
        show()
      else
        events.value = unfoldEvents(events.value, folded.eventId, calls)
      scheduleSave()
    }

    let checking = false
    let confirmingConnection = false
    // The stream reads the same opening: a read ahead of it has nothing left to do.
    if (ahead?.path === value)
      cancelReadAhead()
    connection = liveConnection(value, (batch, accepted, signal) => {
      const apply = (large: TimelineEntry[], incoming = batch.events) => {
        if (signal?.aborted || disposed || current !== generation)
          return
        const revision = batch.state?.historyRevision
        if (revision) {
          const revisionKey = state.installationId ? `conversation-history-revision:${state.installationId}` : 'conversation-history-revision'
          try {
            // A revision seen for the first time invalidates nothing, as on Android: other
            // installations keep their saved conversations.
            const known = localStorage.getItem(revisionKey)
            if (known !== revision) {
              if (known !== null)
                void clearHistoryCache()
              localStorage.setItem(revisionKey, revision)
            }
          }
          catch { void clearHistoryCache() }
        }

        const reset = batch.reset || (history && batch.history !== history)
          || (batch.state && detail?.execution?.chatId !== batch.state.execution?.chatId)
        if (reset) {
          replacements++
          accumulator = new LiveTimeline()
          oldest = 0
          older = false
          sync.invalidate()
          position = undefined
          olderError.value = ''
          if (scope)
            saved().forEach(path => void removeHistory(scope, path))
        }

        // Persist a complete snapshot only. An interrupted catch-up cannot corrupt it.
        const changed = reset || incoming.length || batch.entries?.length || large.length || accepted !== cursor
        if (changed) {
          const candidate = changes()
          candidate.apply(incoming, [...(batch.entries ?? []), ...large.map(entry => ({ kind: 'upsert' as const, entry }))], accepted)
          accumulator = candidate
        }

        detail = nextLiveState(detail, batch.state, batch.chatChanges)
        carriesList.value = !!options.list && !!(detail?.chats || detail?.listPending)

        cursor = accepted
        history = batch.history
        // Revalidation describes the server's recent window, not the pages already read.
        // Keep the earliest loaded boundary unless the stream replaces the history.
        if (batch.oldest !== undefined && (reset || !oldest || batch.oldest <= oldest)) {
          oldest = batch.oldest
          older = batch.hasOlder ?? false
        }

        // An already-synced conversation keeps showing its last complete copy
        // during replay. Mark the final render even if batches arrive in one tick.
        const completingReplay = confirmingConnection || !sync.complete
        if (sync.accept(batch)) {
          confirmingConnection = false
          if (completingReplay)
            replayRevision.value++

          hasOlder.value = older
          snapshot.value = detail
          if (changed || accumulator?.events !== events.value)
            show()
          scheduleSave()
        }

        error.value = ''
      }

      if (batch.largeEntries?.length || batch.events.some(event => event.payload?._cairnEventContent === true)) {
        return Promise.all([
          readLargeTimeline(value, batch.largeEntries ?? [], signal),
          readLargeEvents(value, batch.events, signal),
        ]).then(([large, events]) => apply(large, events))
      }

      apply([])
    }, (connectionStatus, opening = false) => {
      if (opening)
        confirmingConnection = true
      if (options.list && opening)
        carriesList.value = true
      setStatus(connectionStatus)
      if (connectionStatus !== 'reconnecting')
        return
      if (checking)
        return
      checking = true
      void api(value.replace(/\/stream$/, '')).catch((e) => {
        if (!disposed && current === generation && e instanceof ApiError && [401, 403, 404, 409].includes(e.status)) {
          sync.invalidate()
          clearTimeout(saveTimer)
          error.value = e.message
          carriesList.value = false
          connection?.close()
          snapshot.value = undefined
          events.value = []
          timeline.value = []
          if (scope)
            saved().forEach(path => void removeHistory(scope, path))
        }
      }).finally(() => { checking = false })
    }, cached ? { cursor: cached.cursor, history: cached.history } : undefined, () => position?.follow ?? true, options.list ? '&list=1&listPages=1' : value === '/chats/stream' ? '&listPages=1' : '')
  }

  watch([path, () => state.authenticated && !state.signingOut, () => state.csrf], ([value, enabled]) => {
    persist?.()
    const current = ++generation
    connection?.close()
    clearTimeout(saveTimer)
    saveTimer = undefined
    lastScroll = -Infinity
    persist = undefined
    fetchOlder = undefined
    unfold = undefined
    loadingOlder.value = false
    olderError.value = ''
    position = undefined
    sync.reset()
    hasOlder.value = false
    snapshot.value = undefined
    events.value = []
    timeline.value = []
    setStatus('connecting')
    error.value = ''
    carriesList.value = !!value && enabled && !!options.list
    if (!enabled) {
      void clearHistoryCache()
      // Details and steps read for the previous session stay with it.
      clearDetails()
      clearSubagentSteps()
      cancelReadAhead()
      return
    }

    if (value)
      void open(value, current, cacheSession())
  }, { immediate: true, flush: 'sync' })
  const leaving = () => persist?.()
  const hidden = () => document.hidden && persist?.()
  window.addEventListener('pagehide', leaving)
  document.addEventListener('visibilitychange', hidden)
  onScopeDispose(() => {
    window.removeEventListener('pagehide', leaving)
    document.removeEventListener('visibilitychange', hidden)
    persist?.()
    clearTimeout(saveTimer)
    clearTimeout(slowTimer)
    disposed = true
    generation++
    connection?.close()
  })
  return {
    snapshot,
    restored,
    carriesList,
    hasOlder,
    loadingOlder,
    olderError,
    loadOlder,
    expandFolded,
    events,
    timeline,
    catchingUp,
    synced,
    replayRevision,
    error,
    get position() { return position },
    savePosition,
    connectionNotice: computed(() => error.value ? '' : status.value === 'offline' ? (snapshot.value ? 'Offline · showing saved conversation' : 'Offline') : status.value === 'reconnecting' ? 'Reconnecting…' : snapshot.value && (stale.value || (status.value === 'connecting' && slow.value)) ? 'Updating…' : ''),
    reconnect: () => connection?.reconnect(),
  }
}
