import type { ChatWakeup, WaitCondition, WaitObservation } from '../../../packages/contracts/chats'
import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { TimelineEntry } from '../../../packages/contracts/live'
import type { AgentPlan, PlanChange, PlanProgress } from './agent-plan'
import type { CompactionEntry } from './context-usage'
import { describeCommand, expectedCommandOutcome } from './activity-command'
import {
  continuesPlan,
  planChange,
  planProgress,
  planSteps,
  samePlan,
} from './agent-plan'
import { compactionEnd } from './context-usage'
import { continuesGoal } from './goal'
import { noticeArtifact } from './notices'
import { questionAnswerText } from './question-answer'

/** The event standing for a run of finished calls in an opening window or an older page. */
export const FOLDED_ACTIVITY = 'activity.folded'

export interface ActivityCode {
  label: string
  code: string
  language: string
}
/**
 * A subagent the agent delegated work to. Its steps are not part of the conversation's
 * history: they load when the reader opens it (see `subagent-steps.ts`).
 */
export interface ActivitySubagent {
  taskId?: string
  /** Its conversation, its item ID and the IDs it replaced, under which its steps are read. */
  chatId?: string
  itemIds?: string[]
  type: string
  prompt: string
  /** Its final report, once it finished. */
  result: string
  /** Its latest message while it works. */
  message: string
  /** What Claude Code says it is doing. */
  activity: string
  model: string
  background: boolean
  /** The agent resumed it after it reported back; it keeps its identity and steps. */
  resumed?: boolean
  state: 'running' | 'done' | 'failed' | 'stopped'
  tokens?: number
  toolUses?: number
  /** The step it took last, as the conversation delivers it: steps load when it is opened. */
  latestStep?: ActivityArtifact
  /** A task Cairn delegated to another conversation, followed through that conversation. */
  delegation?: { chatId: string, agentName: string, provider: string }
}
/** A run of finished calls the server folded into one event, read again when opened. */
export interface FoldedActivity {
  chatId: string
  /** The folded event's ID, which is also the last call's. */
  eventId: number
  /** Where its calls started, and its first finished call: opening it reads only its own. */
  from: number
  first: number
  to: number
  count: number
  kinds: Record<string, number>
}
/** The event whose summary a call shows; opening the call reads it whole. */
export interface ActivityDetail {
  chatId: string
  eventId: number
  type: string
  createdAt: number
}
export interface ActivityArtifact {
  kind: 'command' | 'read' | 'browse' | 'output' | 'files' | 'search' | 'tool' | 'plan' | 'thinking' | 'notice' | 'subagent' | 'folded'
  id: string
  /** Persisted events folded into this activity, independent of loaded turn boundaries. */
  sourceIds?: string[]
  /** Latest persisted snapshot, independent of the call's display position. */
  eventId?: number
  time: number
  title: string
  subtitle: string
  status: 'running' | 'done' | 'error' | 'info'
  blocks: ActivityCode[]
  /** A summarized change says how many lines it adds and removes; its diff loads when opened. */
  files: {
    path: string
    kind: string
    added?: number
    removed?: number
  }[]
  tasks: { text: string, completed: boolean }[]
  raw: string
  command?: string
  cwd?: string
  exitCode?: number
  durationMs?: number
  statusLabel?: string
  attention?: boolean
  /** Process output must be displayed as written, without interpreting embedded data. */
  verbatim?: boolean
  subagent?: ActivitySubagent
  /** The summary left details out: its blocks come from this event, read when opened. */
  detail?: ActivityDetail
  /** A process's last line of output, and the size of all of it, while its details are not read. */
  outputTail?: string
  outputBytes?: number
  folded?: FoldedActivity
}
export type ActivityEntry
  = | {
    kind: 'message'
    role?: 'user'
    id: string
    time: number
    text: string
    /** The person's message this card delivered. */
    messageId?: string
    delivery?: string
    receivedBy?: string
    /** The model provider that wrote this reply, when the engine chose among several. */
    via?: string
    /** Native reply identity and persisted event range for side questions. */
    itemId?: string
    replyEventIds?: number[]
    attachments?: import('../../../packages/contracts/chats').ChatAttachment[]
    /** A user request for a plan turn, which explores without changing anything. */
    plan?: boolean
    /** The agent is still writing this reply. */
    streaming?: boolean
  }
  /** The approach a plan turn proposed; the user decides whether to implement it. */
  | {
    kind: 'proposal'
    id: string
    time: number
    text: string
    /** Only a completed proposal can be approved. */
    sourceId?: string
  }
  | { kind: 'group', id: string, artifacts: ActivityArtifact[] }
  | { kind: 'team', id: string, agents: ActivityArtifact[] }
  | { kind: 'notice', id: string, artifact: ActivityArtifact }
  /** The agent's plan, kept up to date by its later updates. */
  | { kind: 'plan', id: string, plan: AgentPlan }
  /** Where an update changed the plan, with its progress afterwards. */
  | {
    kind: 'plan-update'
    id: string
    planId: string
    time: number
    change: PlanChange
    progress: PlanProgress
  }
  | {
    kind: 'wait'
    id: string
    time: number
    wait: ActivityWait
  }
  /** The coding agent compacted its context; the history above stays as it was. */
  | CompactionEntry
  | { kind: 'expiration', id: string, time: number | null }
  /** Cairn expanded or warned about the conversation's runtime disk allowance. */
  | DiskNoticeEntry
  /** Cairn started another turn because the goal was not complete. */
  | { kind: 'goal', id: string, time: number }

export type DiskNoticeReason = 'granted' | 'task-limit' | 'waiting-conversation' | 'shared-capacity' | 'checking'

export interface DiskNoticeEntry {
  kind: 'disk'
  id: string
  time: number
  reason: DiskNoticeReason
  usedBytes?: number
  allowanceBytes?: number
}

function diskNoticeReason(payload: Record<string, unknown>, message: string): DiskNoticeReason {
  const reason = payload.reason
  if (
    reason === 'granted'
    || reason === 'task-limit'
    || reason === 'waiting-conversation'
    || reason === 'shared-capacity'
    || reason === 'checking'
  ) {
    return reason
  }

  if (message.includes('granted additional shared capacity'))
    return 'granted'
  if (message.includes('automatic growth limit'))
    return 'task-limit'
  if (message.includes('reserved for a conversation waiting to start'))
    return 'waiting-conversation'
  if (message.includes('protects currently granted disk allowances'))
    return 'shared-capacity'
  return 'checking'
}

function diskNoticeEntry(event: ChatEvent): { entry: DiskNoticeEntry, dedupeKey: string } | null {
  const payload = record(event.payload)
  if (event.type !== 'status' || payload.type !== 'runtime.disk_notice')
    return null
  const capacity = record(payload.capacity)
  const workspaceBytes = typeof capacity.workspaceBytes === 'number' ? capacity.workspaceBytes : undefined
  const temporaryBytes = typeof capacity.temporaryBytes === 'number' ? capacity.temporaryBytes : undefined
  const usedBytes = workspaceBytes != null || temporaryBytes != null
    ? (workspaceBytes ?? 0) + (temporaryBytes ?? 0)
    : undefined
  const allowanceBytes = typeof capacity.allowanceBytes === 'number' && capacity.allowanceBytes > 0
    ? capacity.allowanceBytes
    : undefined
  const capturedAt = typeof capacity.capturedAt === 'number' ? capacity.capturedAt : event.createdAt
  const reason = diskNoticeReason(payload, event.text)
  return {
    entry: {
      kind: 'disk',
      id: `disk:${event.chatId}:${event.id}`,
      time: capturedAt,
      reason,
      ...(usedBytes !== undefined ? { usedBytes } : {}),
      ...(allowanceBytes !== undefined ? { allowanceBytes } : {}),
    },
    dedupeKey: `${reason}:${allowanceBytes ?? ''}:${capturedAt}`,
  }
}

/**
 * A fork can expire before its first run, leaving only the chat timestamp.
 * Keep that boundary after resumption, once its part of the history is loaded.
 */
export function withChatExpiration(entries: ActivityEntry[], expired: boolean, at: number | null, more: boolean): ActivityEntry[] {
  if (!expired && at == null)
    return entries
  if (entries.some(entry => entry.kind === 'expiration' && (at == null || entry.time === at)))
    return entries

  const divider: ActivityEntry = { kind: 'expiration', id: `expiration:${at}`, time: at }
  if (expired || at == null)
    return [...entries, divider]

  let inWindow = !more
  for (const [index, entry] of entries.entries()) {
    const time = entry.kind === 'notice' ? entry.artifact.time : entry.kind === 'message' ? entry.time : null
    if (time == null)
      continue
    if (time > at)
      return inWindow ? entries.toSpliced(index, 0, divider) : entries
    inWindow = true
  }

  // Pending sends follow this history until the agent acknowledges them.
  return inWindow ? [...entries, divider] : entries
}

/** A durable wait the agent scheduled with `sleep` or `wait_for`, then how it ended. */
export interface ActivityWait {
  /** Absent when the condition had already completed and the agent never waited. */
  wakeup: ChatWakeup | null
  /** What Cairn observed once the condition completed or the deadline passed. */
  observation?: WaitObservation | Record<string, unknown> | null
  /** When the conversation resumed. */
  resumedAt?: number
  /** A message from the user or a failed turn cancelled it, or another wait replaced it. */
  ended?: 'cancelled' | 'replaced'
  /** The agent's reason, for a result that was already available: no wakeup carries it. */
  reason?: string
}

// Where a scheduled wait's card is placed: its turn ended, or a message or another wait event came.
// The engine's turn.started can arrive after wait registration, before the final replies.
const waitBoundaries = new Set(['turn.completed', 'turn.failed', 'chat.user', 'chat.sleep', 'chat.wait', 'chat.wait_ready', 'chat.wakeup', 'run.wait', 'run.wait_ready', 'run.wakeup'])
const terminalStatuses = new Set(['succeeded', 'failed', 'cancelled', 'interrupted'])

// Codex and Antigravity name the workspace server; Claude and OpenCode prefix the tool with it.
const workspaceWaitTool = /^(?:mcp__)?cairn_workspace(?:__|_|\.)(?:sleep|wait_for)$/

const workspaceDelegateTool = /^(?:mcp__)?cairn_workspace(?:__|_|\.)delegate_task$/

/** Its result shows as the delegated task Cairn records, rather than as a tool call. */
function isDelegateTool(item: Record<string, unknown>) {
  const tool = text(item.tool)
  return workspaceDelegateTool.test(tool) || (text(item.server) === 'cairn_workspace' && tool === 'delegate_task')
}

function isWaitTool(item: Record<string, unknown>) {
  const tool = text(item.tool)
  return workspaceWaitTool.test(tool) || (text(item.server) === 'cairn_workspace' && ['sleep', 'wait_for'].includes(tool))
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
}

function text(value: unknown) {
  return typeof value === 'string' ? value : ''
}

function pretty(value: unknown) {
  return typeof value === 'string' ? value : JSON.stringify(value, null, 2) ?? ''
}

/** A wait or delegation has its own card. Only its failure is a tool step. */
export function hiddenWorkspaceCall(event: ChatEvent, item: Record<string, unknown>, status?: ActivityArtifact['status']) {
  return item.type === 'mcp_tool_call' && (isDelegateTool(item) || isWaitTool(item))
    && (status ?? describeItem(event).status) !== 'error'
}

function activityPayload(event: ChatEvent) {
  return event.payload ?? {}
}

function orderedJson(value: unknown) {
  return JSON.stringify(value, (_key, item: unknown) => {
    if (item === null || typeof item !== 'object' || Array.isArray(item))
      return item
    const fields = record(item)
    return Object.fromEntries(Object.keys(fields).sort().map(key => [key, fields[key]]))
  })
}

/** Whether a reason repeats one already given; a run's recorded error may be truncated. */
export function sameReason(given: string, reason: string) {
  return given === reason || (!!reason && given.startsWith(reason))
}

function readable(value: string) {
  return value.replaceAll(/[._]/g, ' ').replace(/^./, letter => letter.toUpperCase())
}

const subagentStates: Record<string, ActivitySubagent['state']> = {
  completed: 'done',
  failed: 'failed',
  stopped: 'stopped',
}
// Codex's other subagent tools; spawning, waiting and listing are folded into the subagents.
const collaborationTitles: Record<string, string> = {
  sendInput: 'Sent instructions to a subagent',
  sendMessage: 'Messaged a subagent',
  followupTask: 'Gave a subagent a follow-up task',
  resumeAgent: 'Resumed a subagent',
  interruptAgent: 'Interrupted a subagent',
  closeAgent: 'Closed a subagent',
}

/**
 * What one event of an item shows: its kind, title, status and detail blocks. A summary
 * builds what a collapsed row needs; the event read whole when the row opens builds its blocks.
 */
function describeItem(event: ChatEvent, previous?: ActivitySubagent): ActivityArtifact {
  const data = activityPayload(event)
  const item = record(data.item)
  const type = text(item.type)
  const status = text(item.status)
  const failed = status === 'failed' || event.type.includes('failed') || (typeof item.exit_code === 'number' && item.exit_code !== 0)
  const running = !failed && (status === 'in_progress' || event.type.endsWith('.started')) && event.type.startsWith('item.')
  const artifact: ActivityArtifact = {
    id: `event:${event.id}`,
    sourceIds: [`${event.chatId}:${event.id}`],
    time: event.createdAt,
    kind: 'notice',
    title: 'Worker update',
    subtitle: '',
    status: failed ? 'error' : running ? 'running' : 'done',
    blocks: [],
    files: [],
    tasks: [],
    raw: Object.keys(data).length ? pretty(data) : event.text,
    attention: failed,
    ...(item.detail_omitted === true
      ? {
          detail: {
            chatId: event.chatId,
            eventId: event.id,
            type: event.type,
            createdAt: event.createdAt,
          },
        }
      : {}),
  }
  const block = (label: string, value: unknown, language = 'plaintext') => {
    if (value !== undefined && value !== null && value !== '')
      artifact.blocks.push({ label, code: pretty(value), language })
  }

  if (type === 'command_execution') {
    const command = describeCommand(text(item.command))
    artifact.kind = command.kind
    artifact.title = command.title
    artifact.subtitle = command.subtitle
    artifact.command = command.command
    artifact.cwd = text(item.cwd) || text(item.working_directory)
    artifact.files = command.paths.map(path => ({ path, kind: 'read' }))
    block('Command', command.command, 'bash')
    block(command.kind === 'read' ? 'File content' : command.kind === 'search' ? 'Matches' : command.kind === 'browse' ? 'Files found' : 'Output', item.aggregated_output, command.language)
    if (text(item.output_tail))
      artifact.outputTail = text(item.output_tail)
    if (typeof item.output_bytes === 'number')
      artifact.outputBytes = item.output_bytes
    if (typeof item.exit_code === 'number')
      artifact.exitCode = item.exit_code
    const outcome = expectedCommandOutcome(text(item.command), artifact.exitCode)
    if (outcome && !item.error && event.type === 'item.completed') {
      artifact.status = 'info'
      artifact.statusLabel = outcome
    }
  }
  else if (type === 'file_change') {
    artifact.kind = 'files'
    artifact.title = 'File changes'
    for (const change of Array.isArray(item.changes) ? item.changes : []) {
      const file = record(change)
      const counts = typeof file.added === 'number' && typeof file.removed === 'number' ? { added: file.added, removed: file.removed } : {}
      artifact.files.push({ path: text(file.path), kind: text(file.kind) || 'update', ...counts })
      block(text(file.path) || 'Changes', file.diff ?? file.patch, 'diff')
    }

    artifact.subtitle = artifact.files.map(file => file.path).join(' · ')
  }
  else if (type === 'mcp_tool_call' || type === 'web_search') {
    artifact.kind = type === 'web_search' ? 'search' : 'tool'
    artifact.title = type === 'web_search' ? 'Searched the web' : readable(text(item.tool) || 'Tool call')
    artifact.subtitle = text(item.query) || text(record(item.action).query) || text(item.server)
    block('Arguments', item.arguments, 'json')
    const result = record(item.result)
    for (const content of Array.isArray(result.content) ? result.content : []) {
      const part = record(content)
      block('Result', part.text)
    }

    if (!artifact.blocks.some(entry => entry.label === 'Result'))
      block('Result', item.result, 'json')
    block('Error', item.error, 'json')
    if (item.error || result.isError)
      artifact.status = 'error'
  }
  else if (type === 'todo_list') {
    artifact.kind = 'plan'
    artifact.title = 'Updated the plan'
    artifact.tasks = planSteps(item).map(step => ({ text: step.text, completed: step.state === 'done' }))
    artifact.subtitle = `${artifact.tasks.filter(task => task.completed).length} of ${artifact.tasks.length} complete`
  }
  else if (type === 'reasoning') {
    artifact.kind = 'thinking'
    artifact.title = 'Thinking'
    block('Reasoning summary', item.text)
  }
  else if (type === 'subagent') {
    const state = subagentStates[status] ?? 'running'
    artifact.kind = 'subagent'
    artifact.title = text(item.name) || 'Subagent'
    artifact.subtitle = text(item.agent_type) || previous?.type || ''
    artifact.status = state === 'failed' ? 'error' : state === 'running' ? 'running' : 'done'
    if (state === 'stopped')
      artifact.statusLabel = 'Stopped'
    if (typeof item.duration_ms === 'number')
      artifact.durationMs = item.duration_ms
    artifact.subagent = {
      taskId: text(item.task_id) || previous?.taskId,
      type: artifact.subtitle,
      prompt: text(item.prompt) || previous?.prompt || '',
      result: typeof item.result === 'string' ? item.result : previous?.result || '',
      message: state === 'running' && previous?.state !== 'running' ? '' : previous?.message ?? '',
      activity: text(item.activity),
      model: text(item.model) || previous?.model || '',
      background: item.background === true,
      resumed: item.resumed === true || previous?.resumed === true,
      state,
      tokens: typeof item.tokens === 'number' ? item.tokens : undefined,
      toolUses: typeof item.tool_uses === 'number' ? item.tool_uses : undefined,
      latestStep: previous?.latestStep,
    }
    block('Prompt', item.prompt)
    block('Report', item.result)
  }
  else if (type === 'collab_tool_call') {
    artifact.kind = 'tool'
    artifact.title = collaborationTitles[text(item.tool)] ?? 'Worked with a subagent'
    artifact.subtitle = text(item.prompt).split('\n')[0] ?? ''
    block('Prompt', item.prompt)
  }
  else if (type === 'proposed_plan') {
    // A child proposal is its activity, never the conversation's approval target.
    artifact.kind = 'tool'
    artifact.title = 'Subagent proposed plan'
    block('Plan', item.text, 'markdown')
  }
  else if (type === 'subagent_message') {
    // Its subagent is outside the loaded history.
    artifact.kind = 'tool'
    artifact.title = 'Subagent message'
    block('Message', item.text)
  }
  else {
    const labels: Record<string, string> = {
      'output': 'Worker output',
      'item.started': 'Tool activity',
      'item.completed': 'Work completed',
    }
    artifact.title = type ? readable(type) : labels[event.type] || readable(event.type)
    const message = text(item.message) || text(data.message) || text(record(data.error).message)
    if (message)
      block('Details', message)
    else
      block('Output', event.text, Object.keys(data).length ? 'json' : 'plaintext')
  }

  return artifact
}

/** A call with the details its summary left out, from its latest event read whole. */
export function withDetails(artifact: ActivityArtifact, event: ChatEvent): ActivityArtifact {
  const full = describeItem(event, artifact.subagent)
  const subagent = artifact.subagent && full.subagent
    ? {
        ...artifact.subagent,
        prompt: full.subagent.prompt || artifact.subagent.prompt,
        result: full.subagent.result || artifact.subagent.result,
      }
    : artifact.subagent
  return {
    ...artifact,
    blocks: full.blocks,
    files: full.files.length ? full.files : artifact.files,
    raw: full.raw,
    ...(subagent ? { subagent } : {}),
  }
}

/**
 * A subagent's steps, as the activity endpoint returns them, built like the conversation's
 * own activity. Its messages are not steps: the conversation shows its latest one.
 */
export function stepArtifacts(events: ChatEvent[]): ActivityArtifact[] {
  const steps = events.filter(event => record(activityPayload(event).item).type !== 'subagent_message')
  return activityEntries(steps, false, new ActivityGroups(), undefined, [], true).flatMap(entry => entry.kind === 'group'
    ? entry.artifacts
    : entry.kind === 'team'
      ? entry.agents
      : entry.kind === 'notice' ? [entry.artifact] : [])
}

const foldedNouns: Record<string, [string, string]> = {
  command_execution: ['command', 'commands'],
  file_change: ['file change', 'file changes'],
  mcp_tool_call: ['tool call', 'tool calls'],
  web_search: ['web search', 'web searches'],
  reasoning: ['thought', 'thoughts'],
  collab_tool_call: ['subagent call', 'subagent calls'],
}

/** "3 commands · 1 file change", most frequent first. */
export function foldedKinds(kinds: Record<string, number>) {
  return Object.entries(kinds)
    .filter(([, count]) => count > 0)
    .sort(([, a], [, b]) => b - a)
    .map(([kind, count]) => {
      const [one, many] = foldedNouns[kind] ?? [readable(kind).toLowerCase(), `${readable(kind).toLowerCase()}s`]
      return `${count.toLocaleString()} ${count === 1 ? one : many}`
    })
    .join(' · ')
}

/** Approval identity is distinct from the row anchored for reading. */
export function proposedPlanApproval(events: ChatEvent[], cards: TimelineEntry[] = []): string | undefined {
  let latest: ChatEvent | undefined
  let lastRequest: ChatEvent | undefined
  for (const event of events) {
    if (event.type === 'chat.user' && (!lastRequest || event.id > lastRequest.id)) {
      lastRequest = event
    }

    if (!['item.started', 'item.updated', 'item.completed'].includes(event.type)) {
      continue
    }

    const item = record(record(event.payload).item)
    if (item.type === 'proposed_plan' && !text(item.parent_id) && (!latest || event.id > latest.id)) {
      latest = event
    }
  }

  const requestCard = cards.filter(card => card.content.kind === 'userMessage').sort((a, b) => b.source - a.source)[0]
  const requestSource = Math.max(lastRequest?.id ?? -1, requestCard?.source ?? -1)
  const requestId = requestCard?.source === requestSource && requestCard.content.kind === 'userMessage'
    ? requestCard.content.messageId
    : record(lastRequest?.payload).messageId

  if (!latest || latest.type !== 'item.completed' || latest.id <= requestSource)
    return undefined

  const item = record(record(latest.payload).item)
  if (!text(item.text).trim())
    return undefined

  const authoredRequest = text(item.request_id)
  if (!authoredRequest || (requestSource >= 0 && authoredRequest !== requestId))
    return undefined

  return `${latest.chatId}:${latest.id}`
}

/**
 * Keep tool updates in their original position and fold actions between messages. Timeline
 * cards (messages, the run cycle, errors and retries) arrive interpreted by the server; they
 * take their place among the activity, and the events they present only mark boundaries.
 */
export function activityEntries(events: ChatEvent[], chat = false, groups = new ActivityGroups(), pendingWakeup?: ChatWakeup | null, cards: TimelineEntry[] = [], steps = false): ActivityEntry[] {
  const entries: ActivityEntry[] = []
  const artifacts = new Map<string, ActivityArtifact>()
  const unfinished = new Map<string, Set<ActivityArtifact>>()
  const proposals = new Map<string, Extract<ActivityEntry, { kind: 'proposal' }>>()
  const proposalsByTurnItem = new Map<string, Extract<ActivityEntry, { kind: 'proposal' }>>()
  const proposalRequests = new Map<Extract<ActivityEntry, { kind: 'proposal' }>, string>()
  // By the agent's own item ID: a subagent's steps can arrive after the turn that started it.
  const subagents = new Map<string, ActivityArtifact>()
  const aliases = new Map<string, string>()
  for (const event of events) {
    const item = record(activityPayload(event).item)
    if (item.type === 'subagent' && text(item.replaces_id))
      aliases.set(`${event.chatId}:${text(item.replaces_id)}`, text(item.id))
  }

  const agentKey = (event: ChatEvent, id: string) => `${event.chatId}:${aliases.get(`${event.chatId}:${id}`) ?? id}`
  let turn = 0
  // The plan its updates change, until the agent finishes it or writes another one.
  let plan: Extract<ActivityEntry, { kind: 'plan' }> | undefined
  // The wait still pending, by its wakeup ID, so that its result and resumption complete it.
  const waits = new Map<string, ActivityWait>()
  let openWait: ActivityWait | undefined
  // A scheduled wait only starts once its turn ends: its card follows what the agent did after
  // the call, and is placed when the turn ends, another wait or a message comes, or the
  // history does.
  let scheduled: Extract<ActivityEntry, { kind: 'wait' }> | undefined
  const placeScheduled = () => {
    if (scheduled)
      entries.push(scheduled)
    scheduled = undefined
  }

  const sources = new Map(events.map(event => [event.id, event]))
  let nextCard = 0
  const placeCards = (before: number) => {
    for (; nextCard < cards.length && cards[nextCard]!.position < before; nextCard++) {
      const card = cards[nextCard]!
      const content = card.content
      if (content.kind === 'userMessage') {
        entries.push({
          kind: 'message',
          role: 'user',
          id: card.id,
          time: content.sentAt,
          text: questionAnswerText(content.text, content.questionId),
          attachments: content.attachments,
          ...(content.plan === true ? { plan: true } : {}),
          ...(content.receivedBy ? { receivedBy: content.receivedBy } : {}),
          ...(content.messageId ? { messageId: content.messageId } : {}),
        })
        continue
      }

      if (content.kind === 'agentMessage') {
        // A reply repeating a failure the conversation reports stays in the run log.
        if (!chat || !content.echo) {
          entries.push({
            kind: 'message',
            id: card.id,
            time: card.createdAt,
            text: content.text,
            itemId: content.itemId,
            replyEventIds: [card.position, card.source],
            ...(content.via ? { via: content.via } : {}),
            ...(content.state === 'running' ? { streaming: true } : {}),
          })
        }

        continue
      }

      const artifact = noticeArtifact(card, content.notice, sources.get(card.source))
      const last = entries.at(-1)
      if (last?.kind === 'group')
        last.artifacts.push(artifact)
      else
        entries.push({ kind: 'group', id: `group:${artifact.id}`, artifacts: [artifact] })
    }
  }

  // By run and item: a compaction's start and end update one divider.
  const compactions = new Map<string, CompactionEntry>()
  // A live interruption and the subsequent cleanup report the same expiration.
  const expirations = new Set<number>()
  let lastDiskNoticeKey: string | undefined
  for (const [eventIndex, stored] of events.entries()) {
    const event = stored
    placeCards(event.id)
    // Providers may omit turn.started, but a completed/failed turn still separates item IDs.
    // Timeline cards replace rendering, not the boundary used to identify items.
    // As in live/wire.rs, attempts may reuse tool IDs without a turn.started.
    const attempt = event.type === 'status' && event.payload?.attempt === true
    if (attempt || ['turn.started', 'turn.completed', 'turn.failed'].includes(event.type))
      turn++
    // A compaction still running when its turn or run ends did not complete.
    const end = compactionEnd(event)
    if (end) {
      for (const [key, compaction] of compactions) {
        if (compaction.state === 'running' && key.startsWith(`${event.chatId}:`))
          compaction.state = end
      }
    }

    const expiredAt = event.payload?.environmentExpiredAt
    if (chat && event.type === 'status' && typeof expiredAt === 'number') {
      if (!expirations.has(expiredAt)) {
        expirations.add(expiredAt)
        entries.push({ kind: 'expiration', id: `expiration:${expiredAt}`, time: expiredAt })
      }

      continue
    }

    const disk = chat ? diskNoticeEntry(event) : null
    if (disk) {
      if (disk.dedupeKey !== lastDiskNoticeKey) {
        lastDiskNoticeKey = disk.dedupeKey
        entries.push(disk.entry)
      }

      continue
    }

    // Context usage is a measurement the conversation header shows, not an activity.
    if (event.type === 'artifact' || event.type === 'context.usage')
      continue
    // A finished run of calls the server folded: one row until the reader opens it.
    if (event.type === FOLDED_ACTIVITY) {
      const artifact = groups.folded(event)
      const last = entries.at(-1)
      if (last?.kind === 'group')
        last.artifacts.push(artifact)
      else
        entries.push({ kind: 'group', id: `group:${artifact.id}`, artifacts: [artifact] })
      continue
    }

    // A delegated task works like a subagent, in a conversation of its own.
    if (event.type === 'chat.delegated') {
      const data = record(event.payload)
      const chatId = text(data.chatId)
      const id = `delegated:${chatId}`
      if (!chatId || artifacts.has(id))
        continue
      const agentName = text(data.agentName)
      const artifact: ActivityArtifact = {
        id,
        sourceIds: [`${event.chatId}:${event.id}`],
        time: event.createdAt,
        kind: 'subagent',
        title: text(data.title) || event.text || 'Delegated task',
        subtitle: agentName,
        status: 'running',
        blocks: [],
        files: [],
        tasks: [],
        raw: pretty(data),
        subagent: {
          type: agentName,
          prompt: text(data.task),
          result: '',
          message: '',
          activity: '',
          model: text(data.model),
          background: true,
          state: 'running',
          delegation: { chatId, agentName, provider: text(data.provider) },
        },
      }
      artifacts.set(id, artifact)
      const last = entries.at(-1)
      if (last?.kind === 'group')
        last.artifacts.push(artifact)
      else
        entries.push({ kind: 'group', id: `group:${id}`, artifacts: [artifact] })
      continue
    }

    if (waitBoundaries.has(event.type) || (event.type === 'status' && terminalStatuses.has(event.text)))
      placeScheduled()
    if (['chat.sleep', 'chat.wait', 'run.wait'].includes(event.type)) {
      const wakeup = record(event.payload) as unknown as ChatWakeup
      if (!wakeup.id || waits.has(wakeup.id))
        continue
      if (openWait)
        openWait.ended = 'replaced'
      openWait = { wakeup }
      waits.set(wakeup.id, openWait)
      scheduled = {
        kind: 'wait',
        id: `wait:${wakeup.id}`,
        time: event.createdAt,
        wait: openWait,
      }
      continue
    }

    // The condition completed right away: the agent never waited, and this call replaced any wait.
    const observation = ['chat.wait_ready', 'run.wait_ready'].includes(event.type) ? activityPayload(event) : {}
    const immediate = observation.immediate === true
    if (['chat.wait_ready', 'run.wait_ready'].includes(event.type) && immediate) {
      if (openWait) {
        openWait.ended = 'replaced'
        openWait = undefined
      }

      const reason = text(observation.reason)
      entries.push({
        kind: 'wait',
        id: `wait-ready:${event.id}`,
        time: event.createdAt,
        wait: { wakeup: null, observation, ...(reason ? { reason } : {}) },
      })
      continue
    }

    // Polling found the result while the conversation waited. When the scheduling is outside the
    // loaded page, a later resumption or the live snapshot identifies the wait.
    if (['chat.wait_ready', 'run.wait_ready'].includes(event.type)) {
      const following = events.slice(eventIndex + 1)
      const boundary = following.findIndex(next => ['chat.user', 'chat.wait', 'chat.sleep', 'run.wait'].includes(next.type))
      const continuation = boundary < 0 ? following : following.slice(0, boundary)
      const wakeupId = text(observation.wakeupId)
      const observed = orderedJson(observation)
      const resumed = continuation.find(next => ['chat.wakeup', 'run.wakeup'].includes(next.type)
        && (wakeupId ? next.payload?.id === wakeupId : orderedJson(next.payload?.observation) === observed))
      const open = openWait?.wakeup?.condition && (!wakeupId || openWait.wakeup.id === wakeupId) ? openWait.wakeup : undefined
      const resumedWakeup = resumed?.payload as unknown as ChatWakeup | undefined
      const pending = pendingWakeup?.condition && pendingWakeup.createdAt <= event.createdAt && (!wakeupId || pendingWakeup.id === wakeupId)
        ? pendingWakeup
        : undefined
      const target = open ?? resumedWakeup ?? pending
      let wait = target?.id ? waits.get(target.id) : undefined
      if (!wait && target?.id) {
        wait = { wakeup: target }
        waits.set(target.id, wait)
        entries.push({
          kind: 'wait',
          id: `wait:${target.id}`,
          time: event.createdAt,
          wait,
        })
      }

      if (wait) {
        wait.observation = observation
      }
      else {
        entries.push({
          kind: 'wait',
          id: `wait-ready:${event.id}`,
          time: event.createdAt,
          wait: { wakeup: null, observation },
        })
      }

      continue
    }

    if (['chat.wakeup', 'run.wakeup'].includes(event.type)) {
      const wakeup = record(event.payload) as unknown as ChatWakeup
      if (continuesGoal(wakeup)) {
        entries.push({ kind: 'goal', id: `goal:${wakeup.id}`, time: event.createdAt })
        continue
      }

      let wait = wakeup.id ? waits.get(wakeup.id) : undefined
      // Its scheduling may be in an older page of the history.
      if (!wait) {
        wait = { wakeup }
        if (wakeup.id)
          waits.set(wakeup.id, wait)
        entries.push({
          kind: 'wait',
          id: `wait:${wakeup.id || event.id}`,
          time: event.createdAt,
          wait,
        })
      }

      // Preserve authorized labels when polling ends. A GitHub association can
      // disappear, so only the resumed display can supply its link details.
      if (wait.wakeup && wakeup.condition && wait.wakeup !== wakeup) {
        const original = wait.wakeup
        const conditions = wakeup.condition.type === 'group' ? wakeup.condition.conditions : []
        const registered = (display: ChatWakeup['display'], condition?: WaitCondition) => {
          if (display && condition?.type === 'plugin' && condition.pluginId === 'github' && ['github_workflow', 'github_pr_checks'].includes(condition.conditionType))
            return { ...display, details: [] }
          return display
        }

        wait.wakeup = {
          ...original,
          display: wakeup.display ?? registered(original.display, wakeup.condition),
          members: (wakeup.members ?? original.members)?.map((member, index) => ({
            ...member,
            display: wakeup.members?.[index]?.display ?? registered(original.members?.[index]?.display, conditions[index]),
          })),
        }
      }

      wait.observation = wakeup.observation ?? wait.observation ?? null
      wait.resumedAt = event.createdAt
      if (wait === openWait)
        openWait = undefined
      continue
    }

    if (event.type === 'chat.user') {
      // A new request gets its own plan, even when the agent carries the previous list over.
      plan = undefined
      // A new message cancels the pending wakeup.
      if (openWait) {
        openWait.ended = 'cancelled'
        openWait = undefined
      }

      placeCards(event.id + 1)
      continue
    }

    const data = activityPayload(event)
    const item = record(data.item)
    const type = text(item.type)
    if (type === 'context_compaction' && event.type.startsWith('item.')) {
      const key = `${event.chatId}:${text(item.id) || event.id}`
      const status = text(item.status)
      const count = (value: unknown) => typeof value === 'number' && value > 0 ? value : null
      const trigger = text(item.trigger)
      const compaction = compactions.get(key) ?? {
        kind: 'compaction' as const,
        id: `compaction:${key}`,
        time: event.createdAt,
        state: 'running' as const,
        trigger: null,
        preTokens: null,
        postTokens: null,
      }
      compaction.state = status === 'failed' ? 'failed' : status === 'completed' || event.type === 'item.completed' ? 'done' : 'running'
      compaction.trigger = trigger === 'auto' || trigger === 'manual' ? trigger : compaction.trigger
      compaction.preTokens = count(item.pre_tokens) ?? compaction.preTokens
      compaction.postTokens = count(item.post_tokens) ?? compaction.postTokens
      if (!compactions.has(key)) {
        compactions.set(key, compaction)
        entries.push(compaction)
      }

      continue
    }

    // A run that ends without succeeding never resumes the wait it scheduled. Only its terminal
    // status says so: a failed turn may be retried, and the retry keeps the wakeup.
    if (openWait && !openWait.observation && event.type === 'status' && ['failed', 'cancelled', 'interrupted'].includes(event.text)) {
      openWait.ended = 'cancelled'
      openWait = undefined
    }

    // Keep ended children stopped in the history when a later execution starts.
    const ended = attempt || ['turn.completed', 'turn.failed', 'runner.failed'].includes(event.type) || (event.type === 'status' && ['succeeded', 'failed', 'cancelled', 'interrupted'].includes(event.text))
    // Only the owning turn can keep a call running. A later turn must not hide an
    // interrupted step from the page or sheet the reader has open.
    if (ended || event.type === 'turn.started') {
      for (const call of unfinished.get(event.chatId) ?? []) {
        if (call.status === 'running') {
          call.status = 'info'
          call.statusLabel = 'Stopped'
        }
      }

      unfinished.delete(event.chatId)
    }

    if (ended) {
      for (const [key, agent] of subagents) {
        if (key.startsWith(`${event.chatId}:`) && agent.subagent?.state === 'running') {
          agent.subagent.state = 'stopped'
          agent.status = 'done'
          agent.statusLabel = 'Stopped'
          agent.durationMs = Math.max(0, event.createdAt - agent.time)
          const step = agent.subagent.latestStep
          if (step?.status === 'running' && !step.subagent) {
            step.status = 'info'
            step.statusLabel = 'Stopped'
            step.durationMs = Math.max(0, event.createdAt - step.time)
          }
        }
      }
    }

    // The timeline presents this event: its card takes its place here.
    if (event.timeline) {
      placeCards(event.id + 1)
      continue
    }

    const itemId = text(item.id)
    // A subagent keeps its row when its updates arrive after the turn that started it.
    const parentArtifact = subagents.get(agentKey(event, text(item.parent_id)))
    const agentId = type === 'subagent' ? subagents.get(agentKey(event, itemId))?.id ?? `${turn}:${agentKey(event, itemId)}` : undefined
    const id = agentId || (itemId ? `${parentArtifact?.id ?? turn}:${itemId}` : `event:${event.id}`)
    const parent = parentArtifact?.subagent
    if (type === 'subagent_message' && parent) {
      parent.message = text(item.text)
      continue
    }

    // A step of a subagent the history does not hold, such as a nested one, shows when its
    // subagent opens; its message stays readable. Opened steps are their subagent's own.
    if (text(item.parent_id) && !parent && type !== 'subagent_message' && !steps)
      continue

    // The agent's own plan shows apart from its tools. A call that failed did not change it.
    if (type === 'todo_list' && !text(item.parent_id)) {
      const steps = planSteps(item)
      if (!steps.length || text(item.status) === 'failed')
        continue
      const explanation = text(item.explanation)
      if (plan && samePlan(plan.plan.steps, steps)) {
        const previous = plan.plan
        const updatedExplanation = explanation || previous.explanation
        const activityChanged = steps.some((step, index) => step.activeText !== previous.steps[index]!.activeText)
        if (activityChanged || updatedExplanation !== previous.explanation) {
          plan.plan = {
            ...previous,
            steps,
            explanation: updatedExplanation,
            updatedAt: event.createdAt,
          }
        }

        continue
      }

      if (!plan || !continuesPlan(plan.plan.steps, steps)) {
        plan = {
          kind: 'plan',
          id: `plan:${event.chatId}:${event.id}`,
          plan: {
            steps,
            explanation,
            time: event.createdAt,
            updatedAt: event.createdAt,
          },
        }
        entries.push(plan)
        continue
      }

      const change = planChange(plan.plan.steps, steps)
      plan.plan = {
        ...plan.plan,
        steps,
        explanation: explanation || plan.plan.explanation,
        updatedAt: event.createdAt,
      }
      if (change) {
        entries.push({
          kind: 'plan-update',
          id: `plan-update:${event.chatId}:${event.id}`,
          planId: plan.id,
          time: event.createdAt,
          change,
          progress: planProgress(steps),
        })
      }

      continue
    }

    if (type === 'proposed_plan' && !text(item.parent_id)) {
      const content = text(item.text)
      const sourceId = event.type === 'item.completed' ? `${event.chatId}:${event.id}` : undefined
      const requestId = text(item.request_id)
      const turnItemKey = JSON.stringify([event.chatId, turn, itemId])
      const requestKey = requestId ? JSON.stringify([event.chatId, 'request', itemId, requestId]) : undefined
      let existing = requestKey ? proposals.get(requestKey) : undefined
      const sameTurn = proposalsByTurnItem.get(turnItemKey)
      const sameTurnRequestId = sameTurn ? proposalRequests.get(sameTurn) : undefined
      const sameTurnIsCompatible = !sameTurnRequestId || !requestId || sameTurnRequestId === requestId
      if (!existing && sameTurn && sameTurnIsCompatible) {
        existing = sameTurn
      }

      if (existing) {
        existing.text = content || existing.text
        existing.sourceId = sourceId
      }
      else if (content) {
        const proposal = {
          kind: 'proposal' as const,
          id,
          time: event.createdAt,
          text: content,
          sourceId,
        }
        entries.push(proposal)
        existing = proposal
      }

      if (existing) {
        proposalsByTurnItem.set(turnItemKey, existing)
        if (requestKey) {
          proposals.set(requestKey, existing)
          proposalRequests.set(existing, requestId)
        }
      }

      continue
    }

    const status = text(item.status)
    const failed = status === 'failed' || event.type.includes('failed') || (typeof item.exit_code === 'number' && item.exit_code !== 0)
    const running = !failed && (status === 'in_progress' || event.type.endsWith('.started')) && event.type.startsWith('item.')
    // A call whose earlier snapshots the page superseded carries the time it started.
    const startedAt = typeof item.started_at === 'number' ? item.started_at : undefined
    const artifact = groups.describe(event, type, artifacts.get(id)?.subagent)
    artifact.id = id
    artifact.eventId = event.id
    // A subagent poll supplies only the latest snapshot. Its parent and item
    // identify the same step across polls, while detail reads use the event.
    if (steps && itemId)
      artifact.sourceIds = [JSON.stringify([event.chatId, text(item.parent_id), itemId])]
    artifact.time = startedAt ?? event.createdAt
    if (artifact.subagent) {
      const resolved = aliases.get(`${event.chatId}:${itemId}`) ?? itemId
      const replaced = [...aliases].filter(([key, value]) => value === resolved && key.startsWith(`${event.chatId}:`)).map(([key]) => key.slice(event.chatId.length + 1))
      artifact.subagent.chatId = event.chatId
      artifact.subagent.itemIds = [resolved, ...replaced].slice(0, 16)
      // A later update keeps the event that holds its prompt and report while they read the
      // same: an open panel reads them once, not at every update of a working subagent.
      const previous = artifacts.get(id)
      const same = previous?.subagent
        && previous.subagent.prompt === artifact.subagent.prompt
        && previous.subagent.result === artifact.subagent.result
      if (same && previous.detail)
        artifact.detail = previous.detail
    }

    if (hiddenWorkspaceCall(event, item, artifact.status))
      continue

    // A subagent's steps load when it is opened: the conversation shows its latest one only.
    const previous = artifacts.get(id)
    if (previous)
      artifact.time = Math.min(previous.time, artifact.time)
    if (!parent && !steps && !artifact.subagent && artifact.status === 'running') {
      const calls = unfinished.get(event.chatId) ?? new Set<ActivityArtifact>()
      calls.add(previous ?? artifact)
      unfinished.set(event.chatId, calls)
    }

    if (!running && artifact.kind !== 'subagent') {
      // A standalone completion may report a duration without a start event.
      const elapsed = event.createdAt - artifact.time
      if (elapsed > 0)
        artifact.durationMs = elapsed
      else if (typeof item.duration_ms === 'number' && Number.isSafeInteger(item.duration_ms) && item.duration_ms > 0)
        artifact.durationMs = item.duration_ms
      else if (previous || startedAt !== undefined)
        artifact.durationMs = 0
    }

    if (previous) {
      const sourceIds = [...previous.sourceIds ?? [], ...artifact.sourceIds ?? []]
      const durationMs = artifact.durationMs ?? Math.max(0, event.createdAt - artifact.time)
      // The latest snapshot decides whether details still need reading.
      Object.assign(previous, artifact, {
        sourceIds,
        statusLabel: artifact.statusLabel,
        detail: artifact.detail,
        durationMs: running ? undefined : durationMs,
      })
      if (parent)
        parent.latestStep = previous
      continue
    }

    artifacts.set(id, artifact)
    if (artifact.kind === 'subagent' && itemId)
      subagents.set(agentKey(event, itemId), artifact)
    if (parent) {
      parent.latestStep = artifact
      continue
    }

    const last = entries.at(-1)
    if (last?.kind === 'group')
      last.artifacts.push(artifact)
    else
      entries.push({ kind: 'group', id: `group:${id}`, artifacts: [artifact] })
  }

  placeCards(Infinity)
  placeScheduled()
  const knownWait = pendingWakeup && waits.get(pendingWakeup.id)
  if (knownWait && pendingWakeup?.observation && knownWait.observation === undefined)
    knownWait.observation = pendingWakeup.observation
  if (pendingWakeup && !knownWait) {
    entries.push({
      kind: 'wait',
      id: `wait:${pendingWakeup.id}`,
      time: pendingWakeup.createdAt,
      wait: { wakeup: pendingWakeup, ...(pendingWakeup.observation ? { observation: pendingWakeup.observation } : {}) },
    })
  }

  return teamEntries(chat ? chatEntries(entries) : entries, groups)
}

/** Subagents started one after another work as a team, shown apart from the agent's own steps. */
export function teamEntries(entries: ActivityEntry[], groups = new ActivityGroups()): ActivityEntry[] {
  return groups.entries(entries)
}

function foldedArtifact(event: ChatEvent): ActivityArtifact {
  const data = record(event.payload)
  const count = typeof data.count === 'number' ? data.count : 0
  const startedAt = typeof data.startedAt === 'number' ? data.startedAt : event.createdAt
  const kinds = Object.fromEntries(Object.entries(record(data.kinds)).filter((entry): entry is [string, number] => typeof entry[1] === 'number'))
  return {
    id: `folded:${event.chatId}:${event.id}`,
    sourceIds: [`${event.chatId}:${event.id}`],
    time: startedAt,
    kind: 'folded',
    title: count === 1 ? '1 action' : `${count.toLocaleString()} actions`,
    subtitle: foldedKinds(kinds),
    status: 'done',
    blocks: [],
    files: [],
    tasks: [],
    get raw() { return pretty(data) },
    durationMs: Math.max(0, event.createdAt - startedAt),
    folded: {
      chatId: event.chatId,
      eventId: event.id,
      from: typeof data.from === 'number' ? data.from : event.id,
      first: typeof data.first === 'number' ? data.first : typeof data.from === 'number' ? data.from : event.id,
      to: typeof data.to === 'number' ? data.to : event.id,
      count,
      kinds,
    },
  }
}

/** Keep the same component and its open page when earlier calls join a group. */
export class ActivityGroups {
  private owners = new Map<string, string>()
  private anchors = new Map<string, { event: string, sheet: boolean }>()

  anchor(key: string, event: string | null, sheet = false) {
    if (event === null)
      this.anchors.delete(key)
    else
      this.anchors.set(key, { event, sheet })
  }

  // LiveTimeline publishes immutable events. Cache only the event-local part:
  // a prepend can change turn IDs, start times, parents and group boundaries.
  private foldedEvents = new WeakMap<ChatEvent, ActivityArtifact>()
  private descriptions = new WeakMap<ChatEvent, ActivityArtifact>()
  private previousGroups = new Map<string, ActivityArtifact[]>()

  folded(event: ChatEvent) {
    let artifact = this.foldedEvents.get(event)
    if (!artifact) {
      artifact = foldedArtifact(event)
      this.foldedEvents.set(event, artifact)
    }

    return artifact
  }

  describe(event: ChatEvent, type: string, previous?: ActivitySubagent) {
    // Subagent descriptions inherit state from earlier snapshots. Other
    // descriptions change only at the top level when snapshots coalesce.
    // The timeline retains every update of a running call. Only cache
    // completed summaries so we do not keep each superseded output as well.
    if (type === 'subagent' || event.type !== 'item.completed')
      return describeItem(event, previous)
    let description = this.descriptions.get(event)
    if (!description) {
      description = describeItem(event)
      if (description.detail)
        this.descriptions.set(event, description)
      else
        return description
    }

    return { ...description }
  }

  entries(entries: ActivityEntry[]): ActivityEntry[] {
    const result: ActivityEntry[] = []

    type Group = Extract<ActivityEntry, { kind: 'group' }>

    const used = new Set<string>()

    interface Match {
      group: Group
      owner: string
      focus: number
      count: number
    }

    const matches: Match[] = []
    const appendTools = (artifacts: ActivityArtifact[]) => {
      if (!artifacts.length)
        return
      const group: Group = { kind: 'group', id: '', artifacts }
      result.push(group)

      // A prepend can move a call across a message. Preserve the open sheet
      // before any page anchor, then prefer the largest overlap in calls.
      const byOwner = new Map<string, Match>()
      for (const item of artifacts) {
        const sources = item.sourceIds ?? [item.id]
        for (const source of sources) {
          const owner = this.owners.get(source)
          if (!owner)
            continue
          const match = byOwner.get(owner) ?? {
            group,
            owner,
            focus: 0,
            count: 0,
          }
          const anchor = this.anchors.get(owner)
          if (anchor && sources.includes(anchor.event))
            match.focus = anchor.sheet ? 2 : 1
          match.count++
          byOwner.set(owner, match)
          break
        }
      }

      for (const match of byOwner.values())
        matches.push(match)
    }

    for (const entry of entries) {
      if (entry.kind !== 'group') {
        result.push(entry)
        continue
      }

      let tools: ActivityArtifact[] = []
      let team: Extract<ActivityEntry, { kind: 'team' }> | undefined
      for (const artifact of entry.artifacts) {
        if (artifact.kind !== 'subagent') {
          tools.push(artifact)
          team = undefined
          continue
        }

        appendTools(tools)
        tools = []
        if (!team) {
          team = { kind: 'team', id: `team:${artifact.id}`, agents: [] }
          result.push(team)
        }

        team.agents.push(artifact)
      }

      appendTools(tools)
    }

    for (const { group, owner } of matches.sort((a, b) => b.focus - a.focus || b.count - a.count)) {
      if (!group.id && !used.has(owner)) {
        group.id = owner
        used.add(owner)
      }
    }

    const nextOwners = new Map<string, string>()
    // Bound the cache to the currently loaded timeline.
    // Unchanged folded groups need no new Vue props or step summaries.
    const nextGroups = new Map<string, ActivityArtifact[]>()
    for (const entry of result) {
      if (entry.kind !== 'group')
        continue
      if (!entry.id) {
        const first = entry.artifacts[0]!
        const key = `group:${first.sourceIds?.[0] ?? first.id}`
        entry.id = used.has(key) ? `${key}:${nextGroups.size}` : key
        used.add(entry.id)
      }

      for (const item of entry.artifacts) {
        for (const source of item.sourceIds ?? [item.id])
          nextOwners.set(source, entry.id)
      }

      const previous = this.previousGroups.get(entry.id)
      if (previous?.length === entry.artifacts.length && previous.every((item, index) => item === entry.artifacts[index]))
        entry.artifacts = previous
      nextGroups.set(entry.id, entry.artifacts)
    }

    for (const key of this.anchors.keys()) {
      if (!nextGroups.has(key))
        this.anchors.delete(key)
    }

    this.previousGroups = nextGroups
    this.owners = nextOwners
    return result
  }
}

/** Hide lifecycle bookkeeping in chat without removing persisted diagnostics. */
function chatEntries(entries: ActivityEntry[]): ActivityEntry[] {
  const result: ActivityEntry[] = []
  for (const entry of entries) {
    if (entry.kind !== 'group') {
      result.push(entry)
      continue
    }

    let group: Extract<ActivityEntry, { kind: 'group' }> | undefined
    for (const artifact of entry.artifacts) {
      if (artifact.kind === 'notice') {
        if (artifact.attention) {
          result.push({ kind: 'notice', id: `notice:${artifact.id}`, artifact })
          group = undefined
        }

        continue
      }

      if (!group) {
        group = { kind: 'group', id: `group:${artifact.id}`, artifacts: [] }
        result.push(group)
      }

      group.artifacts.push(artifact)
    }
  }

  return result
}
