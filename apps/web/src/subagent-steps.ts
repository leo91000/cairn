import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ChatActivityPage } from '../../../packages/contracts/generated/typescript/ChatActivityPage'
import type { ReadChatActivityInput } from '../../../packages/contracts/generated/typescript/ReadChatActivityInput'
import type { ActivityArtifact } from './activity'
import {
  inject,
  onScopeDispose,
  shallowReactive,
  watch,
} from 'vue'
import { hiddenWorkspaceCall, stepArtifacts } from './activity'
import { activityPathKey } from './activity-details'
import { api } from './api'
import { readLargeEvents } from './large-timeline'

/** An open subagent that still works is read again this often. */
export const STEPS_POLL = 2000
/** The end of the history: activity reads never stop before it. */
const HISTORY_END = 9_007_199_254_740_991
const MAX_SUBAGENTS = 50

export interface SubagentSteps {
  steps: ActivityArtifact[]
  loading: boolean
  error: string
  /** Its steps were read at least once. */
  loaded: boolean
}

interface Reader {
  state: SubagentSteps
  /** Each step's latest event, by item, in the order the steps started. */
  events: Map<string, ChatEvent>
  after: number
  /** The subagent as the conversation shows it now. */
  agent: ActivityArtifact
  users: number
  running: boolean
  timer?: ReturnType<typeof setTimeout>
  controller?: AbortController
}

// Steps read in this page, by run and subagent, so reopening one shows them at once.
const readers = shallowReactive(new Map<string, Reader>())

function trimReaders() {
  for (const [id, reader] of readers) {
    if (readers.size <= MAX_SUBAGENTS)
      break
    if (!reader.users)
      readers.delete(id)
  }
}

function key(agent: ActivityArtifact) {
  const subagent = agent.subagent
  return subagent?.chatId && subagent.itemIds?.length && !subagent.delegation ? `${subagent.chatId}:${subagent.itemIds[0]}` : undefined
}

/** The steps read for a subagent, once it was opened. */
export function loadedSteps(agent: ActivityArtifact): SubagentSteps | undefined {
  const id = key(agent)
  return id ? readers.get(id)?.state : undefined
}

export function clearSubagentSteps() {
  for (const reader of readers.values()) {
    clearTimeout(reader.timer)
    reader.controller?.abort()
  }

  readers.clear()
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
}

/** A later event of a step replaces its earlier state; it keeps the time the step started. */
function merge(reader: Reader, events: ChatEvent[]) {
  for (const event of events) {
    const item = record(record(event.payload).item)
    const id = typeof item.id === 'string' && item.id ? `${String(item.parent_id ?? '')}\n${item.id}` : `event:${event.id}`
    const previous = reader.events.get(id)
    const previousItem = record(previous?.payload?.item)
    // Keep a hidden wait's or delegation's start time across polls. Reinsert it
    // at the end so a later failure cannot split steps already being read.
    if (previous && hiddenWorkspaceCall(previous, previousItem))
      reader.events.delete(id)

    // A step read over several polls started at the earliest snapshot read of it.
    const known = previous && (previousItem.started_at ?? previous.createdAt)
    const started = typeof known === 'number' && !(typeof item.started_at === 'number' && item.started_at <= known)
      ? known
      : undefined
    reader.events.set(id, typeof started === 'number'
      ? { ...event, payload: { ...event.payload, item: { ...item, started_at: started } } }
      : event)
  }
}

async function read(reader: Reader, path: string) {
  const subagent = reader.agent.subagent!
  reader.controller?.abort()
  const controller = new AbortController()
  reader.controller = controller
  reader.state.loading = true
  try {
    for (;;) {
      const input: ReadChatActivityInput = {
        chatId: subagent.chatId!,
        parentIds: subagent.itemIds!,
        after: reader.after,
        before: HISTORY_END,
      }
      const page = await api<ChatActivityPage>(`${path.replace(/\/stream$/, '')}/activity`, {
        method: 'POST',
        body: JSON.stringify(input),
        signal: controller.signal,
      })
      const events = await readLargeEvents(path, page.events, controller.signal)
      if (reader.controller !== controller)
        return
      merge(reader, events)
      reader.after = Math.max(reader.after, page.nextAfter)
      if (!page.hasMore)
        break
    }

    reader.state.steps = stepArtifacts([...reader.events.values()])
    reader.state.loaded = true
    reader.state.error = ''
  }
  catch (e) {
    if (reader.controller === controller)
      reader.state.error = e instanceof Error ? e.message : 'Unable to load the steps'
  }
  finally {
    if (reader.controller === controller) {
      reader.state.loading = false
      reader.controller = undefined
    }
  }
}

function schedule(reader: Reader, path: string) {
  clearTimeout(reader.timer)
  reader.timer = undefined
  if (!reader.users || !reader.running)
    return
  // A failed read is tried again, less often, so one lost poll does not freeze the steps.
  reader.timer = setTimeout(async () => {
    reader.timer = undefined
    await read(reader, path)
    schedule(reader, path)
  }, reader.state.error ? STEPS_POLL * 5 : STEPS_POLL)
}

/**
 * Reads the steps of the subagents a reader opens. A subagent that still works is read again
 * every two seconds from where the previous read ended, until it finishes or is closed.
 */
export function useSubagentSteps(agents: () => ActivityArtifact[], running: (agent: ActivityArtifact) => boolean) {
  const path = inject(activityPathKey, null)
  const held = new Map<string, Reader>()

  function open(agent: ActivityArtifact, base: string) {
    const id = key(agent)!
    let reader = readers.get(id)
    if (!reader) {
      reader = {
        state: shallowReactive({
          steps: [],
          loading: false,
          error: '',
          loaded: false,
        }),
        events: new Map(),
        after: 0,
        agent,
        users: 0,
        running: false,
      }
      readers.set(id, reader)
    }

    const wasRunning = reader.running
    reader.agent = agent
    reader.running = running(agent)
    if (!held.has(id)) {
      held.set(id, reader)
      reader.users++
      trimReaders()
      // A reopened subagent continues from the steps read before; a read in progress
      // serves every reader that opened it.
      if (!reader.controller)
        void read(reader, base).then(() => schedule(reader!, base))
      return
    }

    // It finished meanwhile: one last read brings its final steps.
    if (wasRunning && !reader.running) {
      clearTimeout(reader.timer)
      reader.timer = undefined
      void read(reader, base)
    }
    else if (reader.running && !reader.timer && !reader.controller) {
      schedule(reader, base)
    }
  }

  function close(id: string) {
    const reader = held.get(id)
    if (!reader)
      return
    held.delete(id)
    reader.users--
    if (!reader.users) {
      clearTimeout(reader.timer)
      reader.timer = undefined
      reader.controller?.abort()
      reader.controller = undefined
      reader.state.loading = false
      trimReaders()
    }
  }

  watch(() => {
    const base = path?.()
    return base ? agents().map(agent => [key(agent), running(agent), base, agent] as const).filter(([id]) => id) : []
  }, (opened) => {
    const ids = new Set(opened.map(([id]) => id!))
    for (const id of [...held.keys()]) {
      if (!ids.has(id))
        close(id)
    }

    for (const [, , base, agent] of opened)
      open(agent, base)
  }, { immediate: true })
  onScopeDispose(() => [...held.keys()].forEach(close))

  return {
    /** The steps read for this subagent, or nothing while it is not open. */
    of: (agent: ActivityArtifact) => loadedSteps(agent),
    retry(agent: ActivityArtifact) {
      const id = key(agent)
      const reader = id ? held.get(id) : undefined
      const base = path?.()
      if (!reader || !base)
        return
      reader.state.error = ''
      void read(reader, base).then(() => schedule(reader, base))
    },
  }
}
