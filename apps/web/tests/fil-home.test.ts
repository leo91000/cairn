import type { ChatQuestion, ChatView } from '../../../packages/contracts/chats'
import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { Fil, FilItem } from '../src/signal'
import { describe, expect, it } from 'vitest'
import {
  agentStatuses,
  cardQuestion,
  comingUp,
  filBadge,
  needsAnswer,
  questionVersion,
  quickQuestion,
  recentPairs,
} from '../src/fil-home'
import { agentActivity } from '../src/signal'

const agents = [
  { id: 'main', name: 'Main agent', access: { projects: null } },
  { id: 'designer', name: 'Designer', access: { projects: ['cairn'] } },
  { id: 'ops', name: 'Ops', access: { projects: null } },
]
const projects = [{ id: 'cairn', name: 'cairn' }, { id: 'weweb', name: 'weweb' }]
const nothing = { agentId: '', projectId: '' }

function chat(agentId: string, projectId: string | null, updatedAt: number, values: Partial<ChatView> = {}) {
  return {
    id: `${agentId}-${updatedAt}`,
    agentId,
    projectId,
    updatedAt,
    ...values,
  } as ChatView
}

function item(kind: FilItem['kind'], agentKey: string, values: Partial<FilItem> = {}): FilItem {
  const key = `chat:${kind}-${agentKey}-${values.title ?? ''}`
  return {
    key,
    kind,
    title: 'Task',
    subtitle: '',
    agent: agentKey,
    agentKey,
    project: null,
    at: 1,
    to: `/chats/${key}`,
    chatId: key,
    ...values,
  }
}

function fil(values: Partial<Fil> = {}): Fil {
  return {
    forYou: [],
    live: [],
    waiting: [],
    recent: [],
    ...values,
  }
}

describe('recent pairs', () => {
  const pairs = (chats: ChatView[], usable: string[] | null = null, chosen = nothing) =>
    recentPairs(chats, usable, agents, projects, chosen).map(pair => `${pair.agentName}/${pair.projectName}`)

  it('offers each agent and project once, the latest first', () => {
    expect(pairs([
      chat('main', 'cairn', 1),
      chat('designer', 'cairn', 3),
      chat('main', 'cairn', 5),
      chat('ops', null, 4),
      chat('main', 'weweb', 2),
    ])).toEqual(['Main agent/cairn', 'Ops/', 'Designer/cairn'])
  })

  it('leaves out what an agent or a rule started, and the pair already chosen', () => {
    expect(pairs([
      chat('ops', 'cairn', 4, { requestedBy: { chatId: 'other', requestId: null } }),
      chat('ops', 'weweb', 3, { originRule: { ruleId: 'nightly' } as unknown as ChatView['originRule'] }),
      chat('main', 'cairn', 2),
      chat('main', 'weweb', 1),
    ], null, { agentId: 'main', projectId: 'cairn' })).toEqual(['Main agent/weweb'])
  })

  it('never offers what the server would refuse', () => {
    expect(pairs([
      chat('gone', 'cairn', 6),
      chat('ops', 'cairn', 5),
      chat('designer', 'weweb', 4),
      chat('designer', 'deleted', 3),
      chat('designer', 'cairn', 2),
    ], ['designer'])).toEqual(['Designer/cairn'])
  })
})

describe('coming up', () => {
  const rule = (id: string, nextRun: number | null, values: Partial<HookRuleSummary> = {}) => ({
    id,
    name: id,
    trigger: { type: 'clock' },
    blocks: [],
    executionAgentId: 'main',
    startedAgentIds: [],
    nextRun,
    ...values,
  }) as unknown as HookRuleSummary
  const name = (id: string) => agents.find(agent => agent.id === id)?.name ?? ''

  it('puts waits and the next runs of the rules in one order', () => {
    const items = comingUp(
      fil({ waiting: [item('waiting', 'ops', { title: 'Check the deploy', wakeAt: 300 }), item('waiting', 'ops', { title: 'No deadline' })] }),
      [rule('Nightly review', 200, { startedAgentIds: ['designer'] }), rule('Digest', 400)],
      name,
      100,
    )
    expect(items.map(({ title, agentKey, rule }) => ({ title, agentKey, rule }))).toEqual([
      { title: 'Nightly review', agentKey: 'designer', rule: true },
      { title: 'Check the deploy', agentKey: 'ops', rule: false },
      { title: 'Digest', agentKey: 'main', rule: true },
    ])
    expect(items[0].to).toBe('/rules?rule=Nightly%20review')
  })

  it('drops what is already due and stops at the limit', () => {
    const rules = [rule('due', 100), rule('one', 101), rule('two', 102), rule('three', 103)]
    expect(comingUp(fil(), rules, name, 100, 2).map(item => item.title)).toEqual(['one', 'two'])
  })
})

it('asks only for decisions: finished work waiting to be read is not one', () => {
  const waiting = fil({ forYou: [item('unread', 'main'), item('question', 'main'), item('failed', 'ops')] })
  expect(needsAnswer(waiting).map(({ kind }) => kind)).toEqual(['question', 'failed'])
})

describe('the Fil badge', () => {
  it('counts what waits for the person and unread work once each, and says which', () => {
    const read = { unread: false }
    expect(filBadge(fil({}))).toEqual({ count: 0, urgent: false, label: '' })
    expect(filBadge(fil({ forYou: [item('unread', 'main', { unread: true })], live: [item('running', 'ops', { unread: true })] })))
      .toEqual({ count: 2, urgent: false, label: '2 to read' })
    // Read, a question still waits; a failure no longer calls.
    expect(filBadge(fil({ forYou: [item('question', 'main', read), item('failed', 'ops', read)] })))
      .toEqual({ count: 1, urgent: true, label: '1 needs you' })
    expect(filBadge(fil({ forYou: [item('question', 'main', { unread: true }), item('failed', 'ops', { unread: true }), item('unread', 'main')] })))
      .toEqual({ count: 3, urgent: true, label: '2 need you · 1 to read' })
  })
})

describe('quick question', () => {
  type Field = ChatQuestion['fields'][number]

  const option = (id: string) => ({ id, label: id }) as Field['options'][number]
  const field = (values: Partial<Field> = {}) => ({
    id: 'color',
    title: 'Which color?',
    mode: 'single',
    secret: false,
    options: [option('blue'), option('green')],
    ...values,
  }) as Field
  const question = (values: Partial<ChatQuestion> = {}) => ({
    id: 'q',
    chatId: 'chat',
    blocking: true,
    source: 'cairn',
    status: 'pending',
    fields: [field()],
    ...values,
  }) as ChatQuestion

  it('answers one plain choice from the card', () => {
    expect(quickQuestion([question({ status: 'answered' }), question()])).toMatchObject({
      title: 'Which color?',
      fieldId: 'color',
      options: [{ id: 'blue' }, { id: 'green' }],
    })
    expect(quickQuestion([question({ status: 'answered' })])).toBeNull()
  })

  it('hides old choices as soon as the list changes, even if the new read fails or lags behind', () => {
    const first = item('question', 'main', { pendingQuestions: 1 })
    const saved = { version: questionVersion(first), questions: [question()] }
    expect(cardQuestion(first, saved)?.options).toHaveLength(2)
    expect(cardQuestion({ ...first, readAt: 2 }, saved)).toBeNull()

    const next = { ...first, pendingQuestions: 2 }
    expect(cardQuestion(next, saved)).toBeNull()
    expect(cardQuestion(next, { ...saved, version: questionVersion(next) })).toBeNull()
    const refreshed = { version: questionVersion(next), questions: [question(), question({ id: 'second' })] }
    expect(cardQuestion(next, refreshed)?.options).toEqual([])
  })

  it('opens the conversation for anything a single tap could answer wrongly', () => {
    const rich: ChatQuestion[][] = [
      [question(), question({ id: 'second' })],
      [question({ fields: [field(), field({ id: 'size' })] })],
      [question({ fields: [field({ mode: 'multiple' })] })],
      [question({ fields: [field({ secret: true })] })],
      [question({ fields: [field({ options: [] })] })],
      [question({ fields: [field({ options: ['a', 'b', 'c', 'd', 'e'].map(option) })] })],
      [question({ fields: [field({ options: [option('same'), option('same')] })] })],
      [question({ fields: [field({ options: [{ ...option('drop'), description: 'Deletes the old table' }, option('keep')] })] })],
    ]
    for (const questions of rich)
      expect(quickQuestion(questions)?.options).toEqual([])
  })
})

it('says the most pressing thing each agent is up to', () => {
  const statuses = agentStatuses(fil({
    forYou: [item('question', 'main'), item('question', 'asker', { pendingQuestions: 2 }), item('failed', 'ops', { title: 'a' }), item('failed', 'ops', { title: 'b' }), item('unread', 'writer')],
    live: [item('running', 'main'), item('running', 'designer')],
    waiting: [item('waiting', 'designer'), item('waiting', 'planner'), item('waiting', 'planner', { held: true, subtitle: 'Waiting for quota' }), item('waiting', 'reader', { held: true, subtitle: 'Waiting for quota' })],
  }))
  expect(Object.fromEntries([...statuses].map(([agent, status]) => [agent, status.label]))).toEqual({
    main: 'Asks you a question',
    asker: 'Asks you 2 questions',
    ops: '2 failed tasks',
    designer: 'At work on 1 task',
    planner: 'Waiting for quota',
    reader: 'Waiting for quota',
  })
})

it('separates what an agent is doing from what it finished', () => {
  const activity = agentActivity(fil({
    forYou: [item('question', 'ops', { title: 'Asks' }), item('unread', 'ops', { title: 'New result', at: 5 }), item('failed', 'main')],
    live: [item('running', 'ops', { title: 'Runs' }), item('running', 'main')],
    waiting: [item('waiting', 'ops', { title: 'Waits' })],
    recent: [item('read' as FilItem['kind'], 'ops', { title: 'Older', at: 2 }), item('read' as FilItem['kind'], 'ops', { title: 'Newest', at: 9 })],
  }), 'ops')
  expect(activity.now.map(entry => entry.title)).toEqual(['Asks', 'Runs', 'Waits'])
  expect(activity.recent.map(entry => entry.title)).toEqual(['Newest', 'New result', 'Older'])
  expect(activity.total).toBe(6)
})
