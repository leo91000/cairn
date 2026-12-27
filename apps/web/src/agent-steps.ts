import type { ActivityArtifact } from './activity'

export const STEP_PAGE_SIZE = 30
// Opening one read step mounts the detail cards for all of its calls.
const MAX_READS_PER_STEP = 30

function settledRead(item: ActivityArtifact) {
  return item.kind === 'read' && item.status !== 'error' && item.status !== 'running' && item.statusLabel !== 'Stopped'
}

// Read steps use nonnegative page indices. The edges of an unopened run
// keep outside reads separate without splitting the calls inside it.
const FOLD_START = -1
const FOLD_END = -2

function sameReadStep(left: number | null, right: number | null) {
  if (left === FOLD_END || right === FOLD_START)
    return false
  return (left === FOLD_START ? null : left) === (right === FOLD_END ? null : right)
}

function endOfStep(artifacts: ActivityArtifact[], start: number, membership?: Map<string, number | null>) {
  let end = start + 1
  if (settledRead(artifacts[start]!)) {
    while (end < artifacts.length && end - start < MAX_READS_PER_STEP && settledRead(artifacts[end]!)) {
      const previous = membership?.get(eventAnchor(artifacts[end - 1]!)) ?? null
      const next = membership?.get(eventAnchor(artifacts[end]!)) ?? null
      if (!sameReadStep(previous, next))
        break
      end++
    }
  }

  return end
}

/** Count collapsed steps without allocating details, file lists or output lines. */
export function stepCounts(artifacts: ActivityArtifact[]) {
  let count = 0
  let failures = 0
  for (let index = 0; index < artifacts.length; index = endOfStep(artifacts, index)) {
    count++
    if (artifacts[index]!.status === 'error')
      failures++
  }

  return { count, failures }
}

/** One line of the agent's timeline; consecutive reads fold into a single step. Mirrors Android's AgentSteps.kt. */
export interface AgentStep {
  id: string
  items: ActivityArtifact[]
  title: string
  detail: string
  failed: boolean
  running: boolean
  stopped: boolean
}

/** Anchor pages and sheets to persisted events, even across a prepend or a folded run opening. */
export function eventAnchor(item: ActivityArtifact) {
  return item.sourceIds?.at(-1) ?? item.id
}

/** A folded row can later be replaced by all of its calls at the same slot. */
export function captureOrder(items: ActivityArtifact[]) {
  const positions = new Map<string, number>()
  const runs = new Map<string, string>()
  items.forEach((item, index) => {
    positions.set(eventAnchor(item), index)
    if (item.folded)
      runs.set(`${item.folded.chatId}:${item.folded.first}`, eventAnchor(item))
  })
  return { positions, runs }
}

/**
 * Restore the order seen by the reader if older starts moved known calls.
 * New items retain their slots, so interleaved arrivals can still be deferred.
 * The normal append path needs neither a copy nor a sort.
 */
export function readingOrder(items: ActivityArtifact[], { positions: order, runs }: ReturnType<typeof captureOrder>) {
  if (!order.size)
    return items

  function position(item: ActivityArtifact) {
    if (!item.sourceIds)
      return order.get(item.id)
    for (const id of item.sourceIds) {
      const index = order.get(id)
      if (index !== undefined)
        return index
    }
  }

  let previous = -1
  for (const item of items) {
    const index = position(item)
    if (index === undefined)
      continue
    if (index < previous) {
      // Move each unfolded run as one unit. Its saved position belongs
      // to the last call, while the other calls have no individual slot.
      const indices = new Map(items.map((call, i) => [eventAnchor(call), i]))
      const slots: { index?: number, calls: ActivityArtifact[] }[] = []
      for (let first = 0; first < items.length;) {
        const endId = runs.get(eventAnchor(items[first]!))
        const last = endId ? indices.get(endId) ?? first : first
        const end = Math.max(first, last)
        slots.push({ index: position(items[end]!), calls: items.slice(first, end + 1) })
        first = end + 1
      }

      const known = slots.filter(slot => slot.index !== undefined).sort((a, b) => a.index! - b.index!)
      let next = 0
      return slots.flatMap(slot => slot.index === undefined ? slot.calls : known[next++]!.calls)
    }

    previous = index
  }

  return items
}

/** Capture at most one page. Older starts can reorder parallel calls, including both edges. */
export function pageMembers(steps: AgentStep[]) {
  const members = new Map<string, number | null>()
  steps.forEach((step, index) => {
    for (const item of step.items) {
      if (item.folded) {
        members.set(`${item.folded.chatId}:${item.folded.first}`, FOLD_START)
        members.set(eventAnchor(item), FOLD_END)
      }
      else {
        members.set(eventAnchor(item), settledRead(item) ? index : null)
      }
    }
  })
  return members
}

/** Use the full surviving span, even if the last visible call moved to the front. */
export function pageRange(steps: AgentStep[], members: ReadonlyMap<string, number | null>) {
  const belongs = (step: AgentStep) => step.items.some(item =>
    item.sourceIds?.some(id => members.has(id)) ?? members.has(item.id))
  const last = steps.findLastIndex(belongs)
  const end = last < 0 ? steps.length : last + 1
  const first = last < 0 ? 0 : steps.findIndex(belongs)
  return { start: Math.max(first, end - STEP_PAGE_SIZE), end }
}

/**
 * Defer parallel calls inserted inside the page, including a completion
 * whose start was never shown. Deliberately unfolded calls belong in place.
 */
export function pendingCalls(items: ActivityArtifact[], members: ReadonlyMap<string, number | null>, hideRunning: boolean, seenThrough = Infinity) {
  const pending: string[] = []
  if (!members.size)
    return pending

  const belongs = (item: ActivityArtifact) => (item.sourceIds ?? [item.id]).some(id => members.has(id))
  const last = items.findLastIndex(belongs)
  let inside = false
  let unfolding = false
  for (let index = 0; index < last; index++) {
    const item = items[index]!
    const id = eventAnchor(item)
    if (belongs(item)) {
      inside = true
      unfolding = members.get(id) === FOLD_START && !item.folded
    }
    // Loading an older start can move a live completion ahead of the entire page.
    else if ((item.eventId ?? 0) > seenThrough || (inside && !unfolding) || (hideRunning && item.status === 'running')) {
      pending.push(item.sourceIds?.[0] ?? item.id)
    }
  }

  return pending
}

/** Refresh near the current position, keeping the earliest deferred call on screen. */
export function updatePageEnd(steps: AgentStep[], members: ReadonlyMap<string, number | null>, pending: ReadonlySet<string>) {
  const { end } = pageRange(steps, members)
  const first = steps.findIndex(step => step.items.some(item =>
    (item.sourceIds ?? [item.id]).some(id => pending.has(id))))
  return first < 0 ? end : Math.min(Math.max(end, first + 1), first + STEP_PAGE_SIZE)
}

function matchesEvent(item: ActivityArtifact, anchor: string) {
  // A folded run represents both page edges until its individual calls arrive.
  if (item.folded && anchor === `${item.folded.chatId}:${item.folded.first}`)
    return true
  return item.sourceIds?.includes(anchor) ?? item.id === anchor
}

export function stepIndex(steps: AgentStep[], anchor: string | null) {
  if (anchor === null)
    return -1
  return steps.findLastIndex(step => step.items.some(item => matchesEvent(item, anchor)))
}

/** Keep the cards in the order the reader opened them, even if a prepend splits the step. */
export function sheetStep(selected: AgentStep, current: AgentStep, artifacts: ActivityArtifact[]) {
  if (selected.items.length === 1)
    return current
  const latest = new Map(artifacts.map(item => [eventAnchor(item), item]))
  return { ...selected, items: selected.items.map(item => latest.get(eventAnchor(item)) ?? item) }
}

const fileName = (path: string) => path.split('/').at(-1) ?? path
const isRunning = (artifact: ActivityArtifact) => artifact.status === 'running'

export function agentSteps(artifacts: ActivityArtifact[], membership?: Map<string, number | null>): AgentStep[] {
  const steps: AgentStep[] = []
  const step = (items: ActivityArtifact[], title: string, detail: string): AgentStep => ({
    id: items[0]!.id,
    items,
    title,
    detail,
    failed: items.some(item => item.status === 'error'),
    running: items.some(isRunning),
    stopped: items.some(item => item.statusLabel === 'Stopped'),
  })
  let index = 0
  while (index < artifacts.length) {
    const artifact = artifacts[index]!
    if (settledRead(artifact)) {
      const end = endOfStep(artifacts, index, membership)
      const group = artifacts.slice(index, end)
      const paths = [...new Set(group.flatMap(item => item.files.map(file => file.path)))]
      const names = paths.map(fileName)
      const labels = new Set(names).size === paths.length ? names : paths
      const title = paths.length === 1 ? 'Read 1 file' : `Read ${paths.length} files`
      steps.push(step(group, group.length > 1 ? title : artifact.title, labels.join(' · ')))
      index = end
      continue
    }

    const firstLine = () => artifact.blocks.map(block => block.code).join('\n').split('\n').find(line => line.trim()) ?? ''
    const detail = artifact.kind === 'files'
      ? artifact.files.map(file => fileName(file.path)).join(' · ') || artifact.subtitle
      : artifact.kind === 'thinking'
        ? firstLine()
        // A session notice without a subtitle carries its message in its text, as in ChatNotice.
        : artifact.kind === 'notice' ? artifact.subtitle || firstLine() : artifact.command || artifact.subtitle
    steps.push(step([artifact], artifact.title, detail))
    index++
  }

  return steps
}

/** "Read 2 files, searched once, edited 2 files, ran 1 command". */
export function actionSentence(artifacts: ActivityArtifact[]): string {
  const count = (value: number, one: string, many: string) => value === 1 ? one : many.replace('#', value.toLocaleString())
  // A folded run of finished calls counts its calls by item type.
  const folded = (...types: string[]) => artifacts.reduce((total, item) => total + types.reduce((sum, type) => sum + (item.folded?.kinds[type] ?? 0), 0), 0)
  const parts: string[] = []
  const reads = artifacts.filter(item => item.kind === 'read').reduce((total, item) => total + Math.max(1, item.files.length), 0)
  if (reads)
    parts.push(count(reads, 'read 1 file', 'read # files'))
  const browses = artifacts.filter(item => item.kind === 'browse').length
  if (browses)
    parts.push(count(browses, 'browsed files', 'browsed files # times'))
  const searches = artifacts.filter(item => item.kind === 'search').length + folded('web_search')
  if (searches)
    parts.push(count(searches, 'searched once', 'searched # times'))
  const edits = artifacts.filter(item => item.kind === 'files').reduce((total, item) => total + Math.max(1, item.files.length), 0) + folded('file_change')
  if (edits)
    parts.push(count(edits, 'edited 1 file', 'edited # files'))
  const commands = artifacts.filter(item => item.kind === 'command' || item.kind === 'output').length + folded('command_execution')
  if (commands)
    parts.push(count(commands, 'ran 1 command', 'ran # commands'))
  const tools = artifacts.filter(item => item.kind === 'tool').length + folded('mcp_tool_call', 'collab_tool_call')
  if (tools)
    parts.push(count(tools, 'used 1 tool', 'used # tools'))
  if (artifacts.some(item => item.kind === 'plan'))
    parts.push('updated the plan')
  if (parts.length) {
    const sentence = parts.join(', ')
    return sentence[0]!.toUpperCase() + sentence.slice(1)
  }

  return artifacts.some(item => item.kind === 'thinking' || !!item.folded?.kinds.reasoning) ? 'Thought it through' : 'Followed the run'
}
