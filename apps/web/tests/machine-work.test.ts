import type { ChatView } from '../../../packages/contracts/chats'
import type { ExecutionNode } from '../../../packages/contracts/nodes'
import { describe, expect, it } from 'vitest'
import { nodeDiagnostics, nodeHealth } from '../../../packages/contracts/nodes'
import {
  machineAlarm,
  machineOrder,
  machineWork,
  slotState,
} from '../src/machine-work'

function node(overrides: Partial<ExecutionNode> = {}) {
  return {
    id: 'node',
    slots: 4,
    occupiedSlots: 0,
    availableSlots: 4,
    ...overrides,
  } as ExecutionNode
}

function chat(id: string, overrides: Partial<ChatView> = {}) {
  return {
    id,
    slug: '',
    title: id,
    agentId: 'builder',
    agentName: 'Builder',
    projectName: null,
    status: 'running',
    paused: false,
    pendingQuestions: 0,
    unread: false,
    lastActivityAt: 1,
    ...overrides,
  } as ChatView
}

function wait(overrides: Partial<NonNullable<ChatView['wakeup']>> = {}) {
  return { condition: null, wakeAt: 60_000, ...overrides } as NonNullable<ChatView['wakeup']>
}

describe('what takes the slots of a machine', () => {
  it('names the conversations that hold a slot, latest first, whatever their state', () => {
    const work = machineWork(
      node({ occupiedSlots: 3, availableSlots: 1, occupiedBy: ['asks', 'runs', 'waits'] }),
      [
        chat('waits', { status: 'succeeded', lastActivityAt: 10 }),
        chat('asks', { pendingQuestions: 1, lastActivityAt: 20 }),
        chat('elsewhere', { lastActivityAt: 40 }),
        chat('runs', { lastActivityAt: 30 }),
      ],
    )

    expect(work.conversations.map(item => item.title)).toEqual(['runs', 'asks', 'waits'])
    expect(work.conversations.map(item => item.state)).toEqual(['', 'A question to answer', 'Finished'])
    expect(work).toMatchObject({ others: 0, free: 1 })
  })

  it('lists machines by name, whichever reported last', () => {
    const names = ['Attic', 'Élan 1', 'Elan 2', 'Host 1', 'host 2', 'host 10', 'Studio']

    expect(machineOrder(names.map((name, id) => node({ id: String(id), name })).reverse()).map(machine => machine.name)).toEqual(names)
    expect(machineOrder([node({ id: 'b', name: 'Twin' }), node({ id: 'a', name: 'Twin' })]).map(machine => machine.id)).toEqual(['a', 'b'])
  })

  it('says what stops a conversation, and nothing while it works', () => {
    expect(slotState(chat('runs'))).toBe('')
    // The Fil hides it for a while: it still works here.
    expect(slotState(chat('snoozed', { snoozedUntil: Date.now() + 60_000 }))).toBe('')
    expect(slotState(chat('asks', { pendingQuestions: 2 }))).toBe('2 questions to answer')
    expect(slotState(chat('signs in', { accountRequired: 'claude' }))).toBe('Claude Code account needed')
    expect(slotState(chat('paused', {
      status: 'queued',
      paused: true,
      snoozedUntil: 1,
      unread: true,
    }))).toBe('Paused')
    // Pausing the queue leaves the turn working, and a failure says more than the pause it caused.
    expect(slotState(chat('works', { paused: true }))).toBe('')
    expect(slotState(chat('failed', { status: 'failed', paused: true }))).toBe('Failed')
    expect(slotState(chat('suspended', { suspendedByExclusive: {} as NonNullable<ChatView['suspendedByExclusive']> }))).toBe('Suspended for exclusive work')
    // A late reservation snapshot never hides a turn that waits to start.
    expect(slotState(chat('queued again', { status: 'queued', suspendedByExclusive: {} as NonNullable<ChatView['suspendedByExclusive']> }))).toBe('Queued')
    expect(slotState(chat('quota', { accountWaitReason: 'Usage exhausted.' }))).toBe('Waiting for quota')
    // The Fil says it needs a runner, which it has here.
    expect(slotState(chat('queued', { status: 'queued' }))).toBe('Queued')
    expect(slotState(chat('stopped', { status: 'cancelled' }))).toBe('Stopped')
  })

  it('says what a conversation waits for, and why one is blocked until it is read', () => {
    const job = wait({ condition: { type: 'job_finished', jobId: 'fb5b7a52-0000-4000-8000-000000000000' } })
    const outcome = { status: 'blocked', reason: 'Waiting for CI' } as ChatView['outcome']

    expect(slotState(chat('waits', { status: 'succeeded', wakeup: job }))).toBe('Waiting · Background job')
    expect(slotState(chat('sleeps', { status: 'succeeded', wakeup: wait() }))).toMatch(/^Resumes at /)
    expect(slotState(chat('pursues', { status: 'succeeded', wakeup: wait({ id: 'goal:next' }) }))).toBe('Continuing toward the goal')
    expect(slotState(chat('blocked', { status: 'succeeded', outcome }))).toBe('Blocked · Waiting for CI')
    expect(slotState(chat('blocked, then paused', { status: 'succeeded', outcome, paused: true }))).toBe('Blocked · Waiting for CI')
    expect(slotState(chat('unread', {
      status: 'succeeded',
      outcome,
      wakeup: job,
      unread: true,
    }))).toBe('Blocked · Waiting for CI')
    expect(slotState(chat('read', { status: 'succeeded', outcome, wakeup: job }))).toBe('Waiting · Background job')
  })

  it('counts the slots it cannot name', () => {
    const taken = { occupiedSlots: 2, availableSlots: 2 }

    // A conversation this list no longer has, an installation that does not say, and a list not read yet.
    expect(machineWork(node({ ...taken, occupiedBy: ['runs', 'gone'] }), [chat('runs')])).toMatchObject({ others: 1, free: 2 })
    expect(machineWork(node(taken), [chat('runs')])).toEqual({ conversations: [], others: 2, free: 2 })
    expect(machineWork(node({ ...taken, occupiedBy: ['runs', 'gone'] }), [])).toEqual({ conversations: [], others: 2, free: 2 })
  })
})

describe('what a card says about a stopped machine', () => {
  it('says each thing once, the cause that explains the state first', () => {
    const reasons = ['The runtime is not ready yet.', 'KVM is unavailable: enable virtualization.']

    expect(machineAlarm(node(), 'KVM is unavailable', reasons)).toEqual({ state: '', cause: 'KVM is unavailable: enable virtualization.' })
    expect(machineAlarm(node(), 'The privilege change failed', reasons)).toEqual({ state: 'The privilege change failed.', cause: 'The runtime is not ready yet.' })
    expect(machineAlarm(node(), 'Restart it when it is idle.', [])).toEqual({ state: 'Restart it when it is idle.', cause: '' })
  })

  it('dates the last contact of a silent machine once', () => {
    const lost = node({ status: 'offline', lastSeen: 0, capabilities: { backend: 'firecracker', kvm: true } as ExecutionNode['capabilities'] })
    for (const machine of [lost, { ...lost, lastSeen: null }]) {
      const reasons = nodeDiagnostics(machine, 300_000)
      expect(machineAlarm(machine, nodeHealth(machine, 300_000).detail, reasons, true)).toEqual({ state: '', cause: reasons[0] })
    }
  })

  it('shows why an update could not be prepared', () => {
    const stuck = node({ maintenance: 'draining', maintenanceError: 'disk full' })

    expect(machineAlarm(stuck, 'Update preparation failed', ['The runtime is not ready yet.'])).toEqual({ state: '', cause: 'Update preparation failed: disk full.' })
    // Another problem comes first: the update is not what stops it.
    expect(machineAlarm(stuck, 'KVM is unavailable', ['KVM is unavailable: enable virtualization.']).cause).toBe('KVM is unavailable: enable virtualization.')
  })
})
