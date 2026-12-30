import type { Component } from 'vue'
import type { ChatWakeup } from '../../../packages/contracts/chats'
import type { ActivityWait } from '../src/activity'
import type { LiveWait } from '../src/chat-wait'
import {
  afterAll,
  beforeAll,
  expect,
  it,
} from 'vitest'
import { createSSRApp, h } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import { renderToString } from 'vue/server-renderer'
import { githubWaitLinks, waitMembers } from '../src/chat-wait'
import { createSsrServer } from './ssr-fixture'

const server = await createSsrServer()
let card: Component
beforeAll(async () => {
  card = (await server.ssrLoadModule('/apps/web/src/components/ChatWaitCard.vue')).default
}, 30_000)
afterAll(() => server.close())

const wakeup: ChatWakeup = {
  id: 'wait',
  messageId: 'message',
  reason: 'Wait for checks',
  seconds: 60,
  createdAt: 1,
  wakeAt: 60001,
  condition: {
    type: 'plugin',
    conditionType: 'github_pr_checks',
    pluginId: 'github',
    projectId: 'project',
    input: { prNumber: 1, headSha: 'head' },
  },
  display: { title: 'Waiting for required checks on PR #1', short: 'PR #1 checks', details: ['head'] },
}
const observation = {
  state: 'completed',
  type: 'github_pr_checks',
  pluginId: 'github',
  display: { tone: 'ok', title: 'Required checks passed', detail: '' },
}
const resolved: ActivityWait = { wakeup, observation }

function render(wait: ActivityWait, live: Omit<LiveWait, 'settled'>) {
  const app = createSSRApp({ render: () => h(card, { wait, live: { settled: true, ...live } }) })
  // Grouped runs link to their pages.
  app.use(createRouter({ history: createMemoryHistory(), routes: [{ path: '/:path(.*)*', component: { render: () => null } }] }))
  return renderToString(app)
}

it('an observed result only promises resumption while the wakeup is active', async () => {
  expect(await render(resolved, { wakeup, paused: false })).toContain('Resuming when capacity allows')
  const paused = await render(resolved, { wakeup, paused: true })
  expect(paused).toContain('Resumes when you resume the conversation')
  expect(paused).not.toContain('Resuming when capacity allows')
  const cancelled = await render(resolved, { wakeup: null, paused: false })
  expect(cancelled).toContain('Wait cancelled')
  expect(cancelled).not.toContain('Resuming when capacity allows')
  expect(await render({ ...resolved, ended: 'cancelled' }, { wakeup: null, paused: false })).toContain('Wait cancelled')
  expect(await render({ ...resolved, ended: 'replaced' }, { wakeup: null, paused: false })).toContain('Replaced by a later wait call')
})

it('completed resumptions and immediate results retain their historical outcome', async () => {
  const resumed = await render({ ...resolved, resumedAt: 1000 }, { wakeup: null, paused: true })
  expect(resumed).toContain('Required checks passed')
  expect(resumed).not.toContain('Wait cancelled')
  expect(await render({ wakeup: null, observation }, { wakeup: null, paused: false })).toContain('The result was already available')
})

it('names a plugin condition with its latest words, and falls back without them', async () => {
  const polled = { ...wakeup, display: { title: 'Waiting for 2 required checks on PR #1', short: 'PR #1 checks', details: ['head'] } }
  const live = await render({ wakeup }, { wakeup: polled, paused: false })
  expect(live).toContain('Waiting for 2 required checks on PR #1')
  expect(live).toContain('head')
  const bare = { ...wakeup, display: undefined }
  expect(await render({ wakeup: bare }, { wakeup: bare, paused: false })).toContain('Waiting for a condition')
  expect(await render({ wakeup: null, observation: { state: 'completed', type: 'custom', pluginId: 'ci' } }, { wakeup: null, paused: false })).toContain('A condition')
})

it('reserves the live checking indicator for plugin waits', async () => {
  const plugin = { ...wakeup, wakeAt: Date.now() + 60_000 }
  const task: ChatWakeup = { ...plugin, display: undefined, condition: { type: 'task_finished', chatId: 'delegated' } }
  const waiting = await render({ wakeup: task }, { wakeup: task, paused: false })
  expect(waiting).toContain('Waiting for a delegated task to finish')
  expect(waiting).not.toContain('Checking…')
  expect(await render({ wakeup: plugin }, { wakeup: plugin, paused: false })).toContain('Checking…')
})

it('lists the conditions of a group with their results as they arrive', async () => {
  const chatId = '11111111-2222-4333-8444-555555555555'
  const group: ChatWakeup = {
    ...wakeup,
    wakeAt: Date.now() + 600_000,
    condition: { type: 'group', mode: 'all', conditions: [{ type: 'task_finished', chatId }, wakeup.condition as never] },
    display: undefined,
    members: [
      {
        observation: {
          state: 'completed',
          type: 'task_finished',
          chatId,
          status: 'failed',
        },
      },
      { display: wakeup.display, nextCheckAt: Date.now() + 20_000 },
    ],
  }
  const live = await render({ wakeup: group }, { wakeup: group, paused: false })
  expect(live).toContain('Waiting for 2 results')
  expect(live).toContain('aria-expanded="false"')
  expect(live).not.toContain('data-testid="wait-member"')
  expect(live).toContain('1/2')
  // The ring sweeps to its share through a registered property as results arrive.
  expect(live).toMatch(/class="wait-ring[^"]*" style="--wait-ring:50%;"/)
  expect(live).toContain('The task failed')
  const list = await render({ wakeup: group }, { wakeup: group, paused: true })
  expect(list).toContain('PR #1 checks')
  expect(waitMembers(group)[1]?.nextCheckAt).toBe(group.members![1]?.nextCheckAt)
  expect(list).toContain(`/chats/${chatId}`)

  const due = await render({ wakeup: group }, { wakeup: { ...group, wakeAt: 1 }, paused: false })
  expect(due).toContain('The task failed · Resuming soon')

  const first = {
    state: 'completed',
    type: 'group',
    mode: 'any',
    members: [
      { condition: { type: 'task_finished', chatId }, result: null },
      { condition: wakeup.condition, result: observation },
    ],
  }
  const any = { ...group, condition: { ...group.condition!, mode: 'any' } } as ChatWakeup
  const resumed = await render({ wakeup: any, observation: first, resumedAt: 2000 }, { wakeup: null, paused: false })
  expect(resumed).toContain('First result · Required checks passed')
  expect(resumed).toContain('>Any<')
  // The conversation moved on: the list folds behind its meter.
  expect(resumed).toContain('aria-expanded="false"')
  expect(resumed).not.toContain('data-testid="wait-member"')
})

it('identifies delegated tasks, links their conversations and shows task failures', async () => {
  const chatId = 'a11ce123-2222-4333-8444-555555555555'
  const otherId = 'b11ce123-2222-4333-8444-555555555555'
  const group: ChatWakeup = {
    ...wakeup,
    wakeAt: Date.now() + 600_000,
    condition: {
      type: 'group',
      mode: 'all',
      conditions: [{ type: 'task_finished', chatId }, { type: 'task_finished', chatId: otherId }],
    },
    members: [{
      observation: {
        state: 'completed',
        type: 'task_finished',
        status: 'failed',
        error: 'Review failed',
      },
    }, {}],
  }
  const html = await render({ wakeup: group }, { wakeup: group, paused: true })
  expect(html).toContain('Delegated task')
  expect(html).toContain('a11ce123')
  expect(html).toContain('b11ce123')
  expect(html).toContain(`/chats/${chatId}`)
  expect(html).toContain(`/chats/${otherId}`)
  expect(html).toContain('The task failed · Review failed')
  expect(html).toContain('text-danger')
})

it('large groups render a bounded list and retain the full result count', async () => {
  const conditions = Array.from({ length: 100 }, (_, index) => ({ type: 'task_finished' as const, chatId: `chat-${index}` }))
  const group: ChatWakeup = {
    ...wakeup,
    condition: { type: 'group', mode: 'all', conditions },
    display: undefined,
    members: conditions.map((condition, index) => index === 99 ? { observation: { ...condition, state: 'completed', status: 'failed' } } : {}),
  }
  const html = await render({ wakeup: group }, { wakeup: group, paused: true })
  expect(html.match(/data-testid="wait-member"/g)).toHaveLength(10)
  expect(html).toContain('1/100')
  expect(html).toContain('1–10 of 100')
  expect(html).toContain('Next conditions')
  expect(html).toContain('aria-setsize="100"')
  expect(html).not.toContain('/chats/chat-99')
})

it('focuses on the remaining job, keeping receipts out of the collapsed card', async () => {
  const group: ChatWakeup = {
    ...wakeup,
    wakeAt: Date.now() + 60_000,
    condition: { type: 'group', mode: 'all', conditions: [{ type: 'job_finished', jobId: 'android' }, { type: 'job_finished', jobId: 'web' }] },
    members: [{ display: { short: 'Android tests', title: 'Android tests', details: [] } }, {
      observation: { state: 'completed', type: 'job_finished', jobResult: { receipt: { exitCode: 0, elapsedMs: 292578, logTail: 'receipt' } } },
    }],
  }
  const html = await render({ wakeup: group }, { wakeup: group, paused: false })
  expect(html).toContain('Android tests')
  expect(html).toContain('1/2')
  expect(html).not.toContain('receipt')
  expect(html).not.toContain(group.reason)
  expect(waitMembers(group)[1]).toMatchObject({ title: 'Job web', jobStatus: '4 min 53 s' })
})

it('links authorized GitHub waits and results without trusting arbitrary URLs', async () => {
  const condition = {
    type: 'plugin' as const,
    conditionType: 'github_workflow',
    pluginId: 'github',
    input: { runId: 42 },
  }
  const github = { ...wakeup, condition, display: { title: 'Workflow', short: 'Workflow', details: ['Run 42', 'abc1234', 'test/repo', 'PR #7'] } }
  const html = await render({ wakeup: github }, { wakeup: github, paused: false })
  expect(html).toContain('https://github.com/test/repo/actions/runs/42')
  expect(html).toContain('https://github.com/test/repo/pull/7')
  expect(githubWaitLinks(wakeup.condition, ['test/repo'])[0]?.url).toBe('https://github.com/test/repo/pull/1')
  const completed = { state: 'completed', type: 'github_workflow', pluginResult: { pluginId: 'github', repository: 'test/repo', runId: 42 } }
  expect(githubWaitLinks(condition, github.display.details, completed).map(link => link.label)).toEqual(['Actions #42'])
  expect(githubWaitLinks(condition, ['dev_team/repo'])[0]?.url).toBe('https://github.com/dev_team/repo/actions/runs/42')
  expect(githubWaitLinks(condition, ['../repo'])).toEqual([])
  expect(githubWaitLinks(condition, ['test/..'])).toEqual([])
  expect(githubWaitLinks(condition, ['test/repo'], { state: 'unavailable' })).toEqual([])
  expect(githubWaitLinks(undefined, [], {
    type: 'github_workflow',
    state: 'completed',
    pluginResult: {
      pluginId: 'github',
      repository: 'test/repo',
      runId: 42,
      url: 'https://other.invalid',
    },
  })[0]?.url).toBe('https://github.com/test/repo/actions/runs/42')
})

it('keeps the name and pause status visible outside a completed job receipt', async () => {
  const name = 'Android tests'
  const single: ChatWakeup = { ...wakeup, condition: { type: 'job_finished', jobId: 'job' }, display: { short: name, title: name, details: [] } }
  const observation = { state: 'completed', type: 'job_finished', jobResult: { receipt: { exitCode: 0, elapsedMs: 2000 } } }
  const html = await render({ wakeup: single, observation }, { wakeup: single, paused: true })
  expect(html.split('<details')[0]).toContain('Android tests · Resumes when you resume the conversation')
  expect(html.split('<details')[1]).toContain('Exit 0')
})

it('distinguishes delegated tasks needing attention and transient checks from successful results', async () => {
  for (const [outcomeStatus, label] of [['blocked', 'Blocked'], ['needs_input', 'Needs your input']] as const) {
    const group: ChatWakeup = {
      ...wakeup,
      wakeAt: Date.now() + 60_000,
      condition: { type: 'group', mode: 'all', conditions: [{ type: 'task_finished', chatId: 'task' }, { type: 'job_finished', jobId: 'job' }] },
      members: [{
        observation: {
          state: 'completed',
          type: 'task_finished',
          status: 'succeeded',
          outcomeStatus,
        },
      }, {}],
    }
    const card = await render({ wakeup: group }, { wakeup: group, paused: false })
    expect(card).toContain(label)
    expect(card).toContain('1/2')
  }

  const retrying = {
    ...wakeup,
    display: { ...wakeup.display!, details: ['test/repo'] },
    wakeAt: Date.now() + 60_000,
    lastError: 'Busy',
  }
  expect(await render({ wakeup: retrying }, { wakeup: retrying, paused: false })).toContain('Check failed · retrying')
})

it('names jobs that finished immediately', async () => {
  const result = { type: 'job_finished', state: 'completed', jobResult: { name: 'Android tests', receipt: { exitCode: 0 } } }
  expect(await render({ wakeup: null, observation: result }, { wakeup: null, paused: false })).toContain('Android tests')
  const members = waitMembers(null, { type: 'group', members: [{ condition: { type: 'job_finished', jobId: 'id' }, result }] })
  expect(members[0]?.title).toBe('Android tests')
})

it('reports retries alongside an attention outcome in either order', async () => {
  for (const reverse of [false, true]) {
    const conditions = [{ type: 'task_finished' as const, chatId: 'task' }, wakeup.condition as never]
    const members = [{
      observation: {
        state: 'completed',
        type: 'task_finished',
        status: 'succeeded',
        outcomeStatus: 'blocked',
      },
    }, { lastError: 'Busy' }]
    const group: ChatWakeup = {
      ...wakeup,
      wakeAt: Date.now() + 60_000,
      condition: { type: 'group', mode: 'all', conditions: reverse ? conditions.reverse() : conditions },
      members: reverse ? members.reverse() : members,
    }
    const card = await render({ wakeup: group }, { wakeup: group, paused: false })
    expect(card).toContain('Blocked · Check failed · retrying')
  }
})

it('distinguishes identical PR numbers across projects in expanded rows', () => {
  const members = ['first/repo', 'second/repo'].map(repository => ({ display: { short: 'PR #7 checks', title: 'Checks', details: ['abcdef0', repository] } }))
  const conditions = members.map(() => ({
    type: 'plugin' as const,
    conditionType: 'github_pr_checks',
    pluginId: 'github',
    input: { prNumber: 7, headSha: 'abcdef00' },
  }))
  expect(waitMembers({ condition: { type: 'group', mode: 'all', conditions }, members }).map(member => member.details)).toEqual([['first/repo', 'abcdef0'], ['second/repo', 'abcdef0']])
})

it('never pairs a failed member with another workflow’s link', async () => {
  const conditions = [111, 222].map(runId => ({
    type: 'plugin' as const,
    conditionType: 'github_workflow',
    pluginId: 'github',
    input: { runId },
  }))
  const display = { title: 'Workflow', short: 'Workflow', details: ['fixture/repo'] }
  const group: ChatWakeup = {
    ...wakeup,
    wakeAt: Date.now() + 60_000,
    condition: { type: 'group', mode: 'all', conditions },
    members: [{ display, observation: { state: 'unavailable' } }, { display }],
  }
  const card = await render({ wakeup: group }, { wakeup: group, paused: false })
  expect(card).toContain('Result unavailable')
  expect(card).not.toContain('actions/runs/')
  expect(waitMembers(group)[1]?.links?.[0]?.url).toBe('https://github.com/fixture/repo/actions/runs/222')
})

it('links followed GitHub issues and PRs without treating them as workflows', async () => {
  const condition = {
    type: 'plugin' as const,
    conditionType: 'github_follow',
    pluginId: 'github',
    input: { number: 13, kind: 'issue' },
  }
  const github = {
    ...wakeup,
    condition,
    wakeAt: Date.now() + 60000,
    display: { title: 'Following Issue #13', short: 'Issue #13', details: ['org/repo'] },
  }
  const html = await render({ wakeup: github }, { wakeup: github, paused: false })
  expect(html).toContain('GitHub activity')
  expect(html).toContain('https://github.com/org/repo/issues/13')
  expect(githubWaitLinks(undefined, [], {
    type: 'github_follow',
    state: 'completed',
    pluginResult: {
      pluginId: 'github',
      repository: 'org/repo',
      kind: 'pull',
      number: 13,
    },
  })).toEqual([{ repository: 'org/repo', label: 'PR #13', url: 'https://github.com/org/repo/pull/13' }])
  expect(githubWaitLinks(condition, ['org/repo'], { state: 'unavailable' })).toEqual([])
})

it('shows shared GitHub failures and changed heads in resolved wait cards', async () => {
  const follow: ChatWakeup = {
    ...wakeup,
    condition: {
      type: 'plugin',
      conditionType: 'github_follow',
      pluginId: 'github',
      input: { kind: 'pull', number: 7 },
    },
  }
  for (const [state, tone, title, detail] of [
    ['completed', 'error', 'PR #7 · open', 'failures'],
    ['superseded', 'warning', 'PR #7 has a new head', '2222222'],
  ] as const) {
    const result = { state, type: 'github_follow', display: { tone, title, detail } }
    const html = await render({ wakeup: follow, observation: result }, { wakeup: follow, paused: false })
    expect(html).toContain(title)
    expect(html).toContain(detail)
    expect(html).not.toContain('Wait finished')
  }
})
