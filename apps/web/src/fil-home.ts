import type { ChatQuestion, ChatView } from '../../../packages/contracts/chats'
import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { UsableAgents } from './agent-use'
import type { Fil, FilItem } from './signal'
import { canUseAgent } from './agent-use'
import { ruleAgenda } from './rule-agenda'
import { filViews, isUnread } from './signal'

export interface RecentPair {
  key: string
  agentId: string
  agentName: string
  projectId: string
  projectName: string
}

/** The agent and project people last started work with, newest first, without the pair already chosen. */
export function recentPairs(
  chats: readonly ChatView[],
  usable: UsableAgents,
  agents: readonly { id: string, name: string, access: { projects: readonly string[] | null } }[],
  projects: readonly { id: string, name: string }[],
  chosen: { agentId: string, projectId: string },
  limit = 3,
): RecentPair[] {
  const pairs = new Map<string, RecentPair>()
  const known = new Map(agents.map(agent => [agent.id, agent]))
  const names = new Map(projects.map(project => [project.id, project.name]))
  for (const chat of chats.toSorted((a, b) => b.updatedAt - a.updatedAt)) {
    const agent = known.get(chat.agentId)
    const projectId = chat.projectId ?? ''
    const key = `${chat.agentId}|${projectId}`
    // A delegated or scheduled conversation is an agent's choice, not a habit of the person.
    if (chat.requestedBy || chat.originRule || pairs.has(key) || !agent || !canUseAgent(usable, agent.id))
      continue
    if (projectId && (!names.has(projectId) || (agent.access.projects && !agent.access.projects.includes(projectId))))
      continue
    if (agent.id === chosen.agentId && projectId === chosen.projectId)
      continue

    pairs.set(key, {
      key,
      agentId: agent.id,
      agentName: agent.name,
      projectId,
      projectName: names.get(projectId) ?? '',
    })
    if (pairs.size === limit)
      break
  }

  return [...pairs.values()]
}

export interface ComingUp {
  key: string
  at: number
  title: string
  agent: string
  agentKey: string
  to: string
  rule: boolean
}

/** Waits that end at a known time and the next runs of the rules, soonest first. */
export function comingUp(fil: Fil, rules: HookRuleSummary[], agentName: (id: string) => string, now: number, limit = 5): ComingUp[] {
  const waits = fil.waiting.filter(item => item.kind === 'waiting' && item.wakeAt && item.wakeAt > now).map(item => ({
    key: item.key,
    at: item.wakeAt!,
    title: item.title,
    agent: item.agent,
    agentKey: item.agentKey,
    to: item.to,
    rule: false,
  }))
  const runs = ruleAgenda(rules).upcoming.filter(({ date }) => date.getTime() > now).map(({ rule, date }) => {
    const agentId = rule.startedAgentIds[0] ?? rule.executionAgentId
    return {
      key: `rule:${rule.id}`,
      at: date.getTime(),
      title: rule.name,
      agent: agentName(agentId),
      agentKey: agentId,
      to: `/rules?rule=${encodeURIComponent(rule.id)}`,
      rule: true,
    }
  })
  return [...waits, ...runs].sort((a, b) => a.at - b.at).slice(0, limit)
}

/** What asks for an answer or a decision, as opposed to finished work waiting to be read. */
export const needsAnswer = (fil: Fil): FilItem[] => fil.forYou.filter(item => item.kind !== 'unread')

/** What the Fil's badge counts from any page: what waits for the person, then work not read yet. */
export function filBadge(fil: Fil) {
  // A failure already read stops calling; a question calls until it is answered.
  const needs = needsAnswer(fil).filter(item => item.kind !== 'failed' || isUnread(item))
  const toRead = filViews(fil).unread.filter(item => !needs.includes(item)).length
  const label = [
    needs.length ? `${needs.length} ${needs.length === 1 ? 'needs' : 'need'} you` : '',
    toRead ? `${toRead} to read` : '',
  ]
  return { count: needs.length + toRead, urgent: needs.length > 0, label: label.filter(Boolean).join(' · ') }
}

export interface CardQuestions {
  version: string
  questions: ChatQuestion[]
}

export function questionVersion(item: FilItem) {
  return `${item.readAt ?? item.at}:${item.pendingQuestions}`
}

export function cardQuestion(item: FilItem, saved: CardQuestions | undefined) {
  if (item.kind !== 'question' || saved?.version !== questionVersion(item))
    return null

  const result = quickQuestion(saved.questions)
  // The list and the conversation can arrive in either order.
  return result?.options.length && item.pendingQuestions !== 1 ? null : result
}

/**
 * The one question a card can settle with a single choice. Anything richer opens the conversation,
 * such as choices that come with an explanation: a card never sends an answer it has not shown whole.
 */
export function quickQuestion(questions: readonly ChatQuestion[]) {
  const pending = questions.filter(question => question.status === 'pending')
  const question = pending[0]
  if (!question)
    return null
  const field = question.fields[0]
  const quick = pending.length === 1 && question.fields.length === 1 && !!field && field.mode === 'single' && !field.secret
    && field.options.length > 0 && field.options.length <= 4
    && field.options.every(option => option.id && !option.description) && new Set(field.options.map(option => option.id)).size === field.options.length
  return {
    question,
    title: field?.title ?? '',
    options: quick ? field.options : [],
    fieldId: field?.id ?? '',
  }
}

export interface AgentStatus {
  kind: 'working' | 'question' | 'failed' | 'review' | 'waiting'
  label: string
}

export const agentStatusTones: Record<AgentStatus['kind'], string> = {
  working: 'text-accent',
  question: 'text-answer',
  failed: 'text-danger',
  review: 'text-warning',
  waiting: 'font-normal! text-muted',
}

/** What each agent is up to, the most pressing thing first: a question outranks work in progress. */
export function agentStatuses(fil: Fil) {
  const statuses = new Map<string, AgentStatus>()
  const say = (items: readonly FilItem[], kind: AgentStatus['kind'], label: (count: number, item: FilItem) => string) => {
    const counts = new Map<string, number>()
    for (const item of items)
      counts.set(item.agentKey, (counts.get(item.agentKey) ?? 0) + (kind === 'question' ? item.pendingQuestions ?? 1 : 1))
    for (const [agent, count] of counts) {
      if (!statuses.has(agent))
        statuses.set(agent, { kind, label: label(count, items.find(item => item.agentKey === agent)!) })
    }
  }

  const waiting = needsAnswer(fil)
  const of = (kind: FilItem['kind']) => waiting.filter(item => item.kind === kind)
  say(of('question'), 'question', count => count === 1 ? 'Asks you a question' : `Asks you ${count} questions`)
  say(of('failed'), 'failed', count => count === 1 ? '1 failed task' : `${count} failed tasks`)
  say(waiting.filter(item => item.kind === 'review' || item.kind === 'reconnect'), 'review', () => 'Blocked, needs you')
  say(fil.live, 'working', count => `At work on ${count} ${count === 1 ? 'task' : 'tasks'}`)
  say(fil.waiting.filter(item => item.held), 'waiting', (_, item) => item.subtitle)
  say(fil.waiting.filter(item => item.kind === 'waiting' && !item.held), 'waiting', count => count === 1 ? '1 scheduled task' : `${count} scheduled tasks`)
  return statuses
}
