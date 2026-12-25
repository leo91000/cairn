import type { ExecutionNode } from '../../../packages/contracts/nodes'
import type { Fil, FilItem } from '../src/signal'
import { describe, expect, it } from 'vitest'
import { nodeDiagnostics, nodeHealth } from '../../../packages/contracts/nodes'
import { machineAlarm, machineWork, slotState } from '../src/machine-work'

function node(overrides: Partial<ExecutionNode> = {}) {
  return {
    id: 'node',
    slots: 4,
    occupiedSlots: 0,
    availableSlots: 4,
    ...overrides,
  } as ExecutionNode
}

function item(chatId: string, at: number, kind = 'running') {
  return ({
    key: `chat:${chatId}`,
    chatId,
    at,
    kind,
  }) as FilItem
}

function fil(overrides: Partial<Fil> = {}): Fil {
  return {
    forYou: [],
    live: [],
    waiting: [],
    recent: [],
    ...overrides,
  }
}

describe('what takes the slots of a machine', () => {
  it('names the conversations that hold a slot, latest first, whatever their state', () => {
    const work = machineWork(
      node({ occupiedSlots: 3, availableSlots: 1, occupiedBy: ['asks', 'runs', 'waits'] }),
      fil({ forYou: [item('asks', 20, 'question')], live: [item('runs', 30), item('elsewhere', 40)], waiting: [item('waits', 10, 'waiting')] }),
    )

    expect(work.conversations.map(item => item.chatId)).toEqual(['runs', 'asks', 'waits'])
    expect(work).toMatchObject({ others: 0, free: 1 })
  })

  it('names a conversation once when it asks something while it runs', () => {
    const work = machineWork(
      node({ occupiedSlots: 1, availableSlots: 3, occupiedBy: ['runs'] }),
      fil({ forYou: [item('runs', 10, 'question')], live: [item('runs', 10)] }),
    )

    expect(work.conversations).toHaveLength(1)
    expect(work.others).toBe(0)
  })

  it('says what stops a conversation, and nothing while it works', () => {
    expect(slotState({ kind: 'question', subtitle: 'Needs your answer' })).toBe('Needs your answer')
    expect(slotState({ kind: 'running', subtitle: 'Working' })).toBe('')
    expect(slotState({ kind: 'snoozed', subtitle: 'Snoozed' })).toBe('Snoozed')
    expect(slotState({
      kind: 'snoozed',
      runs: true,
      subtitle: 'Snoozed',
    })).toBe('')
    // The Fil says it needs a runner, which it has here.
    expect(slotState({ kind: 'queued', subtitle: 'Needs a free runner' })).toBe('Queued')
    // The Fil lists what a conversation waits for under “Waiting”; here nothing else says it.
    expect(slotState({ kind: 'waiting', condition: true, subtitle: 'Background job' })).toBe('Waiting · Background job')
    expect(slotState({ kind: 'waiting', subtitle: 'Waiting for quota' })).toBe('Waiting for quota')
    // A resting line names its agent and project: its state is said instead.
    expect(slotState({ kind: 'recent', subtitle: 'Builder · Atlas' })).toBe('Stopped')
    expect(slotState({ kind: 'recent', parked: true, subtitle: 'Builder · Atlas' })).toBe('Waiting')
    expect(slotState({ kind: 'recent', untouched: true, subtitle: 'Builder · Atlas' })).toBe('Not started')
    expect(slotState({ kind: 'recent', finished: true, subtitle: 'Finished' })).toBe('Finished')
    expect(slotState({ kind: 'recent', outcome: 'blocked', subtitle: 'Blocked · CI' })).toBe('Blocked · CI')
  })

  it('counts the slots it cannot name', () => {
    const taken = { occupiedSlots: 2, availableSlots: 2 }

    // A conversation this list no longer has, an installation that does not say, and a list not read yet.
    expect(machineWork(node({ ...taken, occupiedBy: ['runs', 'gone'] }), fil({ live: [item('runs', 1)] }))).toMatchObject({ others: 1, free: 2 })
    expect(machineWork(node(taken), fil({ live: [item('runs', 1)] }))).toEqual({ conversations: [], others: 2, free: 2 })
    expect(machineWork(node({ ...taken, occupiedBy: ['runs', 'gone'] }))).toEqual({ conversations: [], others: 2, free: 2 })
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
