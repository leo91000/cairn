import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ChatActivityPage } from '../../../packages/contracts/generated/typescript/ChatActivityPage'
import type { ActivityArtifact } from '../src/activity'
import {
  afterEach,
  beforeEach,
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
import { activityPathKey } from '../src/activity-details'
import { api } from '../src/api'
import {
  clearSubagentSteps,
  loadedSteps,
  STEPS_POLL,
  useSubagentSteps,
} from '../src/subagent-steps'
import { subagentSummary, subagentTeams } from '../src/subagents'

vi.mock('../src/api', () => ({ api: vi.fn() }))

function event(id: number, item: Record<string, unknown>, type = 'item.completed'): ChatEvent {
  return {
    id,
    chatId: 'run',
    createdAt: id * 1000,
    type,
    text: '',
    payload: { type, item },
  }
}

function step(id: number, itemId: string, status: string, command = 'cargo test') {
  return event(id, {
    id: itemId,
    parent_id: 'agent',
    type: 'command_execution',
    command,
    status,
    ...(status === 'completed' ? { exit_code: 0 } : {}),
  }, status === 'completed' ? 'item.completed' : 'item.started')
}

function workerEntries(status: 'in_progress' | 'completed') {
  return activityEntries([
    event(1, {
      id: 'early',
      type: 'subagent',
      name: 'Worker',
      status: 'in_progress',
    }, 'item.started'),
    event(2, {
      id: 'agent',
      replaces_id: 'early',
      type: 'subagent',
      name: 'Worker',
      status,
    }),
  ])
}

function agent(status: 'in_progress' | 'completed'): ActivityArtifact {
  const entries = workerEntries(status)
  return entries[0]!.kind === 'team' ? entries[0]!.agents[0]! : undefined!
}

function pages(...answers: ChatActivityPage[]) {
  for (const answer of answers)
    vi.mocked(api).mockResolvedValueOnce(answer)
}

const requests = () => vi.mocked(api).mock.calls.map(([path, init]) => [path, JSON.parse(String(init?.body))])

function mount(agents: () => ActivityArtifact[], running: (agent: ActivityArtifact) => boolean) {
  const app = createApp({})
  app.provide(activityPathKey, () => '/chats/c/stream')
  const scope = effectScope()
  const steps = app.runWithContext(() => scope.run(() => useSubagentSteps(agents, running))!)
  return { steps, stop: () => scope.stop() }
}

beforeEach(() => vi.useFakeTimers())

afterEach(() => {
  clearSubagentSteps()
  vi.mocked(api).mockReset()
  vi.useRealTimers()
})

it('reads a subagent’s steps when it opens, following every page', async () => {
  pages(
    { events: [step(3, 'a', 'completed', 'ls')], nextAfter: 3, hasMore: true },
    { events: [step(5, 'b', 'completed')], nextAfter: 9, hasMore: false },
  )
  const worker = agent('completed')
  const open = ref<ActivityArtifact[]>([])
  const { steps, stop } = mount(() => open.value, () => false)
  expect(api).not.toHaveBeenCalled()
  expect(loadedSteps(worker)).toBeUndefined()

  open.value = [worker]
  await nextTick()
  expect(steps.of(worker)).toMatchObject({ loading: true, loaded: false })
  await vi.waitFor(() => expect(steps.of(worker)?.loaded).toBe(true))
  expect(steps.of(worker)!.steps.map(item => item.command)).toEqual(['ls', 'cargo test'])
  expect(requests()).toEqual([
    ['/chats/c/activity', {
      chatId: 'run',
      parentIds: ['agent', 'early'],
      after: 0,
      before: 9_007_199_254_740_991,
    }],
    ['/chats/c/activity', {
      chatId: 'run',
      parentIds: ['agent', 'early'],
      after: 3,
      before: 9_007_199_254_740_991,
    }],
  ])

  // A finished subagent is not read again.
  await vi.advanceTimersByTimeAsync(STEPS_POLL * 3)
  expect(api).toHaveBeenCalledTimes(2)
  stop()
})

it('keeps every open reader past the cache limit and evicts a closed one first', async () => {
  const workers = Array.from({ length: 51 }, (_, index) => {
    const worker = agent('completed')
    worker.subagent!.itemIds = [`agent-${index}`]
    return worker
  })
  vi.mocked(api).mockResolvedValue({ events: [], nextAfter: 0, hasMore: false })
  const open = ref(workers)
  const { stop } = mount(() => open.value, () => false)
  await vi.waitFor(() => expect(workers.every(worker => loadedSteps(worker)?.loaded)).toBe(true))

  open.value = workers.slice(1)
  await nextTick()
  expect(loadedSteps(workers[0]!)).toBeUndefined()
  expect(open.value.every(worker => loadedSteps(worker)?.loaded)).toBe(true)
  stop()
})

it('reads a working subagent again from where it stopped, merging each step’s updates', async () => {
  pages({ events: [step(3, 'test', 'in_progress')], nextAfter: 3, hasMore: false })
  const current = ref(agent('in_progress'))
  const running = ref(true)
  const { steps, stop } = mount(() => [current.value], () => running.value)
  await vi.waitFor(() => expect(steps.of(current.value)?.loaded).toBe(true))
  expect(steps.of(current.value)!.steps).toMatchObject([{ status: 'running', time: 3000 }])

  pages({ events: [step(6, 'test', 'completed'), step(7, 'next', 'in_progress', 'pnpm lint')], nextAfter: 7, hasMore: false })
  await vi.advanceTimersByTimeAsync(STEPS_POLL)
  await vi.waitFor(() => expect(steps.of(current.value)!.steps).toHaveLength(2))
  expect(requests().at(-1)![1]).toMatchObject({ after: 3 })
  // The step keeps its place and the time it started; its later event replaces its state.
  expect(steps.of(current.value)!.steps).toMatchObject([
    {
      command: 'cargo test',
      status: 'done',
      time: 3000,
      durationMs: 3000,
    },
    { command: 'pnpm lint', status: 'running' },
  ])
  expect(subagentSummary(current.value, true)).toBe('Lint code · pnpm lint')

  // It finished: one last read brings its final steps, then reading stops.
  pages({ events: [step(9, 'next', 'completed', 'pnpm lint')], nextAfter: 9, hasMore: false })
  running.value = false
  current.value = agent('completed')
  await nextTick()
  await vi.waitFor(() => expect(steps.of(current.value)!.steps[1]).toMatchObject({ status: 'done' }))
  const calls = vi.mocked(api).mock.calls.length
  await vi.advanceTimersByTimeAsync(STEPS_POLL * 3)
  expect(api).toHaveBeenCalledTimes(calls)
  stop()
})

it('stops reading when the subagent closes and shows nested subagents once opened', async () => {
  pages({
    events: [event(3, {
      id: 'nested',
      parent_id: 'agent',
      type: 'subagent',
      name: 'Nested',
      status: 'in_progress',
    }, 'item.started')],
    nextAfter: 3,
    hasMore: false,
  })
  const worker = agent('in_progress')
  const open = ref([worker])
  const { stop } = mount(() => open.value, () => true)
  await vi.waitFor(() => expect(loadedSteps(worker)?.loaded).toBe(true))
  const entries = workerEntries('in_progress')
  expect(subagentTeams(entries).map(team => team.map(item => item.title))).toEqual([['Worker'], ['Nested']])

  open.value = []
  await nextTick()
  await vi.advanceTimersByTimeAsync(STEPS_POLL * 3)
  expect(api).toHaveBeenCalledTimes(1)
  stop()
})

it('reports a failed read and reads again on retry', async () => {
  vi.mocked(api).mockRejectedValueOnce(new Error('Offline'))
  const worker = agent('completed')
  const { steps, stop } = mount(() => [worker], () => false)
  await vi.waitFor(() => expect(steps.of(worker)?.error).toBe('Offline'))
  pages({ events: [step(3, 'a', 'completed')], nextAfter: 3, hasMore: false })
  steps.retry(worker)
  await vi.waitFor(() => expect(steps.of(worker)).toMatchObject({ loaded: true, error: '' }))
  stop()
})

it('keeps reading a working subagent after a failed poll, less often', async () => {
  pages({ events: [step(3, 'test', 'in_progress')], nextAfter: 3, hasMore: false })
  const worker = agent('in_progress')
  const { steps, stop } = mount(() => [worker], () => true)
  await vi.waitFor(() => expect(steps.of(worker)?.loaded).toBe(true))

  vi.mocked(api).mockRejectedValueOnce(new Error('Offline'))
  await vi.advanceTimersByTimeAsync(STEPS_POLL)
  await vi.waitFor(() => expect(steps.of(worker)?.error).toBe('Offline'))
  pages({ events: [step(6, 'test', 'completed')], nextAfter: 6, hasMore: false })
  await vi.advanceTimersByTimeAsync(STEPS_POLL * 5)
  await vi.waitFor(() => expect(steps.of(worker)).toMatchObject({ error: '', steps: [{ status: 'done' }] }))
  stop()
})

it.each(['wait_for', 'delegate_task'])('places a failed %s after calls completed while it was hidden', async (tool) => {
  const wait = {
    id: 'hidden',
    parent_id: 'agent',
    type: 'mcp_tool_call',
    server: 'cairn_workspace',
    tool,
  }
  pages({
    events: [step(1, 'first', 'completed', 'cat a'), event(2, { ...wait, status: 'in_progress' }, 'item.started'), step(3, 'second', 'completed', 'cat b')],
    nextAfter: 3,
    hasMore: false,
  })
  const worker = agent('in_progress')
  const { steps, stop } = mount(() => [worker], () => true)
  await vi.waitFor(() => expect(steps.of(worker)?.loaded).toBe(true))
  expect(steps.of(worker)!.steps.map(item => item.kind)).toEqual(['read', 'read'])
  pages({ events: [event(4, { ...wait, status: 'failed' })], nextAfter: 4, hasMore: false })
  await vi.advanceTimersByTimeAsync(STEPS_POLL)
  expect(steps.of(worker)!.steps).toMatchObject([{ command: 'cat a' }, { command: 'cat b' }, { status: 'error', time: 2000, durationMs: 2000 }])
  stop()
})
