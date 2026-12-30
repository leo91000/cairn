import type { ChatDetail, ChatWakeup } from '../../../packages/contracts/chats'
import type { ChatEvent } from '../../../packages/contracts/contracts'
import { describe, expect, it } from 'vitest'
import { activityEntries } from '../src/activity'
import { scheduledWakeup } from '../src/chat-delivery'
import { liveWakeup } from '../src/chat-wait'
import {
  continuesGoal,
  GOAL_CHARS,
  goalCommand,
  goalDraft,
  goalProblem,
  goalView,
} from '../src/goal'
import { filOf } from '../src/signal'

const wakeup = {
  id: 'goal:1',
  messageId: 'first',
  reason: 'Continue the goal',
  seconds: 1,
  createdAt: 5,
  wakeAt: 5,
} as ChatWakeup

function chat(values: Record<string, unknown> = {}) {
  return {
    id: 'chat',
    title: 'Release',
    lifecycle: 'active',
    status: 'succeeded',
    paused: false,
    unread: false,
    pendingQuestions: 0,
    updatedAt: 5,
    execution: { status: 'succeeded' },
    goal: {
      objective: 'Ship it',
      status: 'active',
      note: null,
      turns: 1,
      maxTurns: 50,
      createdAt: 1,
      updatedAt: 1,
    },
    ...values,
  } as unknown as ChatDetail
}

describe('goal command', () => {
  it('reads an objective, an action or an ordinary message', () => {
    expect(goalCommand(' /goal Ship it\nwith tests ')).toEqual({ kind: 'set', objective: 'Ship it\nwith tests' })
    expect(goalCommand('/goal')).toEqual({ kind: 'set', objective: '' })
    expect(goalCommand('/GOAL Pause')).toEqual({ kind: 'update', action: 'pause' })
    expect(goalCommand('/goal resume the migration')).toEqual({ kind: 'set', objective: 'resume the migration' })
    for (const text of ['/goals are nice', 'Use /goal here', 'goal'])
      expect(goalCommand(text)).toBeNull()
  })

  it('blocks only goal commands until a comparison candidate is chosen', () => {
    const trial = chat({ isComparisonTrial: true, goal: null })
    expect(goalDraft('/go', trial)).toMatchObject({ blocked: false, hint: expect.stringContaining('Choose this candidate') })
    expect(goalDraft('/goals are nice', trial)).toEqual({ command: null, blocked: false, hint: '' })
    for (const text of [' /GOAL Ship it', '/goal resume', '/goal']) {
      const draft = goalDraft(text, trial)
      expect(draft.blocked).toBe(true)
      expect(draft.hint).toContain('Choose this candidate')
      expect(goalDraft(text, chat({ isComparisonTrial: false })).blocked).toBe(false)
    }
  })

  it('explains what cannot be sent', () => {
    expect(goalProblem({ kind: 'update', action: 'pause' }, true, true)).toBe('')
    expect(goalProblem({ kind: 'update', action: 'pause' }, false, false)).toContain('no goal')
    expect(goalProblem({ kind: 'set', objective: '' }, false, false)).toContain('Describe')
    expect(goalProblem({ kind: 'set', objective: 'a'.repeat(GOAL_CHARS + 1) }, false, false)).toContain('4000')
    expect(goalProblem({ kind: 'set', objective: 'Ship it' }, false, true)).toContain('Plan')
    expect(goalProblem({ kind: 'set', objective: 'Ship it' }, true, false)).toBe('')
  })
})

describe('goal state', () => {
  it('offers to resume a goal that something holds', () => {
    expect(goalView(chat({ goal: null }))).toBeNull()
    expect(goalView(chat())?.action).toBe('pause')
    expect(goalView(chat({ paused: true }))?.action).toBe('resume')
    expect(goalView(chat({ execution: { status: 'failed' } }))?.action).toBe('resume')
    const moving = { execution: { status: 'cancelled' }, codingAgentSwitch: { provider: 'claude', error: null } }
    expect(goalView(chat(moving))?.action).toBe('pause')
    expect(goalView(chat({ ...moving, codingAgentSwitch: null }))?.action).toBe('resume')
    const planned = { plan: true }
    expect(goalView(chat({ execution: { status: 'succeeded', chatExecution: planned } }))?.action).toBe('resume')
    expect(goalView(chat({ execution: { status: 'running', chatExecution: planned } }))?.action).toBe('pause')
    const compacted = { operation: 'compact', afterPlan: true }
    expect(goalView(chat({ execution: { status: 'succeeded', chatExecution: compacted } }))?.action).toBe('resume')
    for (const [status, action] of [['paused', 'resume'], ['blocked', 'resume'], ['limited', 'resume'], ['completed', null]])
      expect(goalView(chat({ goal: { ...chat().goal, status } }))?.action).toBe(action)
  })

  it('shows the next turn as work rather than a scheduled wait', () => {
    const continuing = chat({ wakeup })
    expect(continuesGoal(wakeup)).toBe(true)
    expect(continuesGoal({ id: 'wait' })).toBe(false)
    expect(scheduledWakeup(continuing)).toBeNull()
    expect(liveWakeup(continuing)).toBeNull()

    const fil = filOf([continuing])
    expect(fil.waiting).toEqual([])
    expect(fil.live.map(item => item.subtitle)).toEqual(['Continuing toward the goal'])

    const event = {
      id: 3,
      chatId: 'chat',
      createdAt: 5,
      type: 'chat.wakeup',
      text: 'Continuing toward the goal',
      payload: wakeup,
    } as unknown as ChatEvent
    expect(activityEntries([event], true).map(entry => entry.kind)).toEqual(['goal'])
  })
})
