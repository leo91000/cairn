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
