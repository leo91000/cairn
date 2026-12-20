import type { ActivityArtifact } from './activity'

export const STEP_PAGE_SIZE = 30
// Opening one read step mounts the detail cards for all of its calls.
const MAX_READS_PER_STEP = 30

function settledRead(item: ActivityArtifact) {
  return item.kind === 'read' && item.status !== 'error' && item.status !== 'running'
}

function endOfStep(artifacts: ActivityArtifact[], start: number, opened: string | null = null, readStarts?: ReadonlySet<string>, readEnds?: ReadonlySet<string>) {
  let end = start + 1
  if (settledRead(artifacts[start]!)) {
    while (end < artifacts.length && end - start < MAX_READS_PER_STEP && settledRead(artifacts[end]!)) {
      // A prepend or new read must not change the cards in an open sheet.
      const item = artifacts[end]!
      if (opened !== null && matchesEvent(item, opened))
        break
      if (isBoundary(item, readStarts) || isBoundary(artifacts[end - 1]!, readEnds))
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
}

/** Anchor pages and sheets to persisted events, even across a prepend or a folded run opening. */
export function eventAnchor(item: ActivityArtifact) {
  return item.sourceIds?.at(-1) ?? item.id
}

function isBoundary(item: ActivityArtifact, anchors?: ReadonlySet<string>) {
  return anchors?.size && (item.sourceIds ?? [item.id]).some(id => anchors.has(id))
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

const fileName = (path: string) => path.split('/').at(-1) ?? path
const isRunning = (artifact: ActivityArtifact) => artifact.status === 'running'

export function agentSteps(artifacts: ActivityArtifact[], opened: string | null = null, readStarts?: ReadonlySet<string>, readEnds?: ReadonlySet<string>): AgentStep[] {
  const steps: AgentStep[] = []
  const step = (items: ActivityArtifact[], title: string, detail: string): AgentStep => ({
    id: items[0]!.id,
    items,
    title,
    detail,
    failed: items.some(item => item.status === 'error'),
    running: items.some(isRunning),
  })
  let index = 0
  while (index < artifacts.length) {
    const artifact = artifacts[index]!
    if (settledRead(artifact)) {
      const end = endOfStep(artifacts, index, opened, readStarts, readEnds)
      const group = artifacts.slice(index, end)
      const files = [...new Set(group.flatMap(item => item.files.map(file => fileName(file.path))))]
      steps.push(step(group, group.length > 1 ? `Read ${files.length} files` : artifact.title, files.join(' · ')))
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
