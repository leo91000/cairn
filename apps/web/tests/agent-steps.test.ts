import type { ChatEvent } from '../../../packages/contracts/contracts'
import { describe, expect, it } from 'vitest'
import {
  actionSentence,
  agentSteps,
  captureOrder,
  eventAnchor,
  pageMembers,
  pageRange,
  pendingCalls,
  readingOrder,
  sheetStep,
  stepCounts,
  updatePageEnd,
} from '../src/agent-steps'
import { fixtureEntries } from './timeline-fixture'

let id = 0

function command(command: string, exit: number | null, type = 'item.completed'): ChatEvent {
  return {
    id: ++id,
    chatId: 'chat',
    createdAt: id,
    type,
    text: '',
    payload: {
      item: {
        id: `c${id}`,
        type: 'command_execution',
        command,
        aggregated_output: '',
        exit_code: exit,
        status: exit === null ? 'in_progress' : exit ? 'failed' : 'completed',
      },
    },
  }
}

function edit(...paths: string[]): ChatEvent {
  return {
    id: ++id,
    chatId: 'chat',
    createdAt: id,
    type: 'item.completed',
    text: '',
    payload: {
      item: {
        id: `f${id}`,
        type: 'file_change',
        status: 'completed',
        changes: paths.map(path => ({ path, kind: 'update' })),
      },
    },
  }
}

function artifacts(events: ChatEvent[], chat = true) {
  return fixtureEntries(events, chat).flatMap(entry => entry.kind === 'group' ? entry.artifacts : [])
}

describe('agent steps', () => {
  it('counts failures and consecutive read boundaries exactly as the expanded timeline does', () => {
    const items = artifacts([
      ...Array.from({ length: 32 }, () => command('cat file.ts', 0)),
      command('cat missing.ts', 1),
      command('cat pending.ts', null, 'item.started'),
      command('pnpm test', 1),
    ])
    const steps = agentSteps(items)
    expect(stepCounts(items)).toEqual({ count: steps.length, failures: steps.filter(step => step.failed).length })
  })

  it('summarises the actions between two messages in one sentence', () => {
    const items = artifacts([command('sed -n 1,80p src/cart.ts', 0), command('sed -n 1,40p src/cart.test.ts', 0), command('rg -n discount src', 0), edit('src/cart.ts', 'src/cart.test.ts'), command('pnpm test', 1), command('pnpm test', 0)])
    expect(actionSentence(items)).toBe('Read 2 files, searched once, edited 2 files, ran 2 commands')
    expect(actionSentence([])).toBe('Followed the run')
  })

  it('tells browsing files apart from searching them', () => {
    expect(actionSentence(artifacts([command('rg --files src/components', 0)]))).toBe('Browsed files')
    expect(actionSentence(artifacts([command('ls src', 0), command('rg --files src', 0), command('rg -n cart src', 0)]))).toBe('Browsed files 2 times, searched once')
  })

  it('folds consecutive reads and keeps failures and running steps apart', () => {
    const steps = agentSteps(artifacts([command('sed -n 1,80p src/cart.ts', 0), command('cat src/cart.test.ts', 0), edit('src/cart.ts'), command('pnpm test', 1), command('cat README.md', null, 'item.started')]))
    expect(steps).toMatchObject([
      {
        title: 'Read 2 files',
        detail: 'cart.ts · cart.test.ts',
        failed: false,
        running: false,
      },
      {
        title: 'File changes',
        detail: 'cart.ts',
        failed: false,
        running: false,
      },
      {
        title: 'Run tests',
        detail: 'pnpm test',
        failed: true,
        running: false,
      },
      {
        title: 'Read README.md',
        detail: 'cat README.md',
        failed: false,
        running: true,
      },
    ])
  })

  it('counts unique read paths even when their names match', () => {
    const reads = artifacts([command('cat a/index.ts', 0), command('cat a/index.ts', 0), command('cat b/index.ts', 0)])
    expect(agentSteps(reads)[0]).toMatchObject({ title: 'Read 2 files', detail: 'a/index.ts · b/index.ts' })
    expect(agentSteps(reads.slice(0, 2))[0]).toMatchObject({ title: 'Read 1 file', detail: 'index.ts' })
  })

  it('names a failed session notice of a run by its message', () => {
    const [step] = agentSteps(artifacts([{
      id: ++id,
      chatId: 'run',
      createdAt: id,
      type: 'error',
      text: 'Validation needs attention.',
      payload: { message: 'Validation needs attention.' },
    }], false))
    expect(step).toMatchObject({ detail: 'Validation needs attention.', failed: true })
  })
})

it('splits a thousand consecutive reads into steps of at most thirty calls without losing any', () => {
  const items = artifacts(Array.from({ length: 1001 }, (_, i) => command(`cat file${i}.ts`, 0)))
  const steps = agentSteps(items)
  expect(steps).toHaveLength(34)
  expect(steps.every(step => step.items.length <= 30)).toBe(true)
  expect(steps.flatMap(step => step.items)).toEqual(items)
})

it('preserves every card in an open read step after a prepend', () => {
  const reads = artifacts(Array.from({ length: 31 }, (_, i) => command(`cat file${i}.ts`, 0)))
  const groups = pageMembers(agentSteps(reads.slice(1)))
  expect(agentSteps(reads, groups).at(-1)!.items).toEqual(reads.slice(1))
})

it('preserves both parallel reads when an earlier start reverses their order', () => {
  const reads = artifacts([command('cat a.ts', 0), command('cat b.ts', 0)])
  const groups = pageMembers(agentSteps(reads))
  const earlier = { ...reads[1]!, sourceIds: ['chat:0', ...reads[1]!.sourceIds!] }
  const steps = agentSteps([earlier, reads[0]!], groups)
  expect(steps.map(step => step.items)).toEqual([[earlier, reads[0]]])
})

it('keeps new reads outside the open sheet until the reader advances', () => {
  const reads = artifacts([command('cat a.ts', 0), command('cat b.ts', 0)])
  const groups = pageMembers(agentSteps(reads.slice(0, 1)))
  expect(agentSteps(reads, groups).map(step => step.items)).toEqual([[reads[0]], [reads[1]]])
})

it('retains the page when its last command started before the other 29', () => {
  const calls = artifacts(Array.from({ length: 30 }, (_, i) => command(`echo ${i}`, 0)))
  const members = pageMembers(agentSteps(calls))
  const earlier = { ...calls.at(-1)!, sourceIds: ['chat:0', ...calls.at(-1)!.sourceIds!] }
  const reordered = [earlier, ...calls.slice(0, -1)]
  expect(pageRange(agentSteps(reordered, members), members)).toEqual({ start: 0, end: 30 })
  const appended = artifacts([command('echo next', 0)])
  expect(pageRange(agentSteps([...reordered, ...appended], members), members)).toEqual({ start: 0, end: 30 })
})

it('preserves ordered sheet cards when an older start splits a read step', () => {
  const reads = artifacts([command('cat a.ts', 0), command('cat b.ts', 0), command('echo done', 0)])
  const selected = agentSteps(reads)[0]!
  const reordered = [reads[1]!, reads[2]!, reads[0]!]
  const current = agentSteps(reordered)[2]!
  expect(sheetStep(selected, current, reordered).items).toEqual(reads.slice(0, 2))
})

it('brings a deferred failure on an earlier page into view on refresh', () => {
  const calls = artifacts(Array.from({ length: 32 }, (_, i) => command(`echo ${i}`, i === 0 ? 1 : 0)))
  const page = pageMembers(agentSteps(calls.slice(2)))
  const steps = agentSteps(calls, page)
  const pending = new Set([eventAnchor(calls[0]!), eventAnchor(calls[1]!)])
  const end = updatePageEnd(steps, page, pending)
  expect(end).toBe(30)
  expect(steps.slice(end - 30, end)[0]!.failed).toBe(true)
})

it('recognizes parallel starts delivered after the page opened', () => {
  const calls = artifacts(Array.from({ length: 30 }, (_, i) => command(`echo ${i}`, 0)))
  const page = pageMembers(agentSteps(calls))
  const hidden = artifacts([command('echo pending', null, 'item.started')])[0]!
  const extended = [calls[0]!, hidden, ...calls.slice(1)]
  const pending = new Set(pendingCalls(extended, page, true))
  expect(pending).toEqual(new Set([eventAnchor(hidden)]))
  const completed = { ...hidden, status: 'error' as const }
  expect(updatePageEnd(agentSteps([calls[0]!, completed, ...calls.slice(1)]), page, pending)).toBe(31)
})

it('defers a finished call inserted between page members without a running frame', () => {
  const calls = artifacts(Array.from({ length: 30 }, (_, i) => command(`echo ${i}`, 0)))
  const page = pageMembers(agentSteps(calls))
  const failed = artifacts([command('echo failed', 1)])[0]!
  expect(pendingCalls([calls[0]!, failed, ...calls.slice(1)], page, false)).toEqual([eventAnchor(failed)])
})

it('retains the update when a later failure moves before the whole page', () => {
  const calls = artifacts(Array.from({ length: 60 }, (_, i) => command(`echo ${i}`, 0)))
  const page = pageMembers(agentSteps(calls.slice(-30)))
  const seen = calls.at(-1)!.eventId!
  const failure = artifacts([command('echo failed', 1)])[0]!
  expect(pendingCalls([...calls, failure], page, false, seen)).toEqual([])
  const moved = { ...failure, sourceIds: ['chat:0', ...failure.sourceIds!] }
  const pending = pendingCalls([moved, ...calls], page, false, seen)
  expect(pending).toEqual(['chat:0'])
  expect(updatePageEnd(agentSteps([moved, ...calls]), page, new Set(pending))).toBe(30)
})

it('preserves the displayed order without flagging previous pages as updates', () => {
  const calls = artifacts(Array.from({ length: 100 }, (_, i) => command(`echo ${i}`, 0)))
  const page = pageMembers(agentSteps(calls.slice(-30)))
  const order = captureOrder(calls)
  const moved = { ...calls.at(-1)!, sourceIds: ['chat:0', ...calls.at(-1)!.sourceIds!] }
  const restored = readingOrder([moved, ...calls.slice(0, -1)], order)
  expect(restored).toEqual([...calls.slice(0, -1), moved])
  expect(pendingCalls(restored, page, false)).toEqual([])
  expect(pageRange(agentSteps(restored, page), page)).toEqual({ start: 70, end: 100 })
})
