import type { ExecutionNode } from '../../../packages/contracts/nodes'
import type { Fil, FilItem } from './signal'
import { freeSlots } from '../../../packages/contracts/nodes'

export interface MachineWork {
  /** The conversations holding a slot that this person can open, latest first. */
  conversations: FilItem[]
  /** Slots held by something this list cannot name: a conversation that is gone, or an installation not updated yet. */
  others: number
  free: number
}

/** Whether a conversation that holds a slot works there, a snooze only hiding it from the Fil. */
export function isWorking(item: Pick<FilItem, 'kind' | 'runs'>) {
  return item.kind === 'running' || !!item.runs
}

/** Why a conversation that holds a slot is not working; empty while it works. */
export function slotState(item: Pick<FilItem, 'kind' | 'runs' | 'subtitle' | 'condition' | 'finished' | 'outcome' | 'untouched' | 'parked'>) {
  if (isWorking(item))
    return ''

  // It already has its slot: only its next turn is waiting.
  if (item.kind === 'queued')
    return 'Queued'
  // Its line only names what it waits for, under the Fil's “Waiting” heading.
  if (item.kind === 'waiting' && item.condition)
    return `Waiting · ${item.subtitle}`

  // A resting conversation's line names its agent and project instead of its state.
  if (item.kind === 'recent' && !item.finished && !item.outcome)
    return item.untouched ? 'Not started' : item.parked ? 'Waiting' : 'Stopped'

  return item.subtitle
}

/**
 * What stops a machine, as short sentences: its state, then the cause unless that already says it.
 * The first reason of a `silent` machine dates its last contact, as its state does, and says what to check.
 */
export function machineAlarm(node: ExecutionNode, state: string, reasons: readonly string[], silent = false) {
  const failed = node.maintenance != null && node.maintenanceError ? [`Update preparation failed: ${node.maintenanceError}`] : []
  const sentence = (text: string) => /[.!?]$/.test(text) ? text : `${text}.`
  const cause = silent ? reasons[0] : [...failed, ...reasons].find(reason => reason.startsWith(state.replace(/\.$/, '')))
  if (cause)
    return { state: '', cause: sentence(cause) }

  return { state: sentence(state), cause: reasons[0] ? sentence(reasons[0]) : '' }
}

/** What takes the slots of a machine: its conversations by name, then the rest as a count. */
export function machineWork(node: ExecutionNode, fil?: Fil): MachineWork {
  const holding = new Set(node.occupiedBy ?? [])
  const seen = new Set<string>()
  const conversations = (fil ? [...fil.forYou, ...fil.live, ...fil.waiting, ...fil.recent] : []).filter((item) => {
    if (!holding.has(item.chatId) || seen.has(item.chatId))
      return false

    seen.add(item.chatId)
    return true
  }).sort((a, b) => b.at - a.at)

  return {
    conversations,
    others: Math.max(0, node.occupiedSlots - conversations.length),
    free: freeSlots(node),
  }
}
