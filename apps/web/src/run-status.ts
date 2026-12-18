import type { ConversationExecution } from '../../../packages/contracts/contracts'

type RunState = Partial<Pick<ConversationExecution, 'suspendedByExclusive'>> & { status: ConversationExecution['status'] | 'idle' }

export const exclusiveSuspensionLabel = 'Suspended for exclusive work'

export function canStopRun(run?: Pick<ConversationExecution, 'status' | 'nativeCleanupPending' | 'recoveryPending'> | null) {
  return !!run && (['queued', 'running', 'waiting'].includes(run.status)
    || (run.status === 'succeeded' && run.recoveryPending && run.nativeCleanupPending === true))
}

/** A late reservation snapshot must never hide a settled or queued execution. */
export function isExclusivelySuspended(run?: RunState | null) {
  return run?.status === 'running' && !!run.suspendedByExclusive
}

const quietStatuses = new Set(['Working', 'Ready', 'Queued'])

/**
 * The conversation header names a status only when it says more than the avatar: work in progress
 * shows on its ring, and a ready conversation needs nothing. A turn waiting to start is the
 * conversation's own business: its indicator explains a lasting wait. A background task is
 * named, since the agent then waits rather than works.
 */
export function headerStatus(status: string) {
  if (quietStatuses.has(status))
    return null
  return { label: status, failed: status === 'Failed' || status === 'Interrupted' }
}

/** Presentation only: the run remains active for cancellation and queued input. */
export function runDisplayStatus(run: RunState) {
  return isExclusivelySuspended(run) ? 'suspended' : run.status
}
