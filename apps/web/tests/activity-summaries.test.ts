import type { ChatEvent } from '../../../packages/contracts/contracts'
import { describe, expect, it } from 'vitest'
import {
  activityEntries,
  foldedKinds,
  stepArtifacts,
  teamEntries,
  withDetails,
} from '../src/activity'
import {
  actionSentence,
  agentSteps,
  captureOrder,
  pageMembers,
  pageRange,
  pendingCalls,
  readingOrder,
  stepIndex,
} from '../src/agent-steps'
import { LiveTimeline, unfoldEvents } from '../src/live-timeline'

function event(id: number, item: Record<string, unknown>, type = 'item.completed', createdAt = id * 1000): ChatEvent {
  return {
    id,
    chatId: 'chat',
    createdAt,
    type,
    text: '',
    payload: { type, item },
  }
}

function folded(id: number, from: number, kinds: Record<string, number>): ChatEvent {
  const count = Object.values(kinds).reduce((total, value) => total + value, 0)
  return {
    id,
    chatId: 'chat',
    createdAt: id * 1000,
    type: 'activity.folded',
    text: '',
    payload: {
      from,
      to: id,
      count,
      startedAt: from * 1000 - 500,
      kinds,
    },
  }
}

const artifacts = (events: ChatEvent[]) => activityEntries(events).flatMap(entry => entry.kind === 'group' ? entry.artifacts : [])

describe('summarized calls', () => {
  it('keeps the event holding a working subagent\'s prompt while its updates repeat it', () => {
    const agent = (id: number, extra: Record<string, unknown>) => event(id, {
      id: 'agent',
      type: 'subagent',
      name: 'Reviewer',
      prompt: 'Review…',
      detail_omitted: true,
      ...extra,
    }, id === 1 ? 'item.started' : 'item.updated')
    const team = activityEntries([agent(1, { status: 'in_progress' }), agent(2, { status: 'in_progress', activity: 'Reading' })])
    const reviewer = team[0]!.kind === 'team' ? team[0]!.agents[0]! : undefined
    expect(reviewer?.detail?.eventId).toBe(1)
  })

  it('leaves the steps of a subagent outside the history to that subagent, keeping its message', () => {
    const rows = activityEntries([
      event(1, {
        id: 'deep',
        parent_id: 'nested',
        type: 'command_execution',
        command: 'ls',
        status: 'completed',
      }),
      event(2, {
        id: 'note',
        parent_id: 'nested',
        type: 'subagent_message',
        text: 'Nested report',
      }),
    ], true)
    expect(JSON.stringify(rows)).not.toContain('"0:deep"')
    expect(JSON.stringify(rows)).toContain('Nested report')
  })

  it('keeps a summarized change\'s line counts and forgets details a later complete snapshot holds', () => {
    const [change] = artifacts([event(1, {
      id: 'edit',
      type: 'file_change',
      status: 'completed',
      changes: [{
        path: 'a.rs',
        kind: 'update',
        added: 2,
        removed: 1,
      }],
      detail_omitted: true,
    })])
    expect(change!.files).toEqual([{
      path: 'a.rs',
      kind: 'update',
      added: 2,
      removed: 1,
    }])
    expect(change!.detail).toBeDefined()

    const [complete] = artifacts([
      event(1, {
        id: 'ls',
        type: 'command_execution',
        command: 'ls',
        status: 'in_progress',
        detail_omitted: true,
      }, 'item.started'),
      event(2, {
        id: 'ls',
        type: 'command_execution',
        command: 'ls',
        status: 'completed',
        exit_code: 0,
        aggregated_output: 'a',
      }),
    ])
    expect(complete!.detail).toBeUndefined()
    expect(complete!.blocks.some(block => block.code === 'a')).toBe(true)
  })

  it('shows a call from its summary and its blocks once its event is read whole', () => {
    const summary = event(5, {
      id: 'test',
      type: 'command_execution',
      command: 'cargo test',
      exit_code: 0,
      status: 'completed',
      output_tail: 'test result: ok',
      output_bytes: 10_017,
      started_at: 2000,
      detail_omitted: true,
    })
    const [row] = artifacts([summary])
    expect(row).toMatchObject({
      kind: 'command',
      title: 'Run tests',
      exitCode: 0,
      outputTail: 'test result: ok',
      outputBytes: 10_017,
      time: 2000,
      durationMs: 3000,
      detail: {
        chatId: 'chat',
        eventId: 5,
        type: 'item.completed',
        createdAt: 5000,
      },
    })
    expect(row!.blocks.map(block => block.label)).toEqual(['Command'])

    const whole = event(5, {
      id: 'test',
      type: 'command_execution',
      command: 'cargo test',
      exit_code: 0,
      status: 'completed',
      aggregated_output: 'running 3 tests\ntest result: ok',
    })
    const opened = withDetails(row!, whole)
    expect(opened.blocks).toMatchObject([{ label: 'Command' }, { label: 'Output', code: 'running 3 tests\ntest result: ok' }])
    // The row keeps what its summary established: its place, time and status.
    expect(opened).toMatchObject({
      id: row!.id,
      time: 2000,
      durationMs: 3000,
      status: 'done',
      outputTail: 'test result: ok',
    })
  })

  it('builds diffs, arguments, results and reports from the event read whole', () => {
    const change = event(1, {
      id: 'f',
      type: 'file_change',
      status: 'completed',
      detail_omitted: true,
      changes: [{ path: 'a.rs', kind: 'update' }],
    })
    const [row] = artifacts([change])
    expect(row).toMatchObject({ kind: 'files', subtitle: 'a.rs', blocks: [] })
    expect(withDetails(row!, event(1, {
      id: 'f',
      type: 'file_change',
      status: 'completed',
      changes: [{ path: 'a.rs', kind: 'update', diff: '+a\n-b' }],
    })).blocks)
      .toEqual([{ label: 'a.rs', code: '+a\n-b', language: 'diff' }])

    const tool = event(2, {
      id: 't',
      type: 'mcp_tool_call',
      server: 's',
      tool: 'search',
      status: 'completed',
      result: { isError: true },
      detail_omitted: true,
    })
    const [call] = artifacts([tool])
    expect(call).toMatchObject({ status: 'error', detail: { eventId: 2 } })
    const full = withDetails(call!, event(2, {
      id: 't',
      type: 'mcp_tool_call',
      server: 's',
      tool: 'search',
      status: 'completed',
      arguments: { query: 'q' },
      result: { content: [{ type: 'text', text: 'No access' }], isError: true },
    }))
    expect(full.blocks.map(block => [block.label, block.code])).toEqual([['Arguments', '{\n  "query": "q"\n}'], ['Result', 'No access']])

    const agent = event(3, {
      id: 'a',
      type: 'subagent',
      name: 'Review',
      prompt: 'Short…',
      status: 'completed',
      result: 'Done…',
      detail_omitted: true,
    })
    const [team] = activityEntries([agent])
    const reviewer = team?.kind === 'team' ? team.agents[0]! : undefined
    expect(reviewer?.detail).toMatchObject({ eventId: 3 })
    const whole = withDetails(reviewer!, event(3, {
      id: 'a',
      type: 'subagent',
      name: 'Review',
      prompt: 'Short prompt in full',
      status: 'completed',
      result: 'Done in full',
    }))
    expect(whole.subagent).toMatchObject({ prompt: 'Short prompt in full', result: 'Done in full', state: 'done' })
  })

  it('keeps stopped calls distinct when a retry reuses an ID without starting a turn', () => {
    const item = { id: 'tool', type: 'command_execution', command: 'pnpm test' }
    const start = event(1, { ...item, status: 'in_progress' }, 'item.started')
    const attempt = {
      ...event(2, {}),
      type: 'status',
      text: 'Preparing workspace',
      payload: { attempt: true },
      timeline: true,
    }
    const failed = { ...attempt, type: 'runner.failed', payload: {} }
    expect(artifacts([start, failed])[0]).toMatchObject({ status: 'info', statusLabel: 'Stopped' })
    const done = event(3, { ...item, status: 'completed', started_at: 10000 }, 'item.completed', 11000)
    const calls = artifacts([start, attempt, done])
    expect(calls).toHaveLength(2)
    expect(calls[0]).toMatchObject({ status: 'info', statusLabel: 'Stopped', sourceIds: ['chat:1'] })
    expect(calls[1]).toMatchObject({ status: 'done', durationMs: 1000, sourceIds: ['chat:3'] })
  })

  it('uses a reported command duration when no elapsed time is available', () => {
    const item = {
      id: 'tool',
      type: 'command_execution',
      status: 'completed',
      duration_ms: 12000,
    }
    const done = event(2, { ...item })
    expect(artifacts([done])[0]?.durationMs).toBe(12000)
    expect(artifacts([event(2, { ...item, started_at: 500 })])[0]?.durationMs).toBe(1500)
    const start = event(1, { ...item, status: 'in_progress' }, 'item.started')
    expect(artifacts([start])[0]?.durationMs).toBeUndefined()
    expect(artifacts([start, done])[0]?.durationMs).toBe(1000)
    expect(artifacts([event(2, { ...item, duration_ms: -1 })])[0]?.durationMs).toBeUndefined()
    expect(done.payload?.item).toEqual(item)
  })

  it('times a call from the first snapshot this reader saw when the page carries no start', () => {
    const started = event(1, {
      id: 'c',
      type: 'command_execution',
      command: 'ls',
      status: 'in_progress',
    }, 'item.started')
    const done = event(2, {
      id: 'c',
      type: 'command_execution',
      command: 'ls',
      status: 'completed',
      exit_code: 0,
      detail_omitted: true,
    })
    expect(artifacts([started, done])[0]).toMatchObject({
      time: 1000,
      durationMs: 1000,
      status: 'done',
      detail: { eventId: 2 },
    })
    // A single snapshot without a start keeps no duration, as before.
    expect(artifacts([done])[0]!.durationMs).toBeUndefined()
  })

  it('builds a subagent’s loaded steps like the conversation’s own activity', () => {
    const steps = stepArtifacts([
      event(1, {
        id: 'grep',
        parent_id: 'agent',
        type: 'command_execution',
        command: 'rg -n webhook',
        status: 'completed',
        exit_code: 0,
      }),
      event(2, {
        id: 'note',
        parent_id: 'agent',
        type: 'subagent_message',
        text: 'Halfway',
      }),
      event(3, {
        id: 'nested',
        parent_id: 'agent',
        type: 'subagent',
        name: 'Nested',
        status: 'in_progress',
      }),
      event(4, {
        id: 'plan',
        parent_id: 'agent',
        type: 'todo_list',
        items: [{ text: 'Check', completed: false }],
      }),
    ])
    expect(steps.map(step => [step.kind, step.title])).toEqual([
      ['search', 'Search files'],
      ['subagent', 'Nested'],
      ['plan', 'Updated the plan'],
    ])
    expect(steps[1]!.subagent).toMatchObject({ chatId: 'chat', itemIds: ['nested'] })
  })
})

describe('folded runs', () => {
  it('shows a folded run as one row among the actions, counting its calls', () => {
    const rows = artifacts([
      event(1, {
        id: 'read',
        type: 'command_execution',
        command: 'cat a.rs',
        status: 'completed',
        exit_code: 0,
      }),
      folded(6, 2, { command_execution: 3, file_change: 1 }),
    ])
    expect(rows.map(row => row.kind)).toEqual(['read', 'folded'])
    expect(rows[1]).toMatchObject({
      title: '4 actions',
      subtitle: '3 commands · 1 file change',
      status: 'done',
      time: 1500,
      durationMs: 4500,
      folded: {
        chatId: 'chat',
        eventId: 6,
        from: 2,
        to: 6,
        count: 4,
      },
    })
    expect(agentSteps(rows).map(step => [step.title, step.detail])).toEqual([
      ['Read a.rs', 'a.rs'],
      ['4 actions', '3 commands · 1 file change'],
    ])
    expect(actionSentence(rows)).toBe('Read 1 file, edited 1 file, ran 3 commands')
    expect(foldedKinds({ web_search: 1, reasoning: 2, other_kind: 1 })).toBe('2 thoughts · 1 web search · 1 other kind')
  })

  it('keeps a folded run with the preceding calls across a page boundary', () => {
    const calls = Array.from({ length: 60 }, (_, index) => event(index + 1, {
      id: `c${index}`,
      type: 'command_execution',
      command: 'ls',
      status: 'completed',
      exit_code: 0,
    }))
    const entries = activityEntries([...calls, folded(200, 100, { command_execution: 40 })])
    expect(entries.filter(entry => entry.kind === 'group').map(entry => entry.kind === 'group' && entry.artifacts.length)).toEqual([61])
  })

  it('keeps a folded run delivered after the steps beside it, then replaces it by its calls', () => {
    const live = new LiveTimeline()
    const step = event(7, {
      id: 'x',
      parent_id: 'agent',
      type: 'command_execution',
      command: 'ls',
    })
    live.apply([event(1, { id: 'u', type: 'agent_message' }), step, folded(6, 2, { command_execution: 2 }), event(8, {
      id: 'last',
      type: 'command_execution',
      command: 'ls',
      status: 'completed',
    })], [], 8)
    expect(live.events.map(item => [item.id, item.type])).toEqual([[1, 'item.completed'], [6, 'activity.folded'], [7, 'item.completed'], [8, 'item.completed']])
    // A duplicate delivery does not add it twice.
    live.apply([folded(6, 2, { command_execution: 2 })], [], 8)
    expect(live.events).toHaveLength(4)

    const calls = [2, 4, 6].map(id => event(id, {
      id: `c${id}`,
      type: 'command_execution',
      command: 'ls',
      status: 'completed',
      exit_code: 0,
    }))
    live.expand(6, [...calls, {
      ...step,
      id: 3,
      payload: {},
      type: 'context.usage',
    }])
    expect(live.events.map(item => item.id)).toEqual([1, 2, 3, 4, 6, 7, 8])
    expect(live.events.some(item => item.type === 'activity.folded')).toBe(false)
    // The step of a subagent outside the history shows when that subagent opens.
    expect(artifacts(live.events).map(row => row.id)).toEqual(['0:u', '0:c2', '0:c4', '0:c6', '0:last'])

    // The shown history splices the same way while the stream completes its copy.
    expect(unfoldEvents([event(1, {}), folded(6, 2, { command_execution: 2 }), step], 6, calls).map(item => item.id)).toEqual([1, 2, 4, 6, 7])
  })
})

it('preserves the inline group key when a subagent poll replaces its first call', () => {
  const item = {
    id: 'tool',
    parent_id: 'agent',
    type: 'command_execution',
    command: 'echo hello',
  }
  const group = (call: ChatEvent) => teamEntries([{ kind: 'group', id: 'agent', artifacts: stepArtifacts([call]) }])[0]!
  expect(group(event(1, item, 'item.started')).id).toBe(group(event(32, { ...item, exit_code: 0 })).id)
})

it('resolves the first visible call across a prepend before and after unfolding', () => {
  const cmd = (id: number, exit = 0) => event(id, {
    id: `item${id}`,
    type: 'command_execution',
    command: `echo ${id}`,
    exit_code: exit,
  })
  const earlier = Array.from({ length: 30 }, (_, i) => cmd(i + 1))
  const run = folded(103, 100, { command_execution: 3 })
  run.payload = { ...run.payload, first: 101 }
  const index = (events: ChatEvent[]) => stepIndex(agentSteps(artifacts([...earlier, ...events, cmd(104, 1)])), 'chat:101')
  expect(index([run])).toBe(30)
  expect(index([cmd(101), cmd(102), cmd(103)])).toBe(30)
})

it('uses folded endpoints as anchors without splitting consecutive reads', () => {
  const page = agentSteps(artifacts([folded(6, 2, { command_execution: 3 })]))
  const members = pageMembers(page)
  const calls = [2, 4, 6].map(id => event(id, {
    id: `r${id}`,
    type: 'command_execution',
    command: `cat file${id}`,
    exit_code: 0,
  }))
  expect(pendingCalls(artifacts(calls), members, false)).toEqual([])
  expect(agentSteps(artifacts(calls), members).map(step => step.items.length)).toEqual([3])
  const extended = artifacts([
    event(1, {
      id: 'earlier',
      type: 'command_execution',
      command: 'cat before',
      exit_code: 0,
    }),
    ...calls,
    event(7, {
      id: 'later',
      type: 'command_execution',
      command: 'cat after',
      exit_code: 0,
    }),
  ])
  const steps = agentSteps(extended, members)
  expect(steps.map(step => step.items.length)).toEqual([1, 3, 1])
  expect(pageRange(steps, members)).toEqual({ start: 1, end: 2 })
})

it('restores a whole unfolded run when a parallel command moves before it', () => {
  const parallel = { id: 'parallel', type: 'command_execution', command: 'echo done' }
  const done = event(9, { ...parallel, exit_code: 0 })
  const run = folded(8, 4, { command_execution: 3 })
  const order = captureOrder(artifacts([run, done]))
  const reads = [4, 6, 8].map(id => event(id, {
    id: `r${id}`,
    type: 'command_execution',
    command: `cat file${id}`,
    exit_code: 0,
  }))
  const loaded = artifacts([event(1, parallel, 'item.started'), ...reads, done])
  const restored = readingOrder(loaded, order)
  expect(restored.map(call => call.command)).toEqual(['cat file4', 'cat file6', 'cat file8', 'echo done'])
  expect(agentSteps(restored).map(step => step.items.length)).toEqual([3, 1])
})
