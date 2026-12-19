import type { InjectionKey } from 'vue'
import type { Chat } from '../../../packages/contracts/chats'

export const decisionChat: InjectionKey<() => Chat | null | undefined> = Symbol('decisionChat')

export const decisionComposer: InjectionKey<() => {
  provider: Chat['provider']
  resumes: boolean
  steers: boolean
}> = Symbol('decisionComposer')

export interface ForkProposal {
  text: string
  current: () => boolean
}

export const decisionSource: InjectionKey<() => number | undefined> = Symbol('decisionSource')
export const decisionFork: InjectionKey<(source: number, draft: ForkProposal) => void> = Symbol('decisionFork')

export function replyDestination(chat: Chat, provider = chat.provider) {
  return [chat.title, chat.agentName, provider].filter(Boolean).join(' · ')
}

export function replyRoute(chat: Chat, resumes = false, steers = false) {
  const wait = chat.wakeup ? 'Sending replaces the scheduled wait. ' : ''
  if (chat.suspendedByExclusive || chat.execution?.suspendedByExclusive || (chat.paused && !resumes))
    return `${wait}Queued until the conversation resumes.`
  if (resumes)
    return `${wait}Sending resumes the conversation.`
  if (chat.wakeup)
    return wait.trim()
  if (chat.execution?.status === 'running' && steers)
    return 'Steers current work when possible, otherwise queues a turn.'
  if (['waiting', 'queued', 'running'].includes(chat.execution?.status ?? ''))
    return 'Queues a follow-up when the agent is available.'
  return 'Sending starts a turn.'
}
