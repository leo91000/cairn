import type { LiveBatch } from '../../../packages/contracts/live'
import { watch } from 'vue'
import { apiUrl, installationTransport, state } from './api'
import { ProtocolMismatch } from './direct-channel'
import { documentLifetime } from './document-lifetime'
import { liveDelivery } from './live-delivery'
import { LiveFrames } from './live-frames'
import { observeTransport } from './transport-observation'

export type LiveStatus = 'connecting' | 'live' | 'reconnecting' | 'offline'

type Connection
  = | { kind: 'idle' | 'closed' }
    | { kind: 'opening' }
    | { kind: 'backoff', timer: ReturnType<typeof setTimeout> }
    | {
      kind: 'connected'
      source: EventSource
      controller: AbortController
      delivery: ReturnType<typeof liveDelivery>
    }

// The cursor advances only after the consumer accepts a complete batch. Every
// connection owns its cursor, optionally restored with a matching cached snapshot.
// A viewer following the latest output accepts the recent window in place of a long replay.
// `query` adds request parameters, such as `&list=1` for a stream that carries the list.
// A status with `opening` is sent before creating the source, so a caller can release
// another stream that temporarily occupies this one's slot.
export function liveConnection(path: string, accept: (batch: LiveBatch, cursor: number, signal?: AbortSignal) => void | Promise<void>, status: (value: LiveStatus, opening?: boolean) => void, initial?: { cursor: number, history: string }, followsLatest?: () => boolean, query = '') {
  let cursor = String(initial?.cursor ?? 0)
  let history = initial?.history
  const pagedList = query.includes('&listPages=1')
  let connection: Connection = { kind: 'idle' }
  let afterStall = false
  let failures = 0
  let resetConsumer = false

  function disconnect(next: 'closed' | 'idle' = 'idle') {
    const previous = connection
    if (previous.kind === 'closed')
      return
    // Revoke ownership before aborting: callbacks can run synchronously.
    connection = { kind: next }
    if (previous.kind === 'backoff')
      clearTimeout(previous.timer)
    if (previous.kind === 'connected') {
      previous.delivery.close()
      previous.controller.abort()
      previous.source.close()
    }
  }

  function retry() {
    disconnect()
    if (connection.kind !== 'idle' || documentLifetime.value.signal.aborted)
      return
    if (!navigator.onLine) {
      status('offline')
      return
    }

    const delay = Math.min(15000, 500 * 2 ** Math.min(failures++, 5))
    connection = { kind: 'backoff', timer: setTimeout(connect, delay) }
    status('reconnecting')
  }

  function connect() {
    disconnect()
    if (connection.kind !== 'idle' || state.redirecting || documentLifetime.value.signal.aborted)
      return
    if (!navigator.onLine) {
      status('offline')
      return
    }

    const opening = { kind: 'opening' } as const
    connection = opening
    status(failures ? 'reconnecting' : 'connecting', true)
    if (connection !== opening)
      return
    const windowed = path !== '/chats/stream'
    const recent = windowed && cursor !== '0' && followsLatest?.()
    // Compact: the list once, then only the conversations that changed (see `nextLiveState`).
    const route = `${path}?after=${cursor}${history ? `&history=${encodeURIComponent(history)}` : ''}${windowed ? '&window=1' : ''}${recent ? '&recent=1' : ''}${query}`
    let current: EventSource
    try {
      current = installationTransport.source(route, apiUrl(route))
    }
    catch (error) {
      if (connection !== opening)
        return
      if (error instanceof ProtocolMismatch) {
        disconnect('closed')
        status('offline')
        return
      }

      retry()
      return
    }

    if (connection !== opening) {
      current.close()
      return
    }

    const controller = new AbortController()
    const active = () => !controller.signal.aborted
    const frames = new LiveFrames()
    const delivery = liveDelivery(pagedList, afterStall, (reason) => {
      if (!active())
        return
      if (reason === 'stalled')
        afterStall = true
      retry()
    })
    connection = {
      kind: 'connected',
      source: current,
      controller,
      delivery,
    }
    let pending: Promise<void> | undefined
    current.addEventListener('ping', () => {
      if (active())
        delivery.alive()
    })
    current.addEventListener('list-page', (event) => {
      if (!active())
        return
      try {
        frames.page((event as MessageEvent).data)
        delivery.page()
      }
      catch { retry() }
    })

    // Apply history and cursor changes in order, even when earlier content
    // needs a separate download before it can be accepted.
    const process = (id: string, batch: LiveBatch): void | Promise<void> => {
      if (!active())
        return
      if (history && !batch.history) {
        cursor = '0'
        history = undefined
        retry()
        return
      }

      const accepted = () => {
        if (!active())
          return
        const upgrade = delivery.accepted(batch)
        if (batch.state?.chats)
          afterStall = false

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
        if (!active())
          return
        delivery.alive()
        if (upgrade)
          connect()
      }

      const rejected = () => {
        if (!active())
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
      if (!active())
        return
      const id = event.lastEventId
      let batch: LiveBatch | undefined
      try {
        batch = frames.batch(event.data, id)
        delivery.received(batch)
      }
      catch {
        retry()
        return
      }

      if (!batch)
        return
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
      if (active())
        retry()
    }
  }

  // A direct connection may become ready during the initial relay snapshot.
  // Finish that list before switching so a slow second read cannot leave
  // the Fil empty. Failures and the delivery deadline still reconnect.
  function transportChanged() {
    if (connection.kind === 'connected' && state.transportRoute === 'direct' && connection.delivery.deferUpgrade())
      return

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
      disconnect('closed')
      stopNavigation()
      window.removeEventListener('cairn-transport-change', transportChanged)
      window.removeEventListener('online', connect)
      window.removeEventListener('offline', offline)
      window.removeEventListener('pageshow', visible)
      document.removeEventListener('visibilitychange', visible)
    },
  }
}
