import type { Chat } from '../../../packages/contracts/chats'
import type { TimelineEntry } from '../../../packages/contracts/live'
import { computed, ref, shallowRef } from 'vue'
import { questionAnswerText } from './question-answer'
import { reviewPreview } from './sent-review'

export interface Revision {
  revision: string
  projectId: string
  projectName: string
  turnId: string
  kind: 'turn' | 'local' | 'branch' | 'commit'
  status: string
  createdAt: string
  head?: string | null
  base?: string | null
  warnings: string[]
  count: number
}

export interface ReviewFile {
  path: string
  oldPath?: string | null
  oldMode?: string | null
  newMode?: string | null
  oldNoNewline?: boolean
  newNoNewline?: boolean
  kind: string
  added: number
  removed: number
  binary: boolean
  truncated: boolean
  read: boolean
}

export interface ReviewLine {
  oldLine?: number | null
  newLine?: number | null
  text: string
}

export interface Annotation {
  path: string
  side: 'old' | 'new'
  line: number
  comment: string
  id: string
}

export interface Review {
  revision: Revision
  files: ReviewFile[]
  drafts: Array<Annotation & { excerpt: string, stale: boolean, moved: boolean }>
  version: string
  latest: boolean
}

interface DiffPage {
  lines: ReviewLine[]
  nextOffset?: number | null
}

type Write = { action: 'mark', path: string, read: boolean }
  | ({ action: 'draft' } & Annotation)
  | { action: 'remove', id: string }
  | { action: 'send', version: string }

type Request = { action: 'list' }
  | { action: 'open' | 'guide', revision: string }
  | {
    action: 'file'
    revision: string
    path: string
    offset: number
  }
  | (Write & { revision: string })

// Delivered messages can leave the queue. Use the already loaded timeline
// cards for their labels without fetching history to populate the selector.
export function reviewTitles(chat: Pick<Chat, 'id' | 'messages'>, timeline: readonly TimelineEntry[]) {
  const titles = new Map(chat.messages.map(message => [message.id, reviewPreview(questionAnswerText(message.text, message.questionId)).trim().slice(0, 60)]))
  for (const { chatId, content } of timeline) {
    if (chatId === chat.id && content.kind === 'userMessage' && content.messageId && !titles.get(content.messageId))
      titles.set(content.messageId, reviewPreview(questionAnswerText(content.text, content.questionId)).trim().slice(0, 60))
  }

  return titles
}

export function reviewFileDetails({
  kind,
  oldMode,
  newMode,
  oldNoNewline,
  newNoNewline,
}: ReviewFile) {
  const details = [kind]
  if (oldMode && newMode && oldMode !== newMode)
    details.push(`Mode ${oldMode} → ${newMode}`)
  else if (oldMode && !newMode)
    details.push(`Old mode ${oldMode}`)
  else if (newMode && !oldMode)
    details.push(`New mode ${newMode}`)

  if (oldNoNewline && newNoNewline)
    details.push('No final newline on either side')
  else if (oldNoNewline)
    details.push('No final newline on the old side')
  else if (newNoNewline)
    details.push('No final newline on the new side')

  return details.join(' · ')
}

export function reviewProjects(revisions: readonly Revision[]) {
  const projects = new Map(revisions.map(item => [item.projectId, item.projectName]))
  const counts = new Map<string, number>()
  for (const name of projects.values())
    counts.set(name, (counts.get(name) ?? 0) + 1)

  for (const [id, name] of projects) {
    if (counts.get(name)! > 1)
      projects.set(id, `${name} · ${id.slice(0, 8)}`)
  }

  return projects
}

// The catalogue is newest first. A retention boundary may leave a turn
// without its net comparison. Keep its remaining snapshots reachable.
export function reviewTurns(revisions: readonly Revision[]) {
  return [...Map.groupBy(revisions, item => item.turnId).values()].map(group => group.find(item => item.kind === 'turn') ?? group[0]!)
}

export function reviewTurnTitle(turnId: string, titles: ReadonlyMap<string, string>) {
  return titles.get(turnId) || `Turn ${turnId.slice(0, 8)}`
}

export function comparisonSummary(item: Revision) {
  if (!item.base || !item.head)
    return item.status === 'partial' ? 'Capture in progress' : 'Unavailable'

  const incomplete = item.warnings.some(warning =>
    warning !== 'Opened during this turn. Compared against the initial checkout commit.'
    && warning !== 'Unchanged upstream imports excluded.')
  const files = item.count ? `${item.count} ${item.count === 1 ? 'file' : 'files'}` : ''
  if (incomplete)
    return files ? `${files} · Check warnings` : 'Check warnings'
  return files || 'No changes detected'
}

export function comparisonAttempt(item: Revision, choices: readonly Revision[]) {
  const attempts = choices.filter(choice => choice.kind === item.kind)
  if (attempts.length < 2)
    return ''
  return ` · Attempt ${attempts.length - attempts.indexOf(item)}`
}

export function groupReviewFiles(files: ReviewFile[], filter: string, unreadOnly = false) {
  const groups = new Map<string, ReviewFile[]>()
  const query = filter.trim().toLowerCase()
  for (const file of files) {
    if (unreadOnly && file.read)
      continue
    if (query && ![file.path, file.oldPath].some(name => name?.toLowerCase().includes(query)))
      continue

    const folder = file.path.slice(0, file.path.lastIndexOf('/') + 1)
    if (!groups.has(folder))
      groups.set(folder, [])
    groups.get(folder)!.push(file)
  }

  return [...groups]
}

// Prefer changes in the latest turn over a second project with no edits.
// Never present a different turn just because its patch is larger.
function initialRevision(revisions: Revision[]) {
  const turn = revisions.find(item => item.kind === 'turn')
  const seen = new Set<string>()
  for (const item of revisions) {
    if (item.kind !== 'turn' || item.turnId !== turn?.turnId || seen.has(item.projectId))
      continue
    seen.add(item.projectId)
    if (item.count)
      return item
  }

  return turn ?? revisions[0]
}

export function reviewSession(request: <T>(body: Request, signal: AbortSignal) => Promise<T>) {
  const revisions = shallowRef<Revision[]>([])
  const review = shallowRef<Review>()
  const guide = ref('')
  const page = shallowRef<DiffPage>()
  const path = ref('')
  const offsets = ref<number[]>([0])
  const file = computed(() => review.value?.files.find(file => file.path === path.value))
  const error = ref('')
  const loading = ref(false)
  const reading = ref(false)
  const writing = ref(false)
  const guiding = ref(false)
  const needsRefresh = ref(false)
  const busy = computed(() => loading.value || writing.value)
  const canWrite = computed(() => !!review.value && !busy.value && !needsRefresh.value)
  const provisional = computed(() => review.value?.revision.status === 'partial')
  const current = computed(() => !!(review.value?.latest && !needsRefresh.value && !provisional.value
    && review.value.revision.base && review.value.revision.head))
  const canSend = computed(() => canWrite.value && current.value && !!review.value?.drafts.length
    && !review.value.drafts.some(draft => draft.stale))
  let disposed = false
  let mutation = new AbortController()
  let metadata = new AbortController()
  let diff = new AbortController()
  let guideRequest = new AbortController()
  let guideTimer: ReturnType<typeof setTimeout> | undefined
  let refreshNeeded = false

  function invalidateGuide() {
    clearTimeout(guideTimer)
    guideRequest.abort()
    guiding.value = false
    guide.value = ''
  }

  function clearSelection() {
    diff.abort()
    reading.value = false
    page.value = undefined
    path.value = ''
    review.value = undefined
    needsRefresh.value = false
    invalidateGuide()
  }

  function clear() {
    mutation.abort()
    metadata.abort()
    clearSelection()
    revisions.value = []
    loading.value = false
  }

  function dispose() {
    disposed = true
    clear()
  }

  function fail(e: unknown) {
    error.value = (e as Error).message || 'Connection interrupted. Refresh to check your saved review.'
    const status = (e as { status?: number }).status
    if (status === 401 || status === 403 || status === 404)
      clear()
  }

  // Keep only the visible page, including for large diffs. A late reply for
  // another path or a previous page cannot change the active coordinates.
  async function showFile(selected: ReviewFile, history = [0]) {
    const revision = review.value?.revision.revision
    if (!revision || disposed)
      return

    diff.abort()
    diff = new AbortController()
    const { signal } = diff
    error.value = ''
    path.value = selected.path
    offsets.value = history
    page.value = undefined
    reading.value = !selected.binary
    if (selected.binary)
      return

    try {
      const result = await request<DiffPage>({
        action: 'file',
        revision,
        path: selected.path,
        offset: history.at(-1)!,
      }, signal)
      if (!signal.aborted)
        page.value = result
    }
    catch (e) {
      if (!signal.aborted)
        fail(e)
    }
    finally {
      if (!signal.aborted)
        reading.value = false
    }
  }

  // Live updates keep the selected immutable revision. A newer one never
  // silently moves an in-progress annotation to a different patch.
  async function refresh(selected?: string) {
    invalidateGuide()
    if (disposed)
      return

    if (writing.value) {
      refreshNeeded = true
      return
    }

    metadata.abort()
    metadata = new AbortController()
    const { signal } = metadata
    const previous = review.value?.revision.revision
    if (selected && previous !== selected)
      clearSelection()

    loading.value = true
    error.value = ''
    try {
      if (!selected) {
        const list = await request<{ revisions: Revision[] }>({ action: 'list' }, signal)
        if (signal.aborted)
          return

        revisions.value = list.revisions
        selected = list.revisions.find(item => item.revision === previous)?.revision
        if (!selected) {
          // A successful catalogue may remove the current project's grant.
          clearSelection()
          selected = initialRevision(list.revisions)?.revision
        }
      }

      if (!selected) {
        clearSelection()
        return
      }

      const result = await request<Review>({ action: 'open', revision: selected }, signal)
      if (signal.aborted)
        return
      if (result.revision.revision !== selected)
        throw new Error('Review revision changed. Refresh to try again.')

      needsRefresh.value = false
      review.value = result
      if (!file.value && result.files.length)
        void showFile(result.files.find(item => !item.read) ?? result.files[0]!)
    }
    catch (e) {
      if (!signal.aborted) {
        // A transient failure must leave the user's editor, retry identity
        // and original anchor together. Access errors still clear everything.
        needsRefresh.value = !!review.value
        fail(e)
      }
    }
    finally {
      if (!signal.aborted)
        loading.value = false
    }
  }

  async function write(body: Write) {
    const revision = review.value?.revision.revision
    if (!canWrite.value || !revision || disposed)
      return false
    if ((body.action === 'send' && !canSend.value) || (body.action === 'draft' && provisional.value))
      return false

    mutation = new AbortController()
    const { signal } = mutation
    writing.value = true
    error.value = ''
    try {
      const result = await request<Review>({ ...body, revision }, signal)
      if (signal.aborted)
        return false
      review.value = result
      if (body.action === 'mark' || !current.value)
        invalidateGuide()
      return true
    }
    catch (e) {
      if (!signal.aborted)
        fail(e)
      return false
    }
    finally {
      writing.value = false
      if (refreshNeeded) {
        refreshNeeded = false
        void refresh()
      }
    }
  }

  // A provisional capture can supersede a guide without changing the chat.
  // Read only the catalogue, newest first, and leave the open patch untouched
  // while the same comparison is still current.
  async function verifyGuide(target: Revision, signal: AbortSignal) {
    try {
      const list = await request<{ revisions: Revision[] }>({ action: 'list' }, AbortSignal.any([signal, AbortSignal.timeout(10000)]))
      if (signal.aborted)
        return false

      const latest = list.revisions.find(item => item.projectId === target.projectId && item.kind === target.kind)
      if (latest?.revision === target.revision)
        return true

      revisions.value = list.revisions
      if (review.value && list.revisions.some(item => item.revision === target.revision)) {
        review.value = { ...review.value, latest: false }
        invalidateGuide()
      }
      else {
        clearSelection()
        error.value = 'This review is no longer available. Refresh to choose another revision.'
      }
    }
    catch (e) {
      if (!signal.aborted) {
        invalidateGuide()
        fail(e)
      }
    }

    return false
  }

  function monitorGuide(target: Revision, signal: AbortSignal) {
    guideTimer = setTimeout(async () => {
      if (await verifyGuide(target, signal) && !signal.aborted)
        monitorGuide(target, signal)
    }, 5000)
  }

  async function generateGuide() {
    if (busy.value || guiding.value || !current.value || !review.value)
      return false

    const target = review.value.revision
    const revision = target.revision
    invalidateGuide()
    guideRequest = new AbortController()
    const { signal } = guideRequest
    guiding.value = true
    error.value = ''
    monitorGuide(target, signal)
    try {
      const result = await request<{ guide: string, revision: Revision }>({ action: 'guide', revision }, signal)
      if (signal.aborted || result.revision.revision !== revision)
        return false

      // Check after generation as well. A newer capture can have arrived
      // between the guide's transaction and delivery of its response.
      if (!await verifyGuide(target, signal) || signal.aborted)
        return false
      guide.value = result.guide
      return true
    }
    catch (e) {
      if (!signal.aborted)
        fail(e)
      return false
    }
    finally {
      if (!signal.aborted) {
        guiding.value = false
        if (!guide.value)
          invalidateGuide()
      }
    }
  }

  return {
    revisions,
    review,
    file,
    page,
    guide,
    offsets,
    error,
    loading,
    writing,
    needsRefresh,
    canWrite,
    busy,
    reading,
    guiding,
    canSend,
    provisional,
    current,
    refresh,
    showFile,
    write,
    generateGuide,
    invalidateGuide,
    dispose,
  }
}
