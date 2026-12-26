import type { ComputedRef, InjectionKey } from 'vue'
import type { ChatView } from '../../../packages/contracts/chats'
import type { ActivityArtifact, ActivityEntry, ActivitySubagent } from './activity'
import { teamEntries } from './activity'
import { continuesGoal } from './goal'
import { useLiveChanges } from './live-changes'
import { identityColor } from './signal'
import { loadedSteps } from './subagent-steps'
import { liveElapsed } from './time'

export type SubagentState = ActivitySubagent['state'] | 'loading'

export const subagentLabels: Record<SubagentState, string> = {
  loading: 'Loading',
  running: 'Running',
  done: 'Done',
  failed: 'Failed',
  stopped: 'Stopped',
}

export const subagentPills: Record<SubagentState, string> = {
  loading: 'bg-variant text-muted',
  running: 'bg-soft text-accent',
  done: 'bg-variant text-success',
  failed: 'bg-coral-soft text-coral',
  stopped: 'bg-variant text-muted',
}

export const subagentDots: Record<SubagentState, string> = {
  loading: 'bg-subtle',
  running: 'subagent-pulse bg-accent',
  done: 'bg-success',
  failed: 'bg-coral',
  stopped: 'bg-subtle',
}

const settled: SubagentState[] = ['done', 'failed', 'stopped']

/**
 * The subagents that reported back while shown: their pill or dot pops once as it takes its new
 * colour. Those already finished when shown rest.
 */
export function useSubagentSettling(
  agents: () => ActivityArtifact[],
  state: (agent: ActivityArtifact) => SubagentState,
  shown?: () => boolean,
) {
  return useLiveChanges(
    () => agents().map(agent => [agent.id, state(agent)] as const),
    (before, after) => before === 'running' && settled.includes(after),
    shown,
  )
}

/** Opens a subagent's full activity beside the conversation, when the page offers it. */
export const openSubagentKey: InjectionKey<(id: string, opener?: HTMLElement) => void> = Symbol('open-subagent')

/** A missing row is only evidence of deletion once the full list arrives. */
type DelegatedChats = ReadonlyMap<string, ChatView> & { pending?: boolean }

export const delegatedChatsKey: InjectionKey<ComputedRef<DelegatedChats>> = Symbol('delegated-chats')

export function indexDelegatedChats(chats: ChatView[], pending: boolean): DelegatedChats {
  return Object.assign(new Map(chats.map(chat => [chat.id, chat])), { pending })
}

/** A delegated task, as its conversation shows it now. A missing conversation was deleted. */
function delegatedState(chat: ChatView | undefined): SubagentState {
  if (!chat || (chat.lifecycle && chat.lifecycle !== 'active'))
    return 'stopped'
  if (chat.status === 'failed' || chat.status === 'interrupted')
    return 'failed'
  if (chat.paused || chat.status === 'cancelled')
    return 'stopped'
  if (chat.pendingQuestions > 0 || chat.status === 'running' || chat.status === 'queued' || chat.wakeup)
    return 'running'
  return chat.status === 'idle' ? 'stopped' : 'done'
}

function delegatedSummary(chat: ChatView | undefined) {
  if (!chat || (chat.lifecycle && chat.lifecycle !== 'active'))
    return 'Conversation deleted'
  const state = delegatedState(chat)
  if (state === 'running' && chat.pendingQuestions > 0)
    return chat.pendingQuestions > 1 ? `${chat.pendingQuestions} questions need an answer` : 'Asks a question'
  if (state === 'running')
    return chat.status === 'queued' || chat.status === 'idle' ? 'Waiting for a runner' : chat.wakeup && !continuesGoal(chat.wakeup) ? 'Waiting' : 'Working'
  if (state === 'failed')
    return 'Failed'
  if (state === 'stopped')
    return 'Stopped'
  return chat.preview || 'Reported back'
}

// A subagent still marked as working once the run has ended will not report anymore.
export function subagentState(agent: ActivityArtifact, active: boolean, chats?: DelegatedChats): SubagentState {
  const delegation = agent.subagent?.delegation
  if (delegation) {
    const chat = chats?.get(delegation.chatId)
    return !chat && chats?.pending ? 'loading' : delegatedState(chat)
  }

  const state = agent.subagent?.state ?? 'running'
  return state === 'running' && !active ? 'stopped' : state
}

export function subagentInitials(name: string) {
  const words = name.split(/\s+/).filter(word => /\w/.test(word))
  const letters = words.length > 1 ? words[0]![0]! + words[1]![0]! : name.replace(/\W/g, '').slice(0, 2)
  return letters.toUpperCase() || '·'
}

/** The same colour for a subagent in the conversation, the team bar and the panel. */
export const subagentColor = (agent: ActivityArtifact) => identityColor(agent.id)

function firstLine(value: string) {
  return value.split('\n').map(line => line.replace(/^[#>*\s-]+/, '').trim()).find(Boolean) ?? ''
}

/** What the subagent does now, or what it reported. */
export function subagentSummary(agent: ActivityArtifact, active: boolean, chats?: DelegatedChats) {
  const subagent = agent.subagent!
  if (subagent.delegation) {
    const chat = chats?.get(subagent.delegation.chatId)
    return !chat && chats?.pending ? 'Checking conversation status…' : delegatedSummary(chat)
  }

  const state = subagentState(agent, active)
  if (state === 'running') {
    // The conversation delivers each subagent's latest step; steps read since may be newer.
    const latest = [subagent.latestStep, ...loadedSteps(agent)?.steps.slice(-1) ?? []]
      .filter(step => !!step && step.kind !== 'notice')
      .sort((a, b) => b!.time - a!.time)[0]
    const step = latest && [latest.title, latest.command || latest.subtitle].filter(Boolean).join(' · ')
    return subagent.activity || step || 'Starting…'
  }

  const report = firstLine(subagent.result) || firstLine(subagent.message)
  if (state === 'failed')
    return report || 'Failed without a report'
  if (state === 'stopped')
    return report || 'Stopped before reporting back'
  return report || 'Finished'
}

export function subagentElapsed(agent: ActivityArtifact, active: boolean, now: number) {
  // A delegated task's time is its conversation's.
  if (agent.subagent?.delegation)
    return ''
  if (subagentState(agent, active) === 'running')
    return liveElapsed(agent.time, now)
  // liveElapsed formats any span; anchor this one at an arbitrary positive start.
  return agent.durationMs === undefined ? '' : liveElapsed(1, 1 + agent.durationMs)
}

export function subagentDetails(subagent: ActivitySubagent) {
  return [
    subagent.model,
    subagent.toolUses === undefined ? '' : subagent.toolUses === 1 ? '1 tool use' : `${subagent.toolUses.toLocaleString()} tool uses`,
    subagent.tokens === undefined ? '' : `${subagent.tokens.toLocaleString()} tokens`,
  ].filter(Boolean).join(' · ')
}

/**
 * Teams include nested delegations so every visible subagent can open its own panel. A
 * subagent's own subagents are among its steps, known once a reader opened it.
 */
export function subagentTeams(entries: { kind: string }[]): ActivityArtifact[][] {
  const teams: ActivityArtifact[][] = []
  for (const entry of entries) {
    if (entry.kind !== 'team')
      continue
    const agents = (entry as Extract<ActivityEntry, { kind: 'team' }>).agents
    teams.push(agents)
    for (const agent of agents) {
      const steps = teamEntries([{ kind: 'group', id: agent.id, artifacts: loadedSteps(agent)?.steps ?? [] }])
      teams.push(...subagentTeams(steps))
    }
  }

  return teams
}

/** Current-request agents and any earlier children still working in the same execution. */
export function currentSubagents(entries: { kind: string }[]): ActivityArtifact[] {
  const start = entries.findLastIndex(entry => entry.kind === 'message' && (entry as Extract<ActivityEntry, { kind: 'message' }>).role === 'user')
  const current = new Set(subagentTeams(entries.slice(start + 1)).flat().map(agent => agent.id))
  // A delegated task reports through its own conversation: earlier ones stay with their request.
  return subagentTeams(entries).flat().filter(agent => current.has(agent.id) || (agent.subagent?.state === 'running' && !agent.subagent.delegation))
}

/** One button works only when the activity tabs can reach every member. */
export function canGroupSubagents(agents: ActivityArtifact[], teams: ActivityArtifact[][]) {
  if (agents.length <= 1)
    return true
  if (agents.some(agent => agent.subagent?.delegation))
    return false

  const team = teams.find(members => members.some(agent => agent.id === agents[0]!.id))
  const ids = new Set(team?.map(agent => agent.id))
  return agents.every(agent => ids.has(agent.id))
}

/** The bar replaces the explicit background wait only if it represents every awaited task. */
export function waitingForSubagents(taskIds: string[], agents: ActivityArtifact[]) {
  return taskIds.length > 0 && taskIds.every(id => id.length > 0 && agents.some(agent => agent.subagent?.taskId === id))
}
