import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ActivityArtifact } from '../src/activity'
import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  createApp,
  effectScope,
  nextTick,
  ref,
} from 'vue'
import { activityEntries } from '../src/activity'
import {
  activityPathKey,
  clearDetails,
  LIVE_DETAIL_DELAY,
  useArtifactDetail,
} from '../src/activity-details'
import { api } from '../src/api'

vi.mock('../src/api', () => ({ api: vi.fn() }))

function snapshot(id: number, status: string, output: string, whole: boolean): ChatEvent {
  const type = status === 'completed' ? 'item.completed' : 'item.updated'
  const item: Record<string, unknown> = {
    id: 'build',
    type: 'command_execution',
    command: 'cargo build',
    status,
  }
  if (whole)
    item.aggregated_output = output
  else
    Object.assign(item, { output_tail: output.split('\n').at(-1), detail_omitted: true })
  return {
    id,
    chatId: 'run',
    createdAt: id,
    type,
    text: '',
    payload: { type, item },
  }
}

/** The event-content endpoint answering with the whole event in one chunk. */
function serve(events: ChatEvent[]) {
  vi.mocked(api).mockImplementation(async (_path, init) => {
    const { eventId } = JSON.parse(String(init?.body)) as { eventId: number }
    const event = events.find(item => item.id === eventId)
    if (!event)
      throw new Error('Not found')
    const data = JSON.stringify(event)
    return {
      eventId,
      chatId: event.chatId,
      offset: 0,
      totalBytes: new TextEncoder().encode(data).length,
      sha256: 'a'.repeat(64),
      data,
      nextOffset: null,
    }
  })
}

function row(event: ChatEvent): ActivityArtifact {
  const [entry] = activityEntries([event])
  return entry!.kind === 'group' ? entry!.artifacts[0]! : undefined!
}

function mount(artifact: () => ActivityArtifact, open: () => boolean) {
  const app = createApp({})
  app.provide(activityPathKey, () => '/chats/c/stream')
  const scope = effectScope()
  const detail = app.runWithContext(() => scope.run(() => useArtifactDetail(artifact, open))!)
  return { detail, stop: () => scope.stop() }
}

afterEach(() => {
  vi.useRealTimers()
  vi.mocked(api).mockReset()
  clearDetails()
})

it('reads a call’s details only when it opens, then from memory', async () => {
  const whole = snapshot(5, 'completed', 'Compiling\nFinished', true)
  serve([whole])
  const open = ref(false)
  const summary = row(snapshot(5, 'completed', 'Compiling\nFinished', false))
  const { detail, stop } = mount(() => summary, () => open.value)
  expect(detail.artifact.value.blocks.map(block => block.label)).toEqual(['Command'])
  expect(api).not.toHaveBeenCalled()

  open.value = true
  await nextTick()
  expect(detail.loading.value).toBe(true)
  await vi.waitFor(() => expect(detail.artifact.value.blocks.map(block => block.label)).toEqual(['Command', 'Output']))
  expect(detail.loading.value).toBe(false)
  expect(api).toHaveBeenCalledWith('/chats/c/event-content', expect.objectContaining({
    method: 'POST',
    body: JSON.stringify({
      chatId: 'run',
      eventId: 5,
      offset: 0,
      sha256: null,
    }),
  }))
  stop()

  // Another row of the same call opens at once from memory.
  const again = mount(() => summary, () => true)
  expect(again.detail.artifact.value.blocks.at(-1)).toMatchObject({ label: 'Output', code: 'Compiling\nFinished' })
  expect(api).toHaveBeenCalledTimes(1)
  again.stop()
})

it('shows an error and reads again on retry', async () => {
  vi.mocked(api).mockRejectedValueOnce(new Error('Offline'))
  const { detail, stop } = mount(() => row(snapshot(5, 'completed', 'done', false)), () => true)
  await vi.waitFor(() => expect(detail.error.value).toBe('Offline'))
  serve([snapshot(5, 'completed', 'done', true)])
  detail.retry()
  await vi.waitFor(() => expect(detail.artifact.value.blocks.at(-1)).toMatchObject({ label: 'Output', code: 'done' }))
  expect(detail.error.value).toBe('')
  stop()
})

it('reads an open running call again at most every half second, even while it keeps updating', async () => {
  vi.useFakeTimers()
  const events = [snapshot(1, 'in_progress', 'one', true), snapshot(2, 'in_progress', 'one\ntwo', true), snapshot(3, 'in_progress', 'one\ntwo\nthree', true)]
  serve(events)
  const latest = ref(row(snapshot(1, 'in_progress', 'one', false)))
  const { detail, stop } = mount(() => latest.value, () => true)
  await vi.waitFor(() => expect(detail.artifact.value.blocks.at(-1)?.code).toBe('one'))

  latest.value = row(snapshot(2, 'in_progress', 'one\ntwo', false))
  await nextTick()
  latest.value = row(snapshot(3, 'in_progress', 'one\ntwo\nthree', false))
  await nextTick()
  // The previous output stays while the next is read.
  expect(detail.artifact.value.blocks.at(-1)?.code).toBe('one')
  await vi.advanceTimersByTimeAsync(LIVE_DETAIL_DELAY - 1)
  expect(api).toHaveBeenCalledTimes(1)
  await vi.advanceTimersByTimeAsync(1)
  await vi.waitFor(() => expect(detail.artifact.value.blocks.at(-1)?.code).toBe('one\ntwo\nthree'))
  // Only the latest event was read again.
  expect(api).toHaveBeenCalledTimes(2)

  // Snapshots arriving faster than the delay still refresh the output.
  const more = [4, 5, 6, 7].map(id => snapshot(id, 'in_progress', `line ${id}`, true))
  serve(more)
  for (const next of more) {
    latest.value = row(snapshot(next.id, 'in_progress', `line ${next.id}`, false))
    await nextTick()
    await vi.advanceTimersByTimeAsync(LIVE_DETAIL_DELAY / 2)
  }

  await vi.waitFor(() => expect(api).toHaveBeenCalledTimes(4))
  stop()
})

it('never shows the details of the call opened before', async () => {
  const other = (id: number, whole: boolean): ChatEvent => {
    const event = snapshot(id, 'completed', `other ${id}`, whole)
    return { ...event, payload: { ...event.payload, item: { ...(event.payload!.item as object), id: 'other' } } }
  }

  serve([snapshot(1, 'completed', 'first', true)])
  const shown = ref(row(snapshot(1, 'completed', 'first', false)))
  const { detail, stop } = mount(() => shown.value, () => true)
  await vi.waitFor(() => expect(detail.artifact.value.blocks.at(-1)?.code).toBe('first'))

  // The next call's read fails: its summary shows, with the error, not the previous output.
  vi.mocked(api).mockRejectedValue(new Error('Offline'))
  shown.value = row(other(2, false))
  await nextTick()
  expect(detail.artifact.value.blocks.some(block => block.code === 'first')).toBe(false)
  await vi.waitFor(() => expect(detail.error.value).toBe('Offline'))
  expect(detail.artifact.value.blocks.some(block => block.code === 'first')).toBe(false)
  stop()
})

it('shows a running call\'s details even when it updates faster than one read', async () => {
  vi.useFakeTimers()
  const all = Array.from({ length: 12 }, (_, index) => snapshot(index + 1, 'in_progress', `line ${index + 1}`, true))
  // Each read takes 300 ms; a snapshot arrives every 200 ms.
  vi.mocked(api).mockImplementation(async (_path, init) => {
    const { eventId } = JSON.parse(String(init?.body)) as { eventId: number }
    await new Promise(resolve => setTimeout(resolve, 300))
    if ((init?.signal as AbortSignal | undefined)?.aborted)
      throw new Error('Aborted')
    const data = JSON.stringify(all[eventId - 1])
    return {
      eventId,
      chatId: 'run',
      offset: 0,
      totalBytes: new TextEncoder().encode(data).length,
      sha256: 'a'.repeat(64),
      data,
      nextOffset: null,
    }
  })
  const latest = ref(row(snapshot(1, 'in_progress', 'line 1', false)))
  const { detail, stop } = mount(() => latest.value, () => true)
  for (let id = 2; id <= 12; id++) {
    await vi.advanceTimersByTimeAsync(200)
    latest.value = row(snapshot(id, 'in_progress', `line ${id}`, false))
    await nextTick()
  }

  expect(detail.loading.value).toBe(false)
  expect(detail.artifact.value.blocks.at(-1)?.code).toMatch(/^line \d+$/)
  expect(vi.mocked(api).mock.calls.length).toBeLessThan(10)
  stop()
})

it('reads a call updating faster than it reads at most every half second', async () => {
  vi.useFakeTimers()
  const all = Array.from({ length: 60 }, (_, index) => snapshot(index + 1, 'in_progress', `line ${index + 1}`, true))
  vi.mocked(api).mockImplementation(async (_path, init) => {
    const { eventId } = JSON.parse(String(init?.body)) as { eventId: number }
    await new Promise(resolve => setTimeout(resolve, 100))
    const data = JSON.stringify(all[eventId - 1])
    return {
      eventId,
      chatId: 'run',
      offset: 0,
      totalBytes: new TextEncoder().encode(data).length,
      sha256: 'a'.repeat(64),
      data,
      nextOffset: null,
    }
  })
  const latest = ref(row(snapshot(1, 'in_progress', 'line 1', false)))
  const { detail, stop } = mount(() => latest.value, () => true)
  for (let id = 2; id <= 60; id++) {
    await vi.advanceTimersByTimeAsync(50)
    latest.value = row(snapshot(id, 'in_progress', `line ${id}`, false))
    await nextTick()
  }

  // About three seconds of updates: one read every half second at most.
  expect(vi.mocked(api).mock.calls.length).toBeLessThanOrEqual(8)
  expect(detail.artifact.value.blocks.at(-1)?.code).toMatch(/^line \d+$/)
  stop()
})

it('reads the call opened next at once, without waiting for the previous one', async () => {
  vi.useFakeTimers()
  const first = snapshot(1, 'completed', 'first', true)
  const next = {
    ...snapshot(2, 'completed', 'next', true),
    payload: {
      type: 'item.completed',
      item: {
        id: 'next',
        type: 'command_execution',
        command: 'ls',
        status: 'completed',
        aggregated_output: 'next',
      },
    },
  }
  const started: number[] = []
  vi.mocked(api).mockImplementation(async (_path, init) => {
    const { eventId } = JSON.parse(String(init?.body)) as { eventId: number }
    started.push(eventId)
    await new Promise(resolve => setTimeout(resolve, eventId === 1 ? 5000 : 10))
    const data = JSON.stringify(eventId === 1 ? first : next)
    return {
      eventId,
      chatId: 'run',
      offset: 0,
      totalBytes: new TextEncoder().encode(data).length,
      sha256: 'a'.repeat(64),
      data,
      nextOffset: null,
    }
  })
  const shown = ref(row(snapshot(1, 'completed', 'first', false)))
  const { detail, stop } = mount(() => shown.value, () => true)
  await vi.advanceTimersByTimeAsync(100)
  shown.value = row({
    ...next,
    payload: {
      type: 'item.completed',
      item: {
        id: 'next',
        type: 'command_execution',
        command: 'ls',
        status: 'completed',
        detail_omitted: true,
      },
    },
  })
  await nextTick()
  await vi.advanceTimersByTimeAsync(50)
  expect(started).toEqual([1, 2])
  expect(detail.artifact.value.blocks.at(-1)?.code).toBe('next')
  stop()
})

it('forgets the previous call\'s error when another call opens', async () => {
  vi.mocked(api).mockRejectedValue(new Error('boom'))
  const shown = ref(row(snapshot(1, 'completed', 'first', false)))
  const { detail, stop } = mount(() => shown.value, () => true)
  await vi.waitFor(() => expect(detail.error.value).toBe('boom'))
  shown.value = row({
    ...snapshot(2, 'completed', 'x', true),
    payload: {
      type: 'item.completed',
      item: {
        id: 'other',
        type: 'web_search',
        query: 'q',
        status: 'completed',
      },
    },
  })
  await nextTick()
  expect(detail.error.value).toBe('')
  stop()
})
