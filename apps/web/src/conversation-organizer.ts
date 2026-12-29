import type { ConversationGroup } from '../../../packages/contracts/generated/typescript/ConversationGroup'
import type { SearchAnchor } from '../../../packages/contracts/generated/typescript/SearchAnchor'
import type { FilItem } from './signal'
import { isUnread } from './signal'

export type QueueView = 'all' | 'needs' | 'unread' | 'snoozed'
export type QueueSort = 'priority' | 'newest' | 'oldest' | 'title'

// Completed chats keep their project identity after it leaves the catalog.
export function projectChoices(projects: { id: string, name: string }[], items: FilItem[]) {
  const choices = new Map(projects.map(project => [project.id, project.name]))
  for (const item of items) {
    if (item.projectId && !choices.has(item.projectId))
      choices.set(item.projectId, item.project || 'Former project')
  }

  return choices
}

export function filteredConversations(items: FilItem[], projectId: string, agentId: string, group?: ConversationGroup) {
  const members = group && new Set(group.chatIds)
  return items.filter(item => (!projectId || item.projectId === projectId)
    && (!agentId || item.agentKey === agentId)
    && (!members || members.has(item.chatId)))
}

function fold(text: string) {
  return text.toLowerCase().trim().replace(/\s+/gu, ' ')
}

/** Keep title matches available while the server searches older messages. */
export function matchingTitles(items: FilItem[], query: string) {
  const terms = fold(query).split('"').flatMap((part, index) => index % 2 ? part.trim() : part.split(' ')).filter(Boolean)
  if (!terms.length)
    return []
  return items.filter((item) => {
    const title = fold(item.title)
    return terms.every(term => title.includes(term))
  })
}

export function anchorKey(anchor: SearchAnchor) {
  return JSON.stringify([anchor.chatId, anchor.source, anchor.entryId, anchor.revision, anchor.occurrence])
}

const needs = new Set(['question', 'failed', 'review', 'reconnect'])

/**
 * Preserve the order being worked through. A new status is visible immediately and
 * newly eligible conversations join at the end until the user refreshes the order.
 */
export function conversationQueue(items: FilItem[], view: QueueView, sort: QueueSort, previous: string[]) {
  const order = new Map(previous.map((id, i) => [id, i]))
  const priority = (item: FilItem) => needs.has(item.kind) ? 0 : isUnread(item) ? 1 : 2
  return items.filter(item => view === 'all'
    || (view === 'unread' && isUnread(item))
    || (view === 'needs' && needs.has(item.kind))
    || (view === 'snoozed' && item.kind === 'snoozed')).sort((a, b) => {
    const position = (order.get(a.chatId) ?? Infinity) - (order.get(b.chatId) ?? Infinity)
    if (position)
      return position
    if (sort === 'title')
      return a.title.localeCompare(b.title)
    if (sort === 'oldest')
      return a.at - b.at
    if (sort === 'priority') {
      if (view === 'snoozed')
        return (a.wakeAt ?? Infinity) - (b.wakeAt ?? Infinity)
      return priority(a) - priority(b) || b.at - a.at
    }

    return b.at - a.at
  })
}

/** A selection is an observation. Never silently replace it with a new unread turn. */
export function sameObservation(item: FilItem, current?: FilItem) {
  return current?.kind === item.kind && current.readAt === item.readAt && current.snoozeAt === item.snoozeAt
    && current.wakeAt === item.wakeAt && current.snoozeTrigger === item.snoozeTrigger
    && isUnread(current) === isUnread(item)
}
