import type { ConversationExecution } from '../../../packages/contracts/contracts'
import { describe, expect, it } from 'vitest'
import { retryState } from '../src/run-retry'

const run = {
  status: 'queued',
  accountWaitReason: 'Temporary agent error. Retrying in 30 seconds (attempt 1/3).',
  retry: {
    attempt: 1,
    limit: 3,
    nextAttemptAt: 31_000,
    cause: { kind: 'timeout', message: 'workspace routing discovery timed out' },
  },
} as ConversationExecution

describe('retry state', () => {
  it('counts down and shows the next attempt without asking for user input', () => {
    expect(retryState(run, 1000)?.message).toBe('Temporary agent error. Retrying in 30 seconds (attempt 1/3).')
    expect(retryState(run, 11_100)?.message).toContain('in 20 seconds')
    expect(retryState(run, 31_000)?.message).toContain('Retrying now')
  })

  it('presents startup recovery and accepts retry records from previous releases', () => {
    expect(retryState(run, 1000)).toMatchObject({
      attempt: 1,
      limit: 3,
      startup: false,
      seconds: 30,
    })
    expect(retryState({ ...run, retry: { ...run.retry!, limit: 5, cause: { ...run.retry!.cause, startup: true } } }, 1000)).toMatchObject({ limit: 5, startup: true })
  })

  it('keeps account and fencing waits visible and stops when the run starts', () => {
    expect(retryState({ ...run, cancelRequestedAt: 1 }, 1000)).toBeNull()
    expect(retryState({ ...run, accountRequired: 'codex' }, 1000)).toBeNull()
    expect(retryState({ ...run, accountWaitReason: 'Waiting for the previous VM to stop.' }, 1000)).toBeNull()
    expect(retryState({ ...run, status: 'running' }, 1000)).toBeNull()
    expect(retryState({ ...run, status: 'cancelled' }, 1000)).toBeNull()
  })
})
