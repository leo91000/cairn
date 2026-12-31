<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { TimelineEntry } from '../../../../packages/contracts/live'
import type {
  Annotation,
  ReviewFile,
  ReviewLine,
  Revision,
} from '../code-review'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { api } from '../api'
import {
  comparisonAttempt,
  comparisonSummary,
  groupReviewFiles,
  reviewFileDetails,
  reviewProjects,
  reviewSession,
  reviewTitles,
  reviewTurns,
  reviewTurnTitle,
} from '../code-review'
import { guardChatInput } from '../guard-chat-input'
import {
  Check,
  FileCode,
  ListFilter,
  MessageSquare,
  RefreshCw,
  Trash2,
} from '../icons'
import { iconButton } from '../ui'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import ReviewCode from './ReviewCode.vue'
import ReviewLines from './ReviewLines.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ chat: Chat, timeline: TimelineEntry[] }>()
const emit = defineEmits<{ close: [] }>()
const url = `/chats/${encodeURIComponent(props.chat.id)}/review`
const {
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
} = reviewSession((body, signal) => api(url, { method: 'POST', body: JSON.stringify(body), signal }))

const selected = computed(() => review.value?.revision)
const projects = computed(() => reviewProjects(revisions.value))
const repository = computed(() => revisions.value.filter(item => item.projectId === selected.value?.projectId))
const turns = computed(() => reviewTurns(repository.value))
const comparisons = computed(() => repository.value.filter(item => item.turnId === selected.value?.turnId))
const latest = computed(() => repository.value.find(item => item.kind === selected.value?.kind))
const titles = computed(() => reviewTitles(props.chat, props.timeline))
const kinds = {
  turn: 'Turn',
  local: 'Uncommitted',
  branch: 'Branch',
  commit: 'Commit',
}
const time = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

function label(item: Revision) {
  const title = reviewTurnTitle(item.turnId, titles.value)
  const date = time.format(new Date(item.createdAt))
  return [title, date, comparisonSummary(item)].filter(Boolean).join(' · ')
}

function selectProject(id: string) {
  const candidates = revisions.value.filter(item => item.projectId === id)
  const sameTurn = candidates.find(item => item.turnId === selected.value?.turnId && item.kind === selected.value?.kind)
  void refresh((sameTurn ?? reviewTurns(candidates)[0])?.revision)
}

const view = ref<'files' | 'diff' | 'drafts' | 'guide'>('diff')
const filter = ref('')
const unreadOnly = ref(false)
const folders = computed(() => groupReviewFiles(review.value?.files ?? [], filter.value, unreadOnly.value))
const drafts = computed(() => Map.groupBy(review.value?.drafts ?? [], draft => draft.path))
const annotated = computed(() => new Set((drafts.value.get(file.value?.path ?? '') ?? [])
  .filter(note => !note.stale)
  .map(note => note.side + note.line)))
const readCount = computed(() => review.value?.files.filter(file => file.read).length)
const sent = ref(false)
const annotation = ref<(Annotation & { excerpt: string, revision: string })>()
const field = ref<HTMLTextAreaElement>()

watch(view, (section) => {
  if (section !== 'guide')
    invalidateGuide()
})

watch(() => selected.value?.revision, () => {
  view.value = 'diff'
  filter.value = ''
  unreadOnly.value = false
  annotation.value = undefined
  sent.value = false
})

function choose(item: ReviewFile) {
  view.value = 'diff'
  if (item.path !== file.value?.path)
    void showFile(item)
}

function annotate(side: Annotation['side'], row: ReviewLine) {
  const line = side === 'old' ? row.oldLine : row.newLine
  if (!provisional.value && line && file.value && selected.value) {
    annotation.value = {
      revision: selected.value.revision,
      id: crypto.randomUUID(),
      path: file.value.path,
      side,
      line,
      excerpt: row.text,
      comment: '',
    }
  }
}

// Only a change of content should assign a new id. The same saved input
// can be retried if the first response was lost on a connection change.
function updateComment(event: Event) {
  if (!annotation.value || !(event.target instanceof HTMLTextAreaElement))
    return

  // Store the sanitized value in the same listener. A notification from
  // the input guard can cause Vue to render before a second listener runs.
  guardChatInput(event)
  if (annotation.value.comment === event.target.value)
    return

  annotation.value.comment = event.target.value
  annotation.value.id = crypto.randomUUID()
}

async function save() {
  const draft = annotation.value
  if (!draft || draft.revision !== selected.value?.revision)
    return

  const {
    id,
    path,
    side,
    line,
    comment,
  } = draft
  if (await write({
    action: 'draft',
    id,
    path,
    side,
    line,
    comment: comment.trim(),
  })) {
    sent.value = false
    annotation.value = undefined
  }
}

async function send() {
  if (review.value && await write({ action: 'send', version: review.value.version })) {
    sent.value = true
    analytics.track('code_review_sent')
  }
}

async function requestGuide() {
  if (await generateGuide())
    analytics.track('code_review_guided')
}

function onFocus() {
  void refresh()
}

onMounted(() => {
  analytics.track('code_review_opened')
  window.addEventListener('focus', onFocus)
})
onBeforeUnmount(() => {
  window.removeEventListener('focus', onFocus)
  dispose()
})
watch([
  () => props.chat.revision,
  () => props.chat.execution?.status,
  () => props.chat.finishedAt,
], () => { void refresh() }, { immediate: true })
</script>

<template>
  <Modal title="Review changes" workbench @close="emit('close')">
    <div class="flex min-h-0 flex-1 flex-col overflow-y-auto text-sm">
      <div class="flex shrink-0 items-center gap-2 border-b border-line px-5 py-3 phone:grid phone:grid-cols-[minmax(0,1fr)_auto] phone:px-3">
        <template v-if="selected">
          <select
            class="min-w-0 w-1/4 phone:w-full"
            aria-label="Repository"
            :value="selected.projectId"
            :disabled="busy"
            @change="selectProject(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="[id, name] in projects" :key="id" :value="id">
              {{ name }}
            </option>
          </select>
          <select
            class="min-w-0 flex-1 phone:col-span-2 phone:row-start-2"
            aria-label="Turn"
            :value="turns.find(item => item.turnId === selected?.turnId)?.revision"
            :disabled="busy"
            @change="refresh(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="item in turns" :key="item.turnId" :value="item.revision">
              {{ label(item) }}
            </option>
          </select>
          <select
            class="min-w-0 w-1/4 phone:col-span-2 phone:row-start-3 phone:w-full"
            aria-label="Comparison"
            :value="selected.revision"
            :disabled="busy"
            @change="refresh(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="item in comparisons" :key="item.revision" :value="item.revision">
              {{ kinds[item.kind] }}{{ comparisonAttempt(item, comparisons) }} · {{ comparisonSummary(item) }}
            </option>
          </select>
        </template>
        <span v-else class="flex-1" role="status">
          {{ loading ? 'Looking for changes…' : error ? 'Review unavailable' : 'No review snapshots yet. Check again after a turn in a Git project.' }}
        </span>
        <button
          :class="iconButton"
          aria-label="Refresh review"
          :disabled="busy"
          @click="refresh()"
        >
          <Icon :name="RefreshCw" :size="16" :class="{ 'animate-spin': loading }" />
        </button>
      </div>
      <p v-if="error && !annotation" role="alert" class="shrink-0 bg-danger-surface px-5 py-3 text-danger">
        {{ error }}
      </p>
      <p v-if="needsRefresh && !annotation" class="shrink-0 bg-warning-surface px-5 py-2 text-warning">
        Refresh this review before saving changes or sending comments.
      </p>
      <template v-if="review && selected">
        <div class="max-h-32 shrink-0 overflow-auto border-b border-line px-5 py-2 text-xs text-muted phone:px-3">
          <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span class="font-semibold text-ink">{{ selected.status === 'partial' ? 'Capture in progress' : `Turn ${selected.status}` }}</span>
            <code v-if="selected.base || selected.head" :title="[selected.base, selected.head].filter(Boolean).join(' → ')">
              {{ selected.base?.slice(0, 10) || 'Unknown base' }} → {{ selected.head?.slice(0, 10) || 'Working tree' }}
            </code>
            <progress
              v-if="review.files.length"
              class="review-progress h-1.5 w-16 overflow-hidden rounded-full"
              aria-label="Files read"
              :value="readCount"
              :max="review.files.length"
            />
            <span v-if="review.files.length" class="tabular-nums">{{ readCount }}/{{ review.files.length }} read</span>
            <template v-if="!review.latest && latest && latest.revision !== selected.revision">
              <strong class="text-warning">Earlier revision</strong>
              <button
                class="font-semibold text-accent underline"
                :disabled="busy"
                @click="refresh(latest.revision)"
              >
                Open latest
              </button>
            </template>
            <strong v-else-if="!review.latest && !provisional && selected.base && selected.head" class="text-warning">Incomplete capture</strong>
          </div>
          <p v-for="(warning, index) in selected.warnings" :key="index" class="mt-1 wrap-anywhere text-warning">
            {{ warning }}
          </p>
        </div>

        <div v-if="(!selected.head || !selected.base) && !review.drafts.length && view !== 'drafts'" class="p-5" role="status">
          <h3 class="font-semibold text-ink">
            {{ provisional ? 'Waiting for the first comparison' : 'Comparison unavailable' }}
          </h3>
          <p v-if="provisional" class="mt-1 text-muted">
            Refresh after the next capture to see changes.
          </p>
          <p v-else class="mt-1 text-muted">
            {{ comparisons.some(item => item.base && item.head) ? 'Choose another comparison for this turn.' : 'Refreshing reloads saved captures. It cannot recover a missing comparison.' }}
          </p>
        </div>
        <div v-else class="flex min-h-60 flex-1 flex-col">
          <div class="flex shrink-0 gap-1 border-b border-line px-4 py-2 phone:px-2" role="group" aria-label="Review sections">
            <button
              v-if="review.files.length"
              class="section-button"
              :aria-pressed="view === 'files'"
              @click="view = 'files'"
            >
              Files
            </button>
            <button class="section-button" :aria-pressed="view === 'diff'" @click="view = 'diff'">
              Diff
            </button>
            <button class="section-button" :aria-pressed="view === 'drafts'" @click="view = 'drafts'">
              Drafts ({{ review.drafts.length }})
            </button>
            <button class="section-button" :aria-pressed="view === 'guide'" @click="view = 'guide'">
              Guide
            </button>
          </div>
          <div class="flex min-h-0 flex-1">
            <aside
              v-show="review.files.length && (view === 'files' || view === 'diff')"
              class="flex min-h-0 w-full flex-col overflow-auto overscroll-contain bg-canvas"
              :class="{ 'file-sidebar': view === 'diff' }"
              aria-label="Changed files"
            >
              <div class="sticky top-0 z-1 flex items-center gap-1 bg-canvas p-2">
                <input
                  v-model="filter"
                  class="min-w-0 flex-1"
                  type="search"
                  aria-label="Filter files"
                  placeholder="Filter files"
                >
                <button
                  :aria-pressed="unreadOnly"
                  class="flex min-h-10 items-center gap-1 rounded-lg px-2 text-xs font-semibold text-muted hover:bg-hover aria-pressed:bg-soft aria-pressed:text-accent"
                  @click="unreadOnly = !unreadOnly"
                >
                  <Icon :name="ListFilter" :size="14" /> Unread
                </button>
              </div>
              <div v-memo="[folders, file?.path, drafts]" class="px-2 pb-3">
                <p v-if="!folders.length" class="px-2 text-muted">
                  {{ unreadOnly && readCount === review.files.length ? 'All files read.' : filter ? 'No matching paths.' : 'No files to show.' }}
                </p>
                <details v-for="[folder, files] in folders" :key="folder" open>
                  <summary class="cursor-pointer px-2 py-2 text-xs font-semibold wrap-anywhere whitespace-pre-wrap text-muted">
                    {{ folder || 'Repository root' }}
                  </summary>
                  <button
                    v-for="item in files"
                    :key="item.path"
                    :aria-label="item.path"
                    :aria-pressed="file?.path === item.path"
                    class="flex min-h-10 w-full items-center gap-2 rounded-lg px-2 py-2 text-left text-xs hover:bg-hover aria-pressed:bg-soft aria-pressed:text-accent phone:min-h-11"
                    @click="choose(item)"
                  >
                    <Icon :name="item.read ? Check : FileCode" :size="14" :class="{ 'text-success': item.read }" />
                    <span class="min-w-0 flex-1 wrap-anywhere whitespace-pre-wrap" :class="{ 'text-muted': item.read }">{{ item.path.slice(folder.length) }}</span>
                    <span v-if="drafts.has(item.path)" class="flex items-center gap-1 rounded bg-soft px-1 text-accent" title="Drafts">
                      <Icon :name="MessageSquare" :size="12" />{{ drafts.get(item.path)?.length }}
                    </span>
                    <span v-if="item.binary">Binary</span>
                    <span v-else class="flex shrink-0 gap-1 font-mono tabular-nums">
                      <span class="text-success">+{{ item.added }}</span>
                      <span class="text-danger">−{{ item.removed }}</span>
                    </span>
                  </button>
                </details>
              </div>
            </aside>

            <section v-if="view === 'diff'" class="flex min-h-0 min-w-0 flex-1 flex-col" aria-label="File diff">
              <p v-if="!file" class="p-5 text-muted">
                {{ comparisonSummary(selected) }}
              </p>
              <template v-else>
                <div class="flex max-h-32 shrink-0 items-center gap-2 overflow-auto border-b border-line px-4 py-3">
                  <div class="min-w-0 flex-1">
                    <code class="wrap-anywhere whitespace-pre-wrap">{{ file.oldPath ? `${file.oldPath} → ` : '' }}{{ file.path }}</code>
                    <p class="text-xs text-muted">
                      {{ reviewFileDetails(file) }} <span v-if="file.truncated" class="text-warning">· Truncated diff</span>
                    </p>
                  </div>
                  <UiButton size="small" :disabled="!canWrite" @click="write({ action: 'mark', path: file.path, read: !file.read })">
                    {{ file.read ? 'Mark unread' : 'Mark read' }}
                  </UiButton>
                </div>
                <div :key="JSON.stringify([selected.revision, file.path, offsets.at(-1)])" class="min-h-0 flex-1 overflow-auto overscroll-contain bg-inset py-3">
                  <p v-if="reading" class="px-4 text-muted" role="status">
                    Loading diff…
                  </p>
                  <p v-else-if="file.binary" class="px-4 text-muted">
                    Binary file. No line preview available.
                  </p>
                  <UiButton v-else-if="!page" class="ml-4" @click="showFile(file, offsets)">
                    Retry diff
                  </UiButton>
                  <p v-else-if="!page.lines.length" class="px-4 text-muted">
                    No line preview available.
                  </p>
                  <template v-else>
                    <p class="sticky left-0 mb-2 px-4 text-xs text-muted">
                      {{ provisional ? 'This preview can still change. Wait until the turn ends to add comments.' : 'Choose an old or new line number to add a draft.' }}
                    </p>
                    <ReviewLines
                      :path="file.path"
                      :lines="page.lines"
                      :disabled="busy || provisional"
                      :annotated="annotated"
                      @annotate="annotate"
                    />
                  </template>
                </div>
                <div v-if="offsets.length > 1 || page?.nextOffset != null" class="flex shrink-0 items-center justify-between border-t border-line px-4 py-2">
                  <UiButton size="small" :disabled="reading || offsets.length === 1" @click="showFile(file, offsets.slice(0, -1))">
                    Previous lines
                  </UiButton>
                  <span class="text-xs text-muted">Page {{ offsets.length }}</span>
                  <UiButton size="small" :disabled="page?.nextOffset == null" @click="page?.nextOffset != null && showFile(file, [...offsets, page.nextOffset])">
                    Next lines
                  </UiButton>
                </div>
              </template>
            </section>

            <section v-else-if="view === 'drafts'" class="flex min-h-0 w-full flex-col" aria-label="Review drafts">
              <div class="min-h-0 flex-1 overflow-auto p-5">
                <p class="text-muted" role="status">
                  {{ sent && !review.drafts.length ? 'Review sent to the agent.' : 'Only you can see these drafts. Send them together as one message in this conversation.' }}
                </p>
                <UiButton v-if="sent && !review.drafts.length" class="mt-4" @click="emit('close')">
                  Back to conversation
                </UiButton>
                <article v-for="draft in review.drafts" :key="draft.id" class="mt-4 rounded-xl border border-line bg-canvas p-4 phone:p-3">
                  <div class="flex items-start gap-3">
                    <div class="min-w-0 flex-1">
                      <code class="wrap-anywhere whitespace-pre-wrap">{{ draft.path }} · {{ draft.side }} line {{ draft.line }}</code>
                      <strong v-if="draft.stale" class="ml-2 text-warning">Outdated</strong>
                      <span v-else-if="draft.moved" class="ml-2 text-muted">Repositioned</span>
                      <pre class="my-2 rounded-lg bg-inset p-3 text-xs wrap-anywhere whitespace-pre-wrap"><ReviewCode :path="draft.path" :text="draft.excerpt" /></pre>
                      <p class="wrap-anywhere whitespace-pre-wrap">
                        {{ draft.comment }}
                      </p>
                    </div>
                    <button
                      :class="iconButton"
                      :disabled="!canWrite"
                      :aria-label="`Remove draft on ${draft.path} ${draft.side} line ${draft.line}`"
                      @click="write({ action: 'remove', id: draft.id })"
                    >
                      <Icon :name="Trash2" :size="16" />
                    </button>
                  </div>
                </article>
              </div>
              <div v-if="!sent || review.drafts.length" class="flex shrink-0 flex-wrap items-center justify-end gap-3 border-t border-line p-4">
                <span v-if="!current" class="text-warning">A verified latest revision is required to send.</span>
                <span v-else-if="review.drafts.some(item => item.stale)" class="text-warning">Remove outdated drafts before sending.</span>
                <UiButton variant="primary" :disabled="!canSend" @click="send">
                  Send review ({{ review.drafts.length }})
                </UiButton>
              </div>
            </section>

            <section v-else-if="view === 'guide'" class="min-h-0 w-full overflow-auto p-5" aria-label="Review guide">
              <p v-if="!current" class="text-warning">
                A guide requires the latest verified revision.
              </p>
              <pre v-else-if="guide" class="font-sans wrap-anywhere whitespace-pre-wrap">{{ guide }}</pre>
              <UiButton v-else :disabled="guiding || busy" @click="requestGuide">
                {{ guiding ? 'Preparing guide…' : 'Generate review guide' }}
              </UiButton>
            </section>
          </div>
        </div>
      </template>
    </div>
  </Modal>
  <Modal
    v-if="annotation"
    title="Add review comment"
    :initial-focus="() => field"
    @close="annotation = undefined"
  >
    <form class="grid min-w-0 gap-3 p-5" @submit.prevent="save">
      <code class="wrap-anywhere whitespace-pre-wrap">{{ annotation.path }} · {{ annotation.side }} line {{ annotation.line }}</code>
      <pre class="max-h-32 overflow-auto rounded-lg bg-inset p-3 text-xs whitespace-pre-wrap wrap-anywhere"><ReviewCode :path="annotation.path" :text="annotation.excerpt" /></pre>
      <label>Comment
        <textarea
          ref="field"
          :value="annotation.comment"
          :disabled="writing"
          rows="4"
          required
          @paste.capture="guardChatInput"
          @input="updateComment"
        />
      </label>
      <p v-if="error" role="alert" class="text-sm text-danger">
        {{ error }}
      </p>
      <div v-if="needsRefresh" class="flex flex-wrap items-center justify-between gap-2 text-sm text-warning">
        <span>Refresh to verify the original revision before saving.</span>
        <UiButton size="small" :disabled="busy" @click="refresh()">
          Refresh review
        </UiButton>
      </div>
      <p v-else-if="!review?.latest" class="text-sm text-warning">
        A newer revision is available. This comment will be saved on the original revision.
      </p>
      <div class="flex justify-end gap-2">
        <UiButton @click="annotation = undefined">
          Cancel
        </UiButton>
        <UiButton type="submit" variant="primary" :disabled="!canWrite || !annotation.comment.trim()">
          Save draft
        </UiButton>
      </div>
    </form>
  </Modal>
</template>

<style scoped>
.review-progress {
  appearance: none;
  background: var(--color-line);
}
.review-progress::-webkit-progress-bar { background: var(--color-line); }
.review-progress::-webkit-progress-value { background: var(--color-accent); }
.review-progress::-moz-progress-bar { background: var(--color-accent); }
.section-button {
  border-radius: 8px;
  padding: 8px 12px;
  min-height: 36px;
  font-weight: 600;
  color: var(--color-muted);
}
.section-button[aria-pressed="true"] {
  background: var(--color-soft);
  color: var(--color-accent);
}
.file-sidebar {
  width: clamp(235px, 26%, 350px);
  border-right: 1px solid var(--color-line);
}
@media (max-width: 760px) {
  .file-sidebar { display: none; }
  .section-button { flex: 1; min-height: 44px; padding: 6px; }
}
</style>
