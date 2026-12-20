/**
 * What the agent's steps did between two renders, so that only changes observed live move: a
 * conversation opened on finished work shows its timeline at rest. Android mirrors this in
 * ActivityMotion.kt.
 */
export type StepPhase = 'running' | 'failed' | 'done' | 'stopped'

export interface StepSnapshot {
  id: string
  phase: StepPhase
}

export interface StepChanges {
  /** Steps that joined after every step already shown: they arrive, drawing their connector. */
  joined: string[]
  /** Steps shown before that have just failed: their mark shakes once. */
  failed: string[]
  /** Steps shown running that have just finished: their mark pops. */
  finished: string[]
}

export function stepPhase(step: { failed: boolean, running: boolean, stopped?: boolean }): StepPhase {
  if (step.failed)
    return 'failed'
  if (step.stopped)
    return 'stopped'
  return step.running ? 'running' : 'done'
}

export function stepChanges(previous: readonly StepSnapshot[], next: readonly StepSnapshot[], hiddenRunning: ReadonlySet<string> = new Set()): StepChanges {
  const before = new Map(previous.map(step => [step.id, step.phase]))

  // Only the end of the timeline grows: steps that take the place of others, such as the calls of
  // an opened folded run, even the last one, are already where the reader is looking.
  const nextIds = new Set(next.map(step => step.id))
  const replaced = previous.some(step => !nextIds.has(step.id))
  const lastKnown = next.findLastIndex(step => before.has(step.id))
  const joined = previous.length && !replaced ? next.slice(lastKnown + 1).map(step => step.id) : []

  // Running calls in the working indicator have a known phase but no visible row yet.
  const phase = (id: string) => hiddenRunning.has(id) ? 'running' : before.get(id)
  const failed = next
    .filter(step => step.phase === 'failed' && phase(step.id) !== undefined && phase(step.id) !== 'failed')
    .map(step => step.id)
  const finished = next
    .filter(step => step.phase === 'done' && phase(step.id) === 'running')
    .map(step => step.id)

  return { joined, failed, finished }
}

/** The share of a change's lines that it added, from 0 to 1, or null when it changed none. */
export function diffShare(added: number, removed: number): number | null {
  const total = added + removed
  return total > 0 ? added / total : null
}
