import type { ChatView } from '../../../packages/contracts/chats'
import type { ExecutionNode } from '../../../packages/contracts/nodes'
import { providers } from '../../../packages/contracts/accounts'
import { freeSlots } from '../../../packages/contracts/nodes'
import { isQuotaWait } from './chat-quota'
import { waitTarget } from './chat-wait'
import { continuesGoal } from './goal'
import { exclusiveSuspensionLabel, isExclusivelySuspended } from './run-status'
import { chatPath } from './workspace-links'

export interface MachineConversation {
  chatId: string
  title: string
  to: string
  agent: string
  agentKey: string
  project: string | null
  /** Why it is not working; empty while it works. */
  state: string
}

export interface MachineWork {
  /** The conversations holding a slot that this person can open, latest first. */
  conversations: MachineConversation[]
  /** Slots held by something this list cannot name: a conversation that is gone, or an installation not updated yet. */
  others: number
  free: number
}

const restingStates: Record<string, string> = {
  idle: 'Not started',
  queued: 'Queued',
  waiting: 'Waiting',
  succeeded: 'Finished',
  failed: 'Failed',
  interrupted: 'Interrupted',
  cancelled: 'Stopped',
}

/** Why a conversation that holds a slot is not working, whatever the Fil shows it for; empty while it works. */
export function slotState(chat: ChatView) {
  if (chat.pendingQuestions)
    return chat.pendingQuestions === 1 ? 'A question to answer' : `${chat.pendingQuestions} questions to answer`
  if (['running', 'queued'].includes(chat.status) && chat.accountRequired)
    return `${providers[chat.accountRequired].label} account needed`
  // Pausing only holds what comes next: how the last turn ended says more.
  if (['failed', 'interrupted', 'cancelled'].includes(chat.status))
    return restingStates[chat.status]!
  if (chat.status === 'succeeded' && chat.outcome?.status === 'blocked' && (chat.unread || !chat.wakeup))
    return `Blocked · ${chat.outcome.reason}`
  if (chat.paused && chat.status !== 'running')
    return 'Paused'
  if (isExclusivelySuspended(chat))
    return exclusiveSuspensionLabel
  if (isQuotaWait(chat))
    return 'Waiting for quota'
  if (chat.status === 'running')
    return ''
  if (chat.status === 'succeeded' && continuesGoal(chat.wakeup))
    return 'Continuing toward the goal'
  if (chat.status === 'succeeded' && chat.wakeup)
    return chat.wakeup.condition ? `Waiting · ${waitTarget(chat.wakeup).short}` : waitTarget(chat.wakeup).short

  return restingStates[chat.status] ?? chat.status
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

/** By name: the server puts the machine that reported last first, which would move the cards at every refresh. */
export function machineOrder(nodes: readonly ExecutionNode[]) {
  return [...nodes].sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }) || a.id.localeCompare(b.id))
}

/** What takes the slots of a machine: its conversations by name, then the rest as a count. */
export function machineWork(node: ExecutionNode, chats: readonly ChatView[]): MachineWork {
  const holding = new Set(node.occupiedBy ?? [])
  const conversations = chats
    .filter(chat => holding.has(chat.id))
    .sort((a, b) => (b.lastActivityAt ?? 0) - (a.lastActivityAt ?? 0))
    .map(chat => ({
      chatId: chat.id,
      title: chat.title || 'New conversation',
      to: chatPath(chat),
      agent: chat.agentName,
      agentKey: chat.agentId,
      project: chat.projectName ?? null,
      state: slotState(chat),
    }))

  return {
    conversations,
    others: Math.max(0, node.occupiedSlots - conversations.length),
    free: freeSlots(node),
  }
}
