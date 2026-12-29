import { computed, ref, shallowRef } from 'vue'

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

export function groupReviewFiles(files: ReviewFile[], filter: string) {
  const groups = new Map<string, ReviewFile[]>()
  const query = filter.trim().toLowerCase()
  for (const file of files) {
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
  return revisions.find(item => item.turnId === turn?.turnId && item.kind === 'turn' && item.count)
    ?? turn ?? revisions[0]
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
  const busy = computed(() => loading.value || writing.value)
  const current = computed(() => !!(review.value?.latest && review.value.revision.status !== 'partial'
    && review.value.revision.base && review.value.revision.head))
  const canSend = computed(() => !busy.value && current.value && !!review.value?.drafts.length
    && !review.value.drafts.some(draft => draft.stale))
  let disposed = false
  let mutation = new AbortController()
  let metadata = new AbortController()
  let diff = new AbortController()
  let guideRequest = new AbortController()
  let refreshNeeded = false

  function invalidateGuide() {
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
          ?? initialRevision(list.revisions)?.revision
      }

      if (!selected) {
        clearSelection()
        return
      }

      const result = await request<Review>({ action: 'open', revision: selected }, signal)
      if (signal.aborted)
        return
      if (selected !== previous)
        clearSelection()

      review.value = result
      if (!file.value && result.files.length)
        void showFile(result.files.find(item => !item.read) ?? result.files[0]!)
    }
    catch (e) {
      if (!signal.aborted) {
        clearSelection()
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
    if (busy.value || !revision || disposed || (body.action === 'send' && !canSend.value))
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
      if (!current.value)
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

  async function generateGuide() {
    if (busy.value || guiding.value || !current.value || !review.value)
      return false

    const revision = review.value.revision.revision
    invalidateGuide()
    guideRequest = new AbortController()
    const { signal } = guideRequest
    guiding.value = true
    error.value = ''
    try {
      const result = await request<{ guide: string, revision: Revision }>({ action: 'guide', revision }, signal)
      if (signal.aborted || result.revision.revision !== revision)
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
      if (!signal.aborted)
        guiding.value = false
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
    busy,
    reading,
    guiding,
    canSend,
    current,
    refresh,
    showFile,
    write,
    generateGuide,
    dispose,
  }
}
