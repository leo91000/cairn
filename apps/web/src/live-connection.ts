import type { ChatView } from '../../../packages/contracts/chats'
import type { LiveBatch } from '../../../packages/contracts/live'
import { watch } from 'vue'
import { apiUrl, installationTransport, state } from './api'
import { ProtocolMismatch } from './direct-channel'
import { documentLifetime } from './document-lifetime'
import { observeTransport } from './transport-observation'

export type LiveStatus = 'connecting' | 'live' | 'reconnecting' | 'offline'

// The cursor advances only after the consumer accepts a complete batch. Every
// connection owns its cursor, optionally restored with a matching cached snapshot.
// A viewer following the latest output accepts the recent window in place of a long replay.
// `query` adds request parameters, such as `&list=1` for a stream that carries the list.
// A status with `opening` is sent before creating the source, so a caller can release
// another stream that temporarily occupies this one's slot.
export function liveConnection(path: string, accept: (batch: LiveBatch, cursor: number, signal?: AbortSignal) => void | Promise<void>, status: (value: LiveStatus, opening?: boolean) => void, initial?: { cursor: number, history: string }, followsLatest?: () => boolean, query = '') {
  let cursor = String(initial?.cursor ?? 0)
  let history = initial?.history
  let source: EventSource | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let watchdog: ReturnType<typeof setTimeout> | undefined
  let listDeadline: ReturnType<typeof setTimeout> | undefined
  const pagedList = query.includes('&listPages=1')
  let retriedOpening = false
  let receivingList = false
  let upgradeAfterList = false
  let stopped = false
  let failures = 0
  let resetConsumer = false
  let abort: AbortController | undefined

  function disconnect() {
    receivingList = false
    upgradeAfterList = false
    abort?.abort()
    abort = undefined
    source?.close()
    source = undefined
    clearTimeout(timer)
    clearTimeout(watchdog)
    clearTimeout(listDeadline)
  }

  function retry() {
    disconnect()
    if (stopped || documentLifetime.value.signal.aborted)
      return
    status(navigator.onLine ? 'reconnecting' : 'offline')
    if (navigator.onLine)
      timer = setTimeout(connect, Math.min(15000, 500 * 2 ** Math.min(failures++, 5)))
  }

  function alive() {
    clearTimeout(watchdog)
    watchdog = setTimeout(retry, 45000)
  }

  function connect() {
    disconnect()
    if (stopped || state.redirecting || documentLifetime.value.signal.aborted)
      return
    if (!navigator.onLine) {
      status('offline')
      return
    }

    status(failures ? 'reconnecting' : 'connecting', true)
    const windowed = path !== '/chats/stream'
    const recent = windowed && cursor !== '0' && followsLatest?.()
    // Compact: the list once, then only the conversations that changed (see `nextLiveState`).
    const route = `${path}?after=${cursor}${history ? `&history=${encodeURIComponent(history)}` : ''}${windowed ? '&window=1' : ''}${recent ? '&recent=1' : ''}${query}`
    let current: EventSource
    try {
      current = installationTransport.source(route, apiUrl(route))
    }
    catch (error) {
      if (error instanceof ProtocolMismatch) {
        stopped = true
        status('offline')
        return
      }

      retry()
      return
    }

    source = current
    const controller = new AbortController()
    abort = controller
    let pending: Promise<void> | undefined
    alive()
    current.addEventListener('ping', () => {
      if (source === current && !stopped)
        alive()
    })

    // Never publish a partial list. A reconnect drops any uncommitted pages,
    // so history eviction cannot mistake interrupted delivery for deletions.
    // A transport handover can stall after the conversation arrives. Pings
    // show the connection is alive but cannot complete a missing list.
    // After one early reconnect allow 45 seconds between pages, even if
    // pings keep refreshing the separate connection watchdog.
    function awaitingList() {
      clearTimeout(listDeadline)
      listDeadline = setTimeout(() => {
        retriedOpening = true
        retry()
      }, retriedOpening ? 45000 : 12000)
    }

    if (pagedList)
      awaitingList()
    // A row larger than one page arrives as indexed pieces of its JSON.
    // Keep them local to this source, just like complete uncommitted rows.
    const fragments: string[] = []
    let rows: ChatView[] = []
    current.addEventListener('list-page', (event) => {
      if (source !== current || stopped)
        return
      try {
        const page = JSON.parse((event as MessageEvent).data)
        if (Array.isArray(page)) {
          if (fragments.length || !page.length || page.length > 256)
            throw new Error('Invalid conversation list page')
          rows.push(...page)
        }
        else {
          if (page?.index !== fragments.length || typeof page.data !== 'string' || !page.data || typeof page.last !== 'boolean')
            throw new Error('Invalid conversation list fragment')
          fragments.push(page.data)
          if (page.last) {
            const row = JSON.parse(fragments.join(''))
            if (typeof row?.id !== 'string')
              throw new Error('Invalid conversation list row')
            rows.push(row)
            fragments.length = 0
          }
        }

        receivingList = true
        awaitingList()
        alive()
      }
      catch { retry() }
    })

    // Apply history and cursor changes in order, even when earlier content
    // needs a separate download before it can be accepted.
    const process = (id: string, batch: LiveBatch): void | Promise<void> => {
      if (source !== current || stopped)
        return
      if (history && !batch.history) {
        cursor = '0'
        history = undefined
        retry()
        return
      }

      const accepted = () => {
        if (source !== current || stopped)
          return
        if (batch.state?.chats) {
          retriedOpening = false
          receivingList = false
        }

        resetConsumer = false
        const transport = (current as EventSource & { transportRoute?: 'direct' | 'relay' }).transportRoute
        if (transport)
          observeTransport(transport, path, 'STREAM', Number(id))
        cursor = id
        history = batch.history
        // A conversation can arrive on every attempt while its list fails.
        if (!pagedList || batch.state?.chats)
          failures = 0
        status('live')
        alive()
        if (upgradeAfterList && batch.state?.chats)
          connect()
      }

      const rejected = () => {
        if (source !== current || stopped)
          return
        cursor = '0'
        history = undefined
        resetConsumer = true
        retry()
      }

      try {
        const result = accept(resetConsumer ? { ...batch, reset: true } : batch, Number(id), controller.signal)
        if (result)
          return result.then(accepted).catch(rejected)
        accepted()
      }
      catch {
        rejected()
      }
    }

    current.addEventListener('batch', (event) => {
      if (source !== current || stopped)
        return
      // The list deadline measures delivery, independently of any pending
      // content download. Capture this batch's pages before queuing it.
      let batch: LiveBatch
      try {
        if (fragments.length)
          throw new Error('Incomplete conversation list row')
        if (!/^\d+$/.test(event.lastEventId))
          throw new Error('Invalid stream cursor')
        batch = JSON.parse(event.data) as LiveBatch
        if (rows.length || batch.state?.listCount !== undefined) {
          if (!batch.state || !rows.length || batch.state.listCount !== rows.length || batch.state.chats)
            throw new Error('Incomplete conversation list')
          batch.state.chats = rows
          delete batch.state.listCount
        }

        if (!Array.isArray(batch.events) || typeof batch.reset !== 'boolean' || typeof batch.more !== 'boolean')
          throw new Error('Invalid stream batch')
      }
      catch {
        retry()
        return
      }

      rows = []
      alive()
      if (batch.state?.chats) {
        clearTimeout(listDeadline)
      }
      else if (batch.state?.listPending && !receivingList) {
        receivingList = true
        awaitingList()
      }

      const id = event.lastEventId
      const result = pending ? pending.then(() => process(id, batch)) : process(id, batch)
      if (result) {
        const task = Promise.resolve(result)
        pending = task
        void task.finally(() => {
          if (pending === task)
            pending = undefined
        })
      }
    })
    current.onerror = () => {
      if (source === current)
        retry()
    }
  }

  // A direct connection may become ready during the initial relay snapshot.
  // Finish that list before switching so a slow second read cannot leave
  // the Fil empty. Failures and the delivery deadline still reconnect.
  function transportChanged() {
    if (receivingList && !retriedOpening && state.transportRoute === 'direct') {
      upgradeAfterList = true
      return
    }

    connect()
  }

  function visible() {
    if (!document.hidden)
      connect()
  }

  function offline() {
    disconnect()
    status('offline')
  }

  const stopNavigation = watch(() => [state.redirecting, documentLifetime.value.signal.aborted], connect, { flush: 'sync' })
  window.addEventListener('cairn-transport-change', transportChanged)
  window.addEventListener('online', connect)
  window.addEventListener('offline', offline)
  window.addEventListener('pageshow', visible)
  document.addEventListener('visibilitychange', visible)
  connect()
  return {
    reconnect: connect,
    close() {
      stopped = true
      disconnect()
      stopNavigation()
      window.removeEventListener('cairn-transport-change', transportChanged)
      window.removeEventListener('online', connect)
      window.removeEventListener('offline', offline)
      window.removeEventListener('pageshow', visible)
      document.removeEventListener('visibilitychange', visible)
    },
  }
}
