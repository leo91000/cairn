import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { state } from '../src/api'
import { liveConnection } from '../src/live-connection'

class Source extends EventTarget {
  static instances: Source[] = []
  closed = false
  onerror?: () => void
  constructor(readonly url: string) {
    super()
    Source.instances.push(this)
  }

  close() { this.closed = true }
  batch(id: string, data = '{"events":[],"reset":false,"more":false}') {
    this.dispatchEvent(new MessageEvent('batch', { lastEventId: id, data }))
  }
}

beforeEach(() => {
  vi.useFakeTimers()
  state.redirecting = false
  state.transportRoute = 'relay'
  Source.instances = []
  vi.stubGlobal('EventSource', Source)
  vi.stubGlobal('window', new EventTarget())
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }))
  vi.stubGlobal('navigator', { onLine: true })
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it('resumes only accepted batches and ignores callbacks from a replaced connection', () => {
  const accept = vi.fn()
  const status = vi.fn()
  const connection = liveConnection('/runs/r/stream', accept, status)
  const original = Source.instances[0]
  original.batch('9')
  original.batch('10', 'broken JSON')
  expect(original.closed).toBe(true)
  vi.advanceTimersByTime(500)
  expect(Source.instances[1].url).toBe('/api/runs/r/stream?after=9&window=1')
  original.batch('11')
  expect(accept).toHaveBeenCalledTimes(1)
  Source.instances[1].batch('10')
  expect(status).toHaveBeenLastCalledWith('live')
  connection.close()
  original.dispatchEvent(new MessageEvent('ping', { data: '{}' }))
  expect(vi.getTimerCount()).toBe(0)
  window.dispatchEvent(new Event('online'))
  document.dispatchEvent(new Event('visibilitychange'))
  vi.advanceTimersByTime(60000)
  expect(Source.instances).toHaveLength(2)
})

it('does not advance the cursor while an oversized card is still loading', async () => {
  let complete: (() => void) | undefined
  const accept = vi.fn().mockImplementationOnce(() => new Promise<void>((resolve) => {
    complete = resolve
  }))
  const connection = liveConnection('/runs/r/stream', accept, vi.fn(), { cursor: 7, history: 'v2:r:1' })
  const first = Source.instances[0]
  first.batch('9', '{"events":[],"reset":false,"more":false,"history":"v2:r:1"}')
  first.onerror?.()
  vi.advanceTimersByTime(500)
  expect(Source.instances[1].url).toContain('after=7')
  complete?.()
  await Promise.resolve()
  Source.instances[1].batch('10', '{"events":[],"reset":false,"more":false,"history":"v2:r:1"}')
  expect(accept).toHaveBeenCalledTimes(2)
  connection.close()
})

it('accepts later frames only after an oversized card completes', async () => {
  let complete: (() => void) | undefined
  const accept = vi.fn().mockImplementationOnce(() => new Promise<void>((resolve) => {
    complete = resolve
  }))
  const connection = liveConnection('/runs/r/stream', accept, vi.fn())
  const source = Source.instances[0]
  source.batch('1')
  source.batch('2')
  expect(accept).toHaveBeenCalledTimes(1)
  complete?.()
  await Promise.resolve()
  await Promise.resolve()
  await Promise.resolve()
  expect(accept).toHaveBeenCalledTimes(2)
  expect(accept.mock.calls.map(call => call[1])).toEqual([1, 2])
  connection.close()
})

it('announces every opening before creating a source so the caller can free its stream slot', () => {
  const openedAfter: number[] = []
  const connection = liveConnection('/chats/c/stream', vi.fn(), (_status, opening) => {
    if (opening)
      openedAfter.push(Source.instances.length)
  })
  expect(openedAfter).toEqual([0])
  Source.instances[0].onerror?.()
  vi.advanceTimersByTime(500)
  expect(openedAfter).toEqual([0, 1])
  expect(Source.instances).toHaveLength(2)
  connection.close()
})

it('recovers silent connections, keeps idle healthy streams open, and resumes after offline', () => {
  const status = vi.fn()
  const connection = liveConnection('/chats/c/stream', vi.fn(), status)
  for (let n = 0; n < 6; n++) {
    vi.advanceTimersByTime(10000)
    Source.instances[0].dispatchEvent(new MessageEvent('ping', { data: '{}' }))
  }

  expect(Source.instances).toHaveLength(1)
  vi.advanceTimersByTime(45500)
  expect(Source.instances).toHaveLength(2)
  Object.defineProperty(navigator, 'onLine', { value: false, configurable: true })
  window.dispatchEvent(new Event('offline'))
  vi.advanceTimersByTime(60000)
  expect(Source.instances).toHaveLength(2)
  expect(status).toHaveBeenLastCalledWith('offline')
  Object.defineProperty(navigator, 'onLine', { value: true })
  window.dispatchEvent(new Event('online'))
  expect(Source.instances).toHaveLength(3)
  connection.close()
})

it('backs off repeated failures and does not advance after a consumer failure', () => {
  const connection = liveConnection('/chats/stream', () => {
    throw new Error('not applied')
  }, vi.fn())
  Source.instances[0].batch('50')
  vi.advanceTimersByTime(500)
  expect(Source.instances[1].url).toBe('/api/chats/stream?after=0')
  Source.instances[1].onerror?.()
  vi.advanceTimersByTime(999)
  expect(Source.instances).toHaveLength(2)
  vi.advanceTimersByTime(1)
  expect(Source.instances).toHaveLength(3)
  connection.close()
})

it('validates cached history and restarts safely when the server no longer supports revisions', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), { cursor: 42, history: 'v1:r:1' })
  expect(Source.instances[0].url).toBe('/api/chats/c/stream?after=42&history=v1%3Ar%3A1&window=1')
  Source.instances[0].batch('43', '{"events":[],"reset":false,"more":false,"history":"v1:r:1"}')
  expect(accept).toHaveBeenCalledTimes(1)
  connection.reconnect()
  expect(Source.instances[1].url).toContain('after=43&history=')
  Source.instances[1].batch('44')
  expect(accept).toHaveBeenCalledTimes(1)
  vi.advanceTimersByTime(500)
  expect(Source.instances[2].url).toBe('/api/chats/c/stream?after=0&window=1')
  connection.close()
})

it('offers the recent window only when a viewer following the latest output resumes', () => {
  let follows = true
  const connection = liveConnection('/chats/c/stream', vi.fn(), vi.fn(), { cursor: 42, history: 'v1:r:1' }, () => follows)
  expect(Source.instances[0].url).toBe('/api/chats/c/stream?after=42&history=v1%3Ar%3A1&window=1&recent=1')
  // A reader of older messages keeps the replay that preserves their position.
  follows = false
  connection.reconnect()
  expect(Source.instances[1].url).toBe('/api/chats/c/stream?after=42&history=v1%3Ar%3A1&window=1')
  connection.close()
  // A fresh stream already opens on the recent window; the conversation list has none.
  const fresh = liveConnection('/runs/r/stream', vi.fn(), vi.fn(), undefined, () => true)
  expect(Source.instances[2].url).toBe('/api/runs/r/stream?after=0&window=1')
  fresh.close()
  const list = liveConnection('/chats/stream', vi.fn(), vi.fn(), { cursor: 7, history: 'v1:list:1' }, () => true)
  expect(Source.instances[3].url).toBe('/api/chats/stream?after=7&history=v1%3Alist%3A1')
  list.close()
})

it('replays from zero with a reset when a cached consumer baseline is invalid', () => {
  const accept = vi.fn().mockImplementationOnce(() => {
    throw new Error('invalid baseline')
  })
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), { cursor: 42, history: 'v1:r:1' })
  Source.instances[0].batch('43', '{"events":[],"reset":false,"more":false,"history":"v1:r:1"}')
  vi.advanceTimersByTime(500)
  expect(Source.instances[1].url).toBe('/api/chats/c/stream?after=0&window=1')
  Source.instances[1].batch('10', '{"events":[],"reset":false,"more":true,"history":"v1:r:1"}')
  expect(accept.mock.calls[1][0].reset).toBe(true)
  connection.close()
})

it('suspends live streams during navigation and resumes even when direct remains unavailable', () => {
  const connection = liveConnection('/chats/stream', vi.fn(), vi.fn())
  expect(Source.instances).toHaveLength(1)
  state.redirecting = true
  expect(Source.instances[0].closed).toBe(true)

  window.dispatchEvent(new Event('cairn-transport-change'))
  window.dispatchEvent(new Event('online'))
  window.dispatchEvent(new Event('pageshow'))
  vi.advanceTimersByTime(60000)
  expect(Source.instances).toHaveLength(1)

  state.redirecting = false
  expect(Source.instances).toHaveLength(2)
  connection.close()
  state.redirecting = true
  state.redirecting = false
  expect(Source.instances).toHaveLength(2)
})

it('publishes paged lists atomically and drops unfinished pages on reconnect', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/stream', accept, vi.fn())
  const page = (source: Source, id: string) => source.dispatchEvent(new MessageEvent('list-page', { data: JSON.stringify([{ id }]) }))
  const batch = JSON.stringify({
    events: [],
    more: false,
    reset: false,
    state: { listCount: 2 },
  })
  page(Source.instances[0], 'abandoned')
  connection.reconnect()
  const source = Source.instances[1]
  page(source, 'first')
  page(source, 'last')
  expect(accept).not.toHaveBeenCalled()
  source.batch('7', batch)
  expect(accept.mock.calls[0][0].state).toEqual({ chats: [{ id: 'first' }, { id: 'last' }] })
  page(source, 'incomplete')
  source.batch('8', batch)
  expect(accept).toHaveBeenCalledTimes(1)
  expect(source.closed).toBe(true)
  vi.advanceTimersByTime(500)
  expect(Source.instances[2].url).toContain('after=7')
  connection.close()
})

it('does not retry a delivered list while an earlier batch is still loading content', async () => {
  const gate = Promise.withResolvers<void>()
  const accept = vi.fn().mockReturnValueOnce(gate.promise)
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), undefined, undefined, '&list=1&listPages=1')
  const source = Source.instances[0]
  source.batch('1', '{"events":[],"reset":false,"more":false,"state":{"listPending":true}}')
  source.batch('2', '{"events":[],"reset":false,"more":false,"state":{"chats":[]}}')
  await vi.advanceTimersByTimeAsync(13000)
  expect(source.closed).toBe(false)
  expect(accept.mock.calls[0][2].aborted).toBe(false)
  expect(accept).toHaveBeenCalledTimes(1)
  gate.resolve()
  await vi.advanceTimersByTimeAsync(0)
  expect(accept.mock.calls[1][0].state.chats).toEqual([])
  connection.close()
})

it('finishes the opening list before switching a healthy relay to direct', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), undefined, undefined, '&list=1&listPages=1')
  const relay = Source.instances[0]
  relay.batch('1', '{"events":[],"reset":false,"more":false,"state":{"listPending":true}}')
  relay.dispatchEvent(new MessageEvent('list-page', { data: '[{"id":"chat"}]' }))
  state.transportRoute = 'direct'
  window.dispatchEvent(new Event('cairn-transport-change'))
  expect(relay.closed).toBe(false)
  relay.batch('2', '{"events":[],"reset":false,"more":false,"state":{"listCount":1}}')
  expect(accept.mock.calls[1][0].state.chats).toEqual([{ id: 'chat' }])
  expect(relay.closed).toBe(true)
  expect(Source.instances[1].url).toContain('after=2')
  connection.close()
})

it('recovers a stalled list once without publishing a prefix or looping on a slow server', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), undefined, undefined, '&list=1&listPages=1')
  const first = Source.instances[0]
  first.batch('5', '{"events":[],"reset":false,"more":false,"state":{"listPending":true}}')
  vi.advanceTimersByTime(9000)
  first.dispatchEvent(new MessageEvent('list-page', { data: '[{"id":"partial"}]' }))
  vi.advanceTimersByTime(9000)
  expect(first.closed).toBe(false)
  first.dispatchEvent(new MessageEvent('ping'))
  vi.advanceTimersByTime(3500)
  expect(first.closed).toBe(true)
  expect(Source.instances[1].url).toContain('after=5')
  expect(accept).toHaveBeenCalledTimes(1)
  vi.advanceTimersByTime(15000)
  expect(Source.instances[1].closed).toBe(false)
  Source.instances[1].batch('6', '{"events":[],"reset":false,"more":false,"state":{"chats":[]}}')
  expect(accept.mock.calls[1][0].state.chats).toEqual([])
  vi.advanceTimersByTime(15000)
  expect(Source.instances[1].closed).toBe(false)
  connection.close()
  expect(vi.getTimerCount()).toBe(0)
})

it('requires list progress on subsequent attempts even while pings and pending batches arrive', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), undefined, undefined, '&list=1&listPages=1')
  vi.advanceTimersByTime(12500)
  const second = Source.instances[1]
  const pending = '{"events":[],"reset":false,"more":false,"state":{"listPending":true}}'
  second.batch('5', pending)
  vi.advanceTimersByTime(35000)
  second.dispatchEvent(new MessageEvent('list-page', { data: '[{"id":"abandoned"}]' }))
  for (let i = 0; i < 4; i++) {
    vi.advanceTimersByTime(10000)
    second.dispatchEvent(new MessageEvent('ping'))
  }

  expect(second.closed).toBe(false)
  vi.advanceTimersByTime(5000)
  expect(second.closed).toBe(true)
  vi.advanceTimersByTime(1000)
  const third = Source.instances[2]
  third.batch('6', pending)
  vi.advanceTimersByTime(30000)
  third.batch('7', pending)
  vi.advanceTimersByTime(15000)
  expect(third.closed).toBe(true)
  expect(accept.mock.calls.every(([batch]) => !batch.state.chats)).toBe(true)
  connection.close()
})

it('backs off after interrupted lists until one is accepted', () => {
  const connection = liveConnection('/chats/c/stream', vi.fn(), vi.fn(), undefined, undefined, '&list=1&listPages=1')
  for (const delay of [500, 1000, 2000]) {
    const source = Source.instances.at(-1)!
    source.batch('1', '{"events":[],"reset":false,"more":false,"state":{"listPending":true}}')
    source.onerror?.()
    vi.advanceTimersByTime(delay - 1)
    expect(Source.instances.at(-1)).toBe(source)
    vi.advanceTimersByTime(1)
    expect(Source.instances.at(-1)).not.toBe(source)
  }

  const recovered = Source.instances.at(-1)!
  recovered.batch('2', '{"events":[],"reset":false,"more":false,"state":{"chats":[]}}')
  recovered.onerror?.()
  vi.advanceTimersByTime(500)
  expect(Source.instances.at(-1)).not.toBe(recovered)
  connection.close()
})

it('assembles a split row between pages and rejects missing or interrupted pieces', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/stream', accept, vi.fn(), undefined, undefined, '&listPages=1')
  const page = (data: unknown) => Source.instances.at(-1)!.dispatchEvent(new MessageEvent('list-page', { data: JSON.stringify(data) }))
  const first = { index: 0, last: false, data: '{"id":"large","text":"🚀' }
  const last = { index: 1, last: true, data: 'end"}' }
  page(first)
  connection.reconnect()
  page(last)
  expect(Source.instances.at(-1)!.closed).toBe(true)
  connection.reconnect()
  page(first)
  Source.instances.at(-1)!.batch('1')
  expect(Source.instances.at(-1)!.closed).toBe(true)
  connection.reconnect()
  page(first)
  page([{ id: 'unexpected' }])
  expect(Source.instances.at(-1)!.closed).toBe(true)
  connection.reconnect()
  page([{ id: 'before' }])
  page(first)
  page(last)
  page([{ id: 'after' }])
  expect(accept).not.toHaveBeenCalled()
  Source.instances.at(-1)!.batch('2', '{"events":[],"reset":false,"more":false,"state":{"listCount":3}}')
  expect(accept.mock.calls[0][0].state.chats).toEqual([{ id: 'before' }, { id: 'large', text: '🚀end' }, { id: 'after' }])
  connection.close()
})

it('only accepts a split commit after its last part, including a delta or paged snapshot', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/stream', accept, vi.fn(), undefined, undefined, '&listPages=1')
  const source = Source.instances[0]
  const start = () => source.batch('', JSON.stringify({ index: 0, last: false, data: '{"events":[],"reset":false,"more":false,' }))
  const finish = (id: string, data: string) => source.batch(id, JSON.stringify({ index: 1, last: true, data }))
  source.dispatchEvent(new MessageEvent('list-page', { data: '[{"id":"one"}]' }))
  start()
  expect(accept).not.toHaveBeenCalled()
  finish('7', '"state":{"listCount":1}}')
  expect(accept.mock.calls[0][0].state.chats).toEqual([{ id: 'one' }])
  start()
  expect(accept).toHaveBeenCalledTimes(1)
  finish('8', '"chatChanges":{"upserts":[{"id":"two"}],"removed":[]}}')
  expect(accept.mock.calls[1][0].chatChanges.upserts).toEqual([{ id: 'two' }])
  start()
  source.onerror?.()
  vi.advanceTimersByTime(500)
  expect(Source.instances[1].url).toContain('after=8')
  Source.instances[1].batch('9', JSON.stringify({ index: 1, last: true, data: '"state":{}}' }))
  expect(Source.instances[1].closed).toBe(true)
  expect(accept).toHaveBeenCalledTimes(2)
  connection.close()
})

it('accepts a complete list past 100,000 rows without reopening the stream', () => {
  const accept = vi.fn()
  const connection = liveConnection('/chats/stream', accept, vi.fn(), undefined, undefined, '&listPages=1')
  const source = Source.instances[0]
  const count = 100001
  for (let offset = 0; offset < count; offset += 256) {
    const rows = Array.from({ length: Math.min(count - offset, 256) }, (_, index) => ({ id: `chat-${offset + index}` }))
    source.dispatchEvent(new MessageEvent('list-page', { data: JSON.stringify(rows) }))
  }

  source.batch('1', JSON.stringify({
    events: [],
    more: false,
    reset: false,
    state: { listCount: count },
  }))
  expect(accept).toHaveBeenCalledTimes(1)
  expect(accept.mock.calls[0][0].state.chats.at(-1).id).toBe('chat-100000')
  expect(source.closed).toBe(false)
  connection.close()
})

it('does not rearm the silence timer if the live status closes the stream', () => {
  const connection = liveConnection('/runs/r/stream', vi.fn(), (status) => {
    if (status === 'live')
      connection.close()
  })
  Source.instances[0].batch('1')
  expect(Source.instances[0].closed).toBe(true)
  expect(vi.getTimerCount()).toBe(0)
})

it('waits for the newest list when an older list finishes during a handover', async () => {
  const gate = Promise.withResolvers<void>()
  const accept = vi.fn().mockReturnValueOnce(gate.promise)
  const connection = liveConnection('/chats/c/stream', accept, vi.fn(), undefined, undefined, '&list=1&listPages=1')
  const relay = Source.instances[0]
  const end = '{"events":[],"reset":false,"more":false,"state":{"listCount":1}}'
  relay.dispatchEvent(new MessageEvent('list-page', { data: '[{"id":"first"}]' }))
  state.transportRoute = 'direct'
  window.dispatchEvent(new Event('cairn-transport-change'))
  relay.batch('1', end)
  relay.dispatchEvent(new MessageEvent('list-page', { data: '[{"id":"second"}]' }))
  gate.resolve()
  await vi.advanceTimersByTimeAsync(0)
  expect(relay.closed).toBe(false)
  relay.batch('2', end)
  expect(accept.mock.calls.map(([batch]) => batch.state.chats)).toEqual([[{ id: 'first' }], [{ id: 'second' }]])
  expect(Source.instances[1].url).toContain('after=2')
  connection.close()
})
