import type {
  ChatView,
  ChatWakeup,
  WaitCondition,
  WaitGroup,
  WaitObservation,
} from '../../../packages/contracts/chats'
import type { ChatWaitResume } from '../../../packages/contracts/generated/typescript/ChatWaitResume'
import type { ActivityWait } from './activity'

/** What a conversation waits for: a timer, a plugin's condition, another Cairn run, or several of them. */
export type WaitKind = 'timer' | 'condition' | 'run' | 'task' | 'group'
export type WaitTone = 'ok' | 'error' | 'warning' | 'neutral'

export interface WaitTarget {
  kind: WaitKind
  /** A sentence for the conversation. */
  title: string
  /** A few words for the Fil and the composer. */
  short: string
  /** Identifiers worth showing beside it, such as the commit. */
  details: string[]
}

export interface WaitOutcome {
  tone: WaitTone
  title: string
  detail: string
}

const words = (value: string) => value.replaceAll('_', ' ')

/** The time of day, with the date when it is not today. */
export function wakeTime(at: number, now = Date.now()) {
  const date = new Date(at)
  const today = date.toDateString() === new Date(now).toDateString()
  return date.toLocaleString([], today
    ? { hour: '2-digit', minute: '2-digit' }
    : {
        month: 'short',
        day: 'numeric',
        hour: '2-digit',
        minute: '2-digit',
      })
}

/** Time left before a deadline, rounded up so it never reads zero early. */
export function timeLeft(ms: number) {
  const seconds = Math.ceil(ms / 1000)
  if (seconds <= 0)
    return 'any moment'
  if (seconds < 60)
    return `${seconds} s`
  const minutes = Math.ceil(seconds / 60)
  if (minutes < 60)
    return `${minutes} min`
  const hours = Math.floor(minutes / 60)
  if (hours < 24)
    return minutes % 60 ? `${hours} h ${String(minutes % 60).padStart(2, '0')}` : `${hours} h`
  return `${Math.round(hours / 24)} d`
}

/** How long a finished wait lasted. */
export function waited(ms: number) {
  const minutes = Math.round(ms / 60000)
  return minutes < 1 ? 'under a minute' : timeLeft(minutes * 60000)
}

/** One condition of a group, as its card lists it. */
export interface WaitMember {
  kind: 'condition' | 'task'
  links?: WaitLink[]
  jobStatus?: string
  title: string
  details: string[]
  /** The delegated conversation, which its row links to. */
  chatId?: string
  /** Its result, once it has one; failures included. */
  outcome: WaitOutcome | null
  /** A plugin condition Cairn still checks: when it checks again, and why its last check failed. */
  nextCheckAt?: number
  lastError?: string
}

type Observation = WaitObservation | Record<string, unknown> | null | undefined

export function waitGroup(condition: ChatWakeup['condition'] | null | undefined): WaitGroup | null {
  return condition?.type === 'group' && Array.isArray((condition as WaitGroup).conditions) ? condition as WaitGroup : null
}

function groupObservation(observation: Observation) {
  return observation?.type === 'group' && Array.isArray(observation.members)
    ? observation.members as { condition?: WaitCondition, result?: Observation }[]
    : null
}

function capitalized(value: string) {
  return value ? value[0]!.toUpperCase() + value.slice(1) : value
}

export interface WaitLink {
  repository: string
  label: string
  url: string
}

/** Use the authorized GitHub display or result for the repository, never a URL from a tool. */
export function githubWaitLinks(condition: WaitCondition | undefined, details: string[] = [], result?: Observation): WaitLink[] {
  const plugin = result?.pluginResult as Record<string, unknown> | undefined
  const source = condition?.type === 'plugin' ? condition : undefined
  if ((source?.pluginId ?? plugin?.pluginId) !== 'github' || result?.state === 'unavailable')
    return []
  const type = source?.conditionType ?? result?.type
  const workflow = type === 'github_workflow'
  if (!workflow && type !== 'github_pr_checks')
    return []
  const repository = plugin?.repository ?? details.find(detail => detail.includes('/'))
  if (typeof repository !== 'string' || !/^[\w.-]{1,100}\/[\w.-]{1,100}$/.test(repository) || repository.split('/').some(part => part === '.' || part === '..'))
    return []

  const links: WaitLink[] = []
  const base = `https://github.com/${repository}`
  // A completed workflow can lose the unique PR association it had at registration.
  const associated = plugin ? plugin.prNumber : Number(details.find(value => /^PR #\d+$/.test(value))?.slice(4))
  const pr = workflow ? associated : source?.input.prNumber ?? plugin?.prNumber
  const run = source?.input.runId ?? plugin?.runId
  if (typeof pr === 'number' && Number.isSafeInteger(pr) && pr > 0)
    links.push({ repository, label: `PR #${pr}`, url: `${base}/pull/${pr}` })
  if (workflow && typeof run === 'number' && Number.isSafeInteger(run) && run > 0)
    links.push({ repository, label: `Actions #${run}`, url: `${base}/actions/runs/${run}` })
  return links
}

function jobName(result: Observation) {
  const name = (result?.jobResult as { name?: unknown })?.name
  return typeof name === 'string' ? name : ''
}

function jobStatus(result: Observation, outcome: WaitOutcome | null) {
  if (!outcome)
    return 'Running'
  if (outcome.tone !== 'ok')
    return outcome.title
  const ms = (result?.jobResult as { receipt?: { elapsedMs?: number } })?.receipt?.elapsedMs
  if (typeof ms !== 'number' || ms < 0)
    return 'Succeeded'
  const seconds = Math.round(ms / 1000)
  return seconds < 60 ? (seconds ? `${seconds} s` : '< 1 s') : `${Math.floor(seconds / 60)} min ${seconds % 60} s`
}

/**
 * The conditions of a group, each with its result as soon as it has one: from the final result
 * when the wait ended, otherwise from the progress Cairn records on the pending wakeup.
 */
export function waitMembers(wakeup: Pick<ChatWakeup, 'condition' | 'members'> | null | undefined, observation?: Observation, retired = false): WaitMember[] {
  const final = groupObservation(observation)
  const conditions = waitGroup(wakeup?.condition)?.conditions ?? final?.map(member => member?.condition) ?? []
  return conditions.map((condition, index) => {
    const progress = wakeup?.members?.[index]
    const recordedJob = retired && condition?.type === 'job_finished' && progress?.observation?.jobResult
    const result = final && !recordedJob ? final[index]?.result : progress?.observation
    const outcome = result && typeof result === 'object' && result.state ? waitOutcome(result) : null
    if (condition?.type === 'task_finished') {
      const chatId = String((condition as { chatId: string }).chatId ?? '')
      return {
        kind: 'task',
        title: 'Delegated task',
        details: chatId ? [chatId.slice(0, 8)] : [],
        chatId: chatId || undefined,
        outcome,
      }
    }

    // A plugin condition reads as its plugin words it, or by its type.
    const display = progress?.display
    if (condition?.type === 'job_finished') {
      return {
        kind: 'condition',
        title: display?.short || jobName(result) || `Job ${condition.jobId.slice(0, 8)}`,
        details: [],
        jobStatus: jobStatus(result, outcome),
        outcome,
      }
    }

    const links = githubWaitLinks(condition, display?.details, result)
    const head = condition?.type === 'plugin' ? condition.input.headSha : undefined
    const sha = typeof head === 'string' ? head.slice(0, 7) : display?.details.find(value => /^[a-f0-9]{7}$/i.test(value))
    const title = display?.short || display?.title || capitalized(words(String(condition?.type === 'plugin' ? condition.conditionType : condition?.type ?? 'condition')))
    return {
      kind: 'condition',
      title,
      ...(links.length ? { links } : {}),
      details: links[0] ? [links[0].repository, ...(sha ? [sha] : [])] : display?.details ?? [],
      outcome,
      ...(outcome || !progress?.nextCheckAt ? {} : { nextCheckAt: progress.nextCheckAt }),
      ...(outcome || !progress?.lastError ? {} : { lastError: progress.lastError }),
    }
  })
}

/** A group's words: how many conditions, and whether it waits for each of them or for the first. */
function groupTarget(group: WaitGroup, members: WaitMember[]): WaitTarget {
  const count = group.conditions.length
  const received = members.filter(member => member.outcome).length
  if (group.mode === 'any') {
    return {
      kind: 'group',
      title: `Waiting for the first of ${count} results`,
      short: `First of ${count} results`,
      details: [],
    }
  }

  return {
    kind: 'group',
    title: `Waiting for ${count} results`,
    short: received ? `${received} of ${count} results` : `${count} results`,
    details: [],
  }
}

export function waitTarget(wakeup: Pick<ChatWakeup, 'condition' | 'display' | 'wakeAt'> & Partial<Pick<ChatWakeup, 'members'>>, now = Date.now()): WaitTarget {
  const condition = wakeup.condition
  const group = waitGroup(condition)
  if (group)
    return groupTarget(group, waitMembers(wakeup))

  if (condition?.type === 'task_finished') {
    return {
      kind: 'task',
      title: 'Waiting for a delegated task to finish',
      short: 'Delegated task',
      details: [],
    }
  }

  if (condition?.type === 'job_finished') {
    return {
      kind: 'condition',
      title: wakeup.display?.title || 'Waiting for background work to finish',
      short: wakeup.display?.short || 'Background job',
      details: [condition.jobId.slice(0, 8)],
    }
  }

  // A plugin condition reads as its plugin words it.
  if (condition) {
    const display = wakeup.display
    return {
      kind: 'condition',
      title: display?.title || 'Waiting for a condition',
      short: display?.short || 'Condition',
      details: display?.details ?? [],
    }
  }

  const at = `Resumes at ${wakeTime(wakeup.wakeAt, now)}`
  return {
    kind: 'timer',
    title: at,
    short: at,
    details: [],
  }
}

/**
 * A wait seen only in a run's history: whether it still stands is unknown, so it reads as what
 * was scheduled rather than what will happen.
 */
export function recordedTitle(wakeup: Pick<ChatWakeup, 'condition' | 'display' | 'wakeAt'>, now = Date.now()) {
  const target = waitTarget(wakeup, now)
  return target.kind === 'timer' ? `Scheduled to resume at ${wakeTime(wakeup.wakeAt, now)}` : `Wait scheduled · ${target.short}`
}

/**
 * The live status line: a timer resumes at its deadline, a condition at the latest by it.
 * An overdue wait resumes when capacity allows.
 */
export function waitCountdown(wakeup: Pick<ChatWakeup, 'condition' | 'wakeAt'>, now = Date.now()) {
  const left = wakeup.wakeAt - now
  if (left <= 0)
    return 'Resuming soon'
  return wakeup.condition ? `up to ${timeLeft(left)}` : `in ${timeLeft(left)}`
}

/**
 * The wakeup a conversation still honours: a failed or interrupted turn never resumes it, even
 * when the record lingers, unless it was stopped to resume that wait. A paused conversation
 * keeps it.
 */
export function liveWakeup(chat: (Pick<ChatView, 'wakeup' | 'lifecycle' | 'status'> & { execution?: { status: string } | null, waitResume?: ChatWaitResume | null }) | null | undefined) {
  const status = chat?.execution?.status ?? chat?.status
  if (!chat?.wakeup || (chat.lifecycle && chat.lifecycle !== 'active'))
    return null
  // A turn stopped to resume its wait keeps that wait.
  if (chat.waitResume?.wakeupId === chat.wakeup.id)
    return chat.wakeup
  if (['failed', 'interrupted', 'cancelled'].includes(status ?? ''))
    return null
  return chat.wakeup
}

/** Its result already arrived, or its deadline passed: it resumes as soon as capacity allows. */
export function waitDue(wakeup: Pick<ChatWakeup, 'observation' | 'wakeAt'>, now = Date.now()) {
  return !!wakeup.observation || wakeup.wakeAt <= now
}

/** The conversation header while it waits. */
export function waitStatus(wakeup: Pick<ChatWakeup, 'condition' | 'observation' | 'wakeAt'>, now = Date.now()) {
  if (waitDue(wakeup, now))
    return 'Resuming soon'
  return wakeup.condition ? `Awaiting result · up to ${timeLeft(wakeup.wakeAt - now)}` : `Resumes in ${timeLeft(wakeup.wakeAt - now)}`
}

/**
 * A wait whose result or deadline arrived while the turn that scheduled it still runs: what the
 * card says about that turn. Only a turn without progress for a while blocks the resume, and
 * resuming it is a person's explicit choice.
 */
export interface WaitResumeView {
  title: string
  detail: string
  /** The card offers to stop that turn and continue with the wait's result. */
  canResume: boolean
}

export function waitResumeView(resume: ChatWaitResume | null | undefined, now = Date.now(), paused = false): WaitResumeView | null {
  if (!resume)
    return null
  if (resume.state === 'stopping') {
    return {
      title: paused ? 'Resume requested' : 'Stopping the previous turn to resume',
      detail: paused
        ? 'Cairn keeps the result. The wait continues when you resume the conversation.'
        : 'The result is kept: the conversation continues with it once that turn has stopped.',
      canResume: false,
    }
  }

  if (resume.state === 'environment_lost') {
    return {
      title: 'The saved environment is unavailable',
      detail: 'Cairn keeps the wait and any recorded result. A new message starts a fresh environment.',
      canResume: false,
    }
  }

  if (resume.state === 'blocked') {
    return {
      title: 'The previous turn is blocking the resume',
      detail: `The wait is over, but the turn that scheduled it has not ended and shows no progress since ${wakeTime(resume.idleSince, now)}. Resuming stops that turn and continues with the result, the same session and workspace.`,
      canResume: true,
    }
  }

  return {
    title: 'Ready to resume · waiting for the current turn to end',
    detail: 'Cairn keeps the result for the continuation.',
    canResume: false,
  }
}

/** The conversation's pending wakeup, as the conversation page knows it. */
export interface LiveWait {
  wakeup: ChatWakeup | null
  /** Its result arrived while the turn that scheduled it has not ended. */
  resume?: ChatWaitResume | null
  paused: boolean
  /** The turn that scheduled it ended successfully: only then does Cairn check its condition. */
  settled: boolean
  /** Another action is under way, so pausing would be ignored. */
  busy?: boolean
  /** A read-only view shows the wait without pause controls. */
  canPause?: boolean
}

/** Where a wait card stands, from its history and, when known, the conversation's live state. */
export interface WaitProgress {
  /** Its wakeup is the one the conversation still honours. */
  current: boolean
  /** What Cairn observed, from the history or the pending wakeup; `undefined` before any result. */
  observation: Observation
  /** Its result arrived or the conversation resumed. */
  finished: boolean
  replaced: boolean
  cancelled: boolean
  paused: boolean
  /** It still counts down. */
  pending: boolean
  /** Once its turn ended, the conversation can be paused before it resumes, even with the result in. */
  pausable: boolean
}

export function waitProgress(wait: ActivityWait, live?: LiveWait): WaitProgress {
  const current = !!wait.wakeup && live?.wakeup?.id === wait.wakeup.id
  const retired = current && live?.resume?.wakeupId === wait.wakeup?.id && live?.resume?.state === 'environment_lost'
  const liveObservation = current ? (live!.wakeup!.observation ?? undefined) : undefined
  // Plugin condition polling records the result on the pending wakeup too, which matters when its event is
  // unloaded. Another run's result is only computed when the conversation resumes.
  // The retired card uses the current receipt summary, even after a staged resumption was recorded.
  const observation = !retired && wait.observation !== undefined ? wait.observation : liveObservation
  const resume = live?.resume
  const waitingForTurn = current && resume?.wakeupId === wait.wakeup?.id
    && (resume?.state === 'waiting_for_turn' || resume?.state === 'blocked')
  const finished = !waitingForTurn && (!!wait.resumedAt || observation !== undefined)
  const replaced = wait.ended === 'replaced'
  // Live state, when known, is authoritative: stopping a wait leaves no event in the history.
  const cancelled = live ? !current && !replaced : wait.ended === 'cancelled'
  const paused = current && live!.paused
  return {
    current,
    observation,
    finished,
    replaced,
    cancelled,
    paused,
    pending: current && !paused && !finished,
    pausable: current && !paused && !wait.resumedAt && live!.settled && live!.canPause !== false,
  }
}

/** Time left in the Fil, which refreshes every 30 s: seconds would read stale. */
export function waitLeft(wakeup: { wakeAt: number, condition?: boolean, resolved?: boolean }, now = Date.now()) {
  const left = wakeup.wakeAt - now
  if (wakeup.resolved || left <= 0)
    return 'soon'
  if (left < 60000)
    return '< 1 min'
  return wakeup.condition ? `≤ ${timeLeft(left)}` : timeLeft(left)
}

/** When a listed conversation moves again. Only a timer resumes at its time: a condition may end the wait long before. */
export function waitUntil(item: Parameters<typeof waitLeft>[0] & { kind: string }, now: number, moment: (at: number) => string) {
  if (item.kind === 'snoozed')
    return `Until ${moment(item.wakeAt)}`
  return item.condition || item.resolved || item.wakeAt <= now ? waitLeft(item, now) : `Resumes ${moment(item.wakeAt)}`
}

/** A plugin's words for a result, when it gave them. */
function resultDisplay(observation: NonNullable<Observation>) {
  const display = observation.display as Partial<WaitOutcome> | null | undefined
  if (!display || typeof display !== 'object' || typeof display.title !== 'string' || !display.title)
    return null
  const tone = ['ok', 'error', 'warning', 'neutral'].includes(display.tone as string) ? display.tone as WaitTone : 'neutral'
  return { tone, title: display.title, detail: typeof display.detail === 'string' ? display.detail : '' }
}

/**
 * What a result answers, for a card that has no scheduled wakeup to name it. A plugin result
 * only names itself when its plugin gives a short wording.
 */
export function observedTarget(observation: Observation) {
  if (!observation)
    return ''
  const members = groupObservation(observation)
  if (members)
    return observation.mode === 'any' ? `First of ${members.length} results` : `${members.length} results`
  if (observation.type === 'job_finished')
    return jobName(observation) || 'Background job'
  if (observation.type === 'task_finished')
    return 'Delegated task'
  if (observation.type === 'run_finished')
    return 'Another run'
  if (observation.type === 'time')
    return 'Scheduled time'
  const display = observation.display as { short?: unknown } | null | undefined
  if (typeof display?.short === 'string' && display.short)
    return display.short
  return observation.type || ('pluginId' in observation && observation.pluginId) || observation.pluginResult ? 'A condition' : ''
}

const runOutcomes: Record<string, string> = { blocked: 'Blocked', needs_input: 'Needs your input' }
const failures = ['failure', 'failed', 'error', 'startup_failure', 'timed_out']

/** What Cairn observed when a wait ended; time reached is distinct from an external timeout. */
export function waitOutcome(observation: Observation): WaitOutcome {
  const state = observation?.state
  if (!observation || !state)
    return { tone: 'neutral', title: 'Wait finished', detail: '' }

  const display = resultDisplay(observation)
  if (display)
    return display
  if (state === 'completed' && observation.type === 'time')
    return { tone: 'neutral', title: 'Scheduled time reached', detail: '' }
  const members = groupObservation(observation)
  if (members)
    return groupOutcome(observation, members)
  if (state === 'unavailable')
    return { tone: 'warning', title: 'Result unavailable', detail: typeof observation.message === 'string' ? observation.message : '' }

  if (observation.type === 'job_finished') {
    const job = observation.jobResult as { receipt?: unknown } | undefined
    const receipt = job?.receipt as {
      exitCode?: number
      signal?: number
      stopped?: boolean
      timedOut?: boolean
      elapsedMs?: number
      logTail?: string
    } | undefined
    const success = receipt?.exitCode === 0 && !receipt?.signal && !receipt?.stopped && !receipt?.timedOut
    const title = success ? 'Background job finished' : 'Background job stopped'
    const detail = receipt ? `Exit ${receipt.exitCode ?? receipt.signal ?? 'unknown'} · ${((receipt.elapsedMs ?? 0) / 1000).toFixed(1)}s\n${receipt.logTail ?? ''}` : ''
    if (state !== 'timed_out')
      return { tone: success ? 'ok' : 'error', title, detail }
    if (receipt) {
      return {
        tone: 'warning',
        title: 'Deadline reached without a result',
        detail: `Receipt recorded after the deadline · ${title} · ${detail}`,
      }
    }
  }

  if (state === 'timed_out')
    return { tone: 'warning', title: 'Deadline reached without a result', detail: '' }

  if (observation.type === 'task_finished') {
    const status = String(observation.status ?? '')
    const detail = typeof observation.error === 'string' ? observation.error : ''
    if (status === 'succeeded') {
      const attention = runOutcomes[String(observation.outcomeStatus)]
      if (attention)
        return { tone: 'warning', title: attention, detail: '' }
      return { tone: 'ok', title: 'The task finished', detail: '' }
    }

    const ended = status === 'failed' ? 'failed' : status === 'cancelled' ? 'was cancelled' : status === 'deleted' ? 'was deleted' : status === 'interrupted' ? 'was interrupted' : 'stopped'
    return { tone: status === 'failed' ? 'error' : 'warning', title: `The task ${ended}`, detail }
  }

  if (observation.type === 'run_finished') {
    const status = String(observation.status ?? '')
    if (status === 'succeeded')
      return { tone: 'ok', title: 'The run finished', detail: runOutcomes[String(observation.outcomeStatus)] ?? '' }
    const ended = status === 'failed' ? 'failed' : status === 'cancelled' ? 'was cancelled' : 'was interrupted'
    return { tone: status === 'failed' ? 'error' : 'warning', title: `The run ${ended}`, detail: '' }
  }

  // A plugin result without its own wording: its conclusion, when it has one.
  const extra = observation.pluginResult
  const conclusion = ('conclusion' in observation && observation.conclusion) || (extra && typeof extra === 'object' && 'conclusion' in extra ? extra.conclusion : undefined)
  if (typeof conclusion === 'string' && conclusion) {
    if (conclusion === 'success')
      return { tone: 'ok', title: 'Succeeded', detail: '' }
    const title = words(conclusion)
    return { tone: failures.includes(conclusion) ? 'error' : 'warning', title: title[0]!.toUpperCase() + title.slice(1), detail: '' }
  }

  return { tone: 'neutral', title: 'Wait finished', detail: '' }
}

/**
 * A group's result: the first result for `any`, every result for `all`, with the most serious tone
 * among them. Results that did not arrive before the deadline are counted, never assumed.
 */
function groupOutcome(observation: NonNullable<Observation>, members: { result?: Observation }[]): WaitOutcome {
  const outcomes = members.map(member => member?.result && typeof member.result === 'object' && member.result.state ? waitOutcome(member.result) : null)
  const received = outcomes.filter(outcome => outcome !== null)
  const count = members.length
  if (observation.state === 'timed_out') {
    return {
      tone: 'warning',
      title: 'Deadline reached',
      detail: received.length ? `${received.length} of ${count} results` : 'No results yet',
    }
  }

  if (observation.mode === 'any') {
    const first = received[0]
    return first ? { tone: first.tone, title: `First result · ${first.title}`, detail: '' } : { tone: 'neutral', title: 'Wait finished', detail: '' }
  }

  const failed = received.filter(outcome => outcome.tone === 'error').length
  const warned = received.filter(outcome => outcome.tone === 'warning').length
  const succeeded = received.filter(outcome => outcome.tone === 'ok').length
  const tone: WaitTone = failed ? 'error' : warned ? 'warning' : succeeded === count ? 'ok' : 'neutral'
  const parts = [
    failed ? `${failed} failed` : '',
    warned ? `${warned} to check` : '',
    failed || warned ? `${succeeded} succeeded` : '',
  ]
  return { tone, title: `All ${count} results in`, detail: parts.filter(Boolean).join(' · ') }
}
