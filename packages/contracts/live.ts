import type { Deliverable } from './artifacts'
import type { ChatDetail, ChatView } from './chats'
import type { ChatEvent, ConversationExecution } from './contracts'
import type { LargeTimelineReference } from './generated/typescript/LargeTimelineReference'
import type { TimelineChange } from './generated/typescript/TimelineChange'

export interface LiveState {
  planTurnsEnabled?: boolean
  /** The saved-history revision, which deletion leaves unchanged. */
  historyRevision?: string
  execution: ConversationExecution | null
  chat: ChatDetail | null
  /** This stream owns the sidebar but delivers its first list after the conversation. */
  listPending?: boolean
  /** Active requesting conversation's agent while the list is pending. */
  requesterAgentId?: string
  /** The next batch commits exactly this many rows from preceding list-page events. */
  listCount?: number
  chats?: ChatView[]
  artifacts: Deliverable[]
}
/** Changes applied to the conversation list sent when the stream opens. */
export interface ChatChanges {
  /** New conversations and conversations whose summary changed, in full. */
  upserts: ChatView[]
  /** Conversations that left the list. */
  removed: string[]
  /** Every listed id in order, when the order changed beyond the removals. */
  order?: string[]
}
export interface LiveBatch {
  oldest?: number
  hasOlder?: boolean
  /** Append-only history identity and retention revision for conversation streams. */
  history?: string
  events: ChatEvent[]
  /** Timeline cards: the window's snapshot, or the cards these events changed. */
  entries?: TimelineChange[]
  largeEntries?: LargeTimelineReference[]
  /**
   * On a compact stream the state omits an unchanged list, which these changes update,
   * and its chat omits `execution`, which is the state's own `execution`.
   */
  state?: LiveState
  chatChanges?: ChatChanges
  /** Replaces the loaded history: an invalid cursor, another execution, or a `recent=1` resume past a long backlog. */
  reset: boolean
  more: boolean
}

export type { HistoryPage } from './generated/typescript/HistoryPage'
export type { TimelineChange } from './generated/typescript/TimelineChange'
export type { TimelineEntry } from './generated/typescript/TimelineEntry'
