import type { ChatDetail, ChatMessage } from '../../../packages/contracts/chats'
import type { ConversationExecution } from '../../../packages/contracts/contracts'
import type { TimelineEntry } from '../../../packages/contracts/live'
import { providers } from '../../../packages/contracts/accounts'
import { commandText, continuesGoal, goalCommand } from './goal'

export interface SendingMessage {
  message: ChatMessage
  /** Pending steering or an account wait. An empty label uses the generic pending caption. */
  label: string
  /** The run waits for something the conversation explains in its own notice, not for the agent. */
  held?: boolean
}

/** The wait a finished turn scheduled; the header counts it down, as `waitStatus` words it. */
export function scheduledWakeup(chat: ChatDetail | null | undefined) {
  if (chat?.paused || (chat?.lifecycle && chat.lifecycle !== 'active') || chat?.execution?.status !== 'succeeded' || !chat.wakeup || continuesGoal(chat.wakeup))
    return null
  return chat.wakeup
}

export function chatWaitNotice(run: ConversationExecution | null | undefined) {
  if (run?.diskWait && (run.status === 'queued' || run.status === 'running') && run.cancelRequestedAt == null && !run.accountRequired) {
    return {
      account: null,
      message: run.diskWait.checking ? 'Checking disk space…' : 'Waiting for disk space',
      diskWait: run.diskWait,
    }
  }

  if (run?.status !== 'queued')
    return null
  if (run.cancelRequestedAt != null)
    return { account: null, message: 'Stop requested. Waiting for the execution to stop.' }
  const reason = run.accountWaitReason?.trim()
  if (run.nodeState === 'waiting-for-node' && (!reason || (run.recoveryPending && !run.accountRequired))) {
    const next = reason && reason !== 'Waiting for the previous VM to stop.'
      ? reason
      : 'Cairn will retry automatically when access returns if time remains and it is safe to resume.'
    return { account: null, message: `The machine is unavailable. ${next}` }
  }

  if (!reason)
    return null
  // Set when the user must connect, reconnect or resume an account of the run's coding agent.
  const provider = run?.accountRequired ?? null
  return {
    account: provider && providers[provider].label,
    message: provider ? `${reason} Your message is saved and will be sent then.` : reason,
  }
}

/** The wait to show above the composer. A change of coding agent stops the turn: its card says so. */
export function shownWaitNotice(chat: ChatDetail | null | undefined) {
  return chat?.codingAgentSwitch ? null : chatWaitNotice(chat?.execution)
}

/**
 * Once a submission appears in the queue, the server owns its lifetime.
 * Another device can resolve it without us ever seeing the cancelled row.
 * Keep a delivered-only handoff until its transcript card catches up.
 */
export function optimisticMessage(outgoing: ChatMessage | null, chat: ChatDetail | null, cards: TimelineEntry[] = []) {
  if (!outgoing || chat?.resolvedDeliveryIds?.includes(outgoing.id)
    || chat?.messages.some(message => message.id === outgoing.id && message.status !== 'delivered')
    || cards.some(card => card.content.kind === 'userMessage' && card.content.messageId === outgoing.id)) {
    return null
  }

  return outgoing
}

/** The dispatch queue is durable storage; only waiting follow-ups belong in the UI queue. */
export function chatDelivery(chat: ChatDetail | null, cards: TimelineEntry[], outgoing: ChatMessage | null = null, foregroundSubagent = false) {
  const acknowledged = new Set(cards.flatMap(card => card.content.kind === 'userMessage' && card.content.messageId ? [card.content.messageId] : []))
  const messages = (chat?.messages ?? []).filter(message => message.status === 'queued' || message.status === 'sending')
  const optimistic = optimisticMessage(outgoing, chat)
  if (optimistic)
    messages.push(optimistic)

  // As on Android, a run waiting on its background work is still active.
  const active = !!chat?.execution && ['queued', 'running', 'waiting'].includes(chat.execution.status)
  // A scheduled wait resumes the task before queued follow-ups start, unless a person queued one:
  // that one replaces the wait once the turn ends. After a turn that failed
  // or stopped, the next message starts a new one: what it never delivered came back unsent.
  const resume = chat?.waitResume
  const heldByWait = !!chat?.wakeup && !!resume && resume.wakeupId === chat.wakeup.id
    && (resume.state === 'stopping' || resume.state === 'environment_lost')
  const canStart = !chat?.paused && !active && !scheduledWakeup(chat) && !heldByWait
  const first = messages[0]
  const sending: SendingMessage[] = []
  const queued: ChatMessage[] = []
  for (const message of messages) {
    if (acknowledged.has(message.id))
      continue
    const local = message.id === outgoing?.id && !chat?.messages.some(saved => saved.id === message.id)
    const starting = active && chat?.execution?.chatExecution?.messageId === message.id
    const steering = active && message.mode === 'steer' && (!chat?.paused || !!message.questionId)
    if (local || starting || steering || (canStart && message === first)) {
      // Delivered question answers get their transcript text (including privacy
      // redaction) from the server; preserve genuinely waiting answers below.
      if (message.questionId)
        continue
      const notice = chatWaitNotice(chat?.execution)
      const provider = chat?.execution?.provider || message.provider || chat?.provider
      const agent = provider ? providers[provider].label : 'the agent'
      let label = ''
      if (notice?.account) {
        label = `Waiting for a ${notice.account} account`
      }
      else if (!notice && !local && message.mode === 'steer') {
        label = foregroundSubagent && provider === 'claude' && !starting
          ? 'Waiting for Claude Code · a subagent is still working'
          : `Waiting for ${agent}`
      }

      sending.push({
        message,
        label,
        ...(notice ? { held: true } : {}),
      })
    }
    else {
      queued.push(message)
    }
  }

  return { sending, queued }
}

/** Messages a failed or stopped turn returned to this person, oldest first, not yet restored. */
export function returnedMessages(chat: ChatDetail | null | undefined, account: string, restored: ReadonlySet<string> = new Set()) {
  if (!chat || !account)
    return []
  return chat.messages.filter(message => message.status === 'cancelled' && message.returnedTo === account && !restored.has(message.id))
}

/**
 * The composer state a set of returned messages restores: their text ahead of the draft, and the
 * choices of the oldest one. A plan request stays one, so a returned plan never changes files, and
 * a returned goal stays a command, which must come first.
 */
export function restoredComposer(
  returned: ChatMessage[],
  draft: string,
  goal?: ChatDetail['goal'],
  capture: (text: string, messageId: string) => string = text => text,
) {
  const first = returned[0]
  // A restore repeated after a reload does not add a block the draft already holds whole.
  const blocks = new Set(draft.split('\n\n').map(block => block.trim()))
  const boundedDraft = `\n\n${draft.trim()}\n\n`
  const alreadyRestored = (text: string) => text.includes('\n\n')
    ? boundedDraft.includes(`\n\n${text}\n\n`)
    : blocks.has(text)
  // Redact each message in isolation before joining blocks. An unfinished
  // multiline key in one must never absorb the next message or the draft.
  const texts = returned.map(message => capture(commandText(message.text, goal), message.id))
    .filter(text => text && !alreadyRestored(text))
    .sort((a, b) => Number(goalCommand(b) !== null) - Number(goalCommand(a) !== null))

  // Several queued messages can reuse the same upload.
  const attachments = returned.flatMap(message => message.attachments ?? [])
  return {
    text: [...texts, draft.trim()].filter(Boolean).join('\n\n'),
    attachments: [...new Map(attachments.map(file => [file.id, file])).values()],
    provider: first?.provider ?? '',
    model: first?.model ?? '',
    reasoning: first?.reasoning ?? '',
    speed: first?.speed ?? '',
    plan: returned.some(message => message.plan === true),
  }
}

/** After a Stop, even one still settling, or a failed turn, the next message resumes an empty paused queue. */
export function resumesOnSend(chat: ChatDetail | null | undefined, queued: number) {
  const stopped = ['failed', 'interrupted', 'cancelled'].includes(chat?.execution?.status ?? '') || !!chat?.execution?.cancelRequestedAt
  // A turn message still unacknowledged when it stopped, or steering already claimed by it,
  // may be held for a replay first.
  const turn = chat?.execution?.chatExecution?.messageId
  const starting = chat?.messages.some(message => message.status === 'sending' || (message.id === turn && message.status === 'queued'))
  return !!chat?.paused && !queued && stopped && !starting
}

/**
 * A failed conversation's reason, worded for what continues it: a held queue is resumed, as a
 * message written now would wait behind it (ADR-0091).
 */
export function failureReason(chat: ChatDetail | null | undefined, reason: string, readOnly = false) {
  // Someone without access to the agent cannot resume: they are told nothing to do.
  const held = !readOnly && !!chat?.paused && chat.messages.some(message => message.status === 'queued')
  return held ? `${reason.replace(/\s*Send a message to continue\.$/, '')} Resume the queue to continue.` : reason
}
