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
  groupReviewFiles,
  reviewFileDetails,
  reviewProjects,
  reviewSession,
  reviewTitles,
} from '../code-review'
import { guardChatInput } from '../guard-chat-input'
import {
  Check,
  FileCode,
  RefreshCw,
  Trash2,
} from '../icons'
import { iconButton } from '../ui'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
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
const comparisons = computed(() => revisions.value.filter(item => item.projectId === selected.value?.projectId))
const latest = computed(() => comparisons.value.find(item => item.kind === selected.value?.kind))
const titles = computed(() => reviewTitles(props.chat, props.timeline))
const kinds = {
  turn: 'Turn',
  local: 'Uncommitted',
  branch: 'Branch',
  commit: 'Commit',
}
const time = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

function label(item: Revision) {
  const title = titles.value.get(item.turnId) || item.turnId.slice(0, 8)
  return `${kinds[item.kind]} · ${time.format(new Date(item.createdAt))} · ${title} · ${item.count} ${item.count === 1 ? 'file' : 'files'}`
}

function selectProject(id: string) {
  const candidates = revisions.value.filter(item => item.projectId === id)
  const sameTurn = candidates.find(item => item.turnId === selected.value?.turnId && item.kind === selected.value?.kind)
  void refresh((sameTurn ?? candidates[0])?.revision)
}

const view = ref<'files' | 'diff' | 'drafts' | 'guide'>('diff')
const filter = ref('')
const folders = computed(() => groupReviewFiles(review.value?.files ?? [], filter.value))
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
            class="w-1/4 phone:w-full"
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
            class="flex-1 phone:col-span-2 phone:row-start-2"
            aria-label="Turn and comparison"
            :value="selected.revision"
            :disabled="busy"
            @change="refresh(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="item in comparisons" :key="item.revision" :value="item.revision">
              {{ label(item) }}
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
            <span class="font-semibold capitalize text-ink">{{ selected.status }}</span>
            <code v-if="selected.base || selected.head" :title="[selected.base, selected.head].filter(Boolean).join(' → ')">
              {{ selected.base?.slice(0, 10) || 'Unknown base' }} → {{ selected.head?.slice(0, 10) || 'Working tree' }}
            </code>
            <span class="tabular-nums">{{ readCount }}/{{ review.files.length }} read</span>
            <template v-if="!review.latest">
              <strong class="text-warning">{{ provisional ? 'Capture in progress' : 'Earlier revision' }}</strong>
              <button
                v-if="latest && latest.revision !== selected.revision"
                class="font-semibold text-accent underline"
                :disabled="busy"
                @click="refresh(latest.revision)"
              >
                Open latest
              </button>
            </template>
          </div>
          <p v-for="(warning, index) in selected.warnings" :key="index" class="mt-1 wrap-anywhere text-warning">
            {{ warning }}
          </p>
        </div>

        <div class="flex min-h-60 flex-1 flex-col">
          <div class="flex shrink-0 gap-1 border-b border-line px-4 py-2 phone:px-2" role="group" aria-label="Review sections">
            <button class="section-button" :aria-pressed="view === 'files'" @click="view = 'files'">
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
              v-show="view === 'files' || view === 'diff'"
              class="flex min-h-0 w-full flex-col overflow-auto overscroll-contain bg-canvas"
              :class="{ 'file-sidebar': view === 'diff' }"
              aria-label="Changed files"
            >
              <div class="sticky top-0 z-1 bg-canvas p-3">
                <input
                  v-model="filter"
                  type="search"
                  aria-label="Filter files"
                  placeholder="Filter files"
                >
              </div>
              <div class="px-2 pb-3">
                <p v-if="!folders.length" class="px-2 text-muted">
                  {{ filter ? 'No matching paths.' : 'No files to show.' }}
                </p>
                <details v-for="[folder, files] in folders" :key="folder" open>
                  <summary class="cursor-pointer px-2 py-2 text-xs font-semibold wrap-anywhere text-muted">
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
                    <span class="min-w-0 flex-1 wrap-anywhere" :class="{ 'text-muted': item.read }">{{ item.path.slice(folder.length) }}</span>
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
                No file changes to display for this comparison.
              </p>
              <template v-else>
                <div class="flex max-h-32 shrink-0 items-center gap-2 overflow-auto border-b border-line px-4 py-3">
                  <div class="min-w-0 flex-1">
                    <code>{{ file.oldPath ? `${file.oldPath} → ` : '' }}{{ file.path }}</code>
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
                    <div class="min-w-max font-mono text-xs">
                      <template v-for="(row, index) in page.lines" :key="index">
                        <div
                          v-if="index && row.oldLine && page.lines[index - 1].oldLine && row.oldLine !== page.lines[index - 1].oldLine! + 1"
                          class="border-y border-line bg-variant px-4 py-1 text-muted"
                        >
                          …
                        </div>
                        <div
                          class="flex min-h-7 items-stretch leading-7 phone:min-h-10 phone:leading-10"
                          :class="row.oldLine == null ? 'bg-success-surface text-success' : row.newLine == null ? 'bg-danger-surface text-danger' : 'text-ink'"
                        >
                          <button
                            v-for="side in (['old', 'new'] as const)"
                            :key="side"
                            :aria-label="row[`${side}Line`] ? `Comment on ${side} line ${row[`${side}Line`]}` : undefined"
                            :aria-hidden="!row[`${side}Line`]"
                            :disabled="busy || provisional || !row[`${side}Line`]"
                            class="w-15 shrink-0 border-r border-line text-center select-none enabled:hover:bg-primary enabled:hover:text-on-primary focus-visible:-outline-offset-2"
                            @click="annotate(side, row)"
                          >
                            {{ row[`${side}Line`] }}
                          </button>
                          <span class="w-7 shrink-0 text-center select-none">{{ row.oldLine == null ? '+' : row.newLine == null ? '−' : '' }}</span>
                          <span class="pr-4 whitespace-pre">{{ row.text }}</span>
                        </div>
                      </template>
                    </div>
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
                <article v-for="draft in review.drafts" :key="draft.id" class="mt-4 border-t border-line pt-4">
                  <div class="flex items-start gap-3">
                    <div class="min-w-0 flex-1">
                      <code>{{ draft.path }} · {{ draft.side }} line {{ draft.line }}</code>
                      <strong v-if="draft.stale" class="ml-2 text-warning">Outdated</strong>
                      <span v-else-if="draft.moved" class="ml-2 text-muted">Repositioned</span>
                      <pre class="my-2 rounded-lg bg-inset p-3 text-xs wrap-anywhere whitespace-pre-wrap">{{ draft.excerpt }}</pre>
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
              <div class="flex shrink-0 flex-wrap items-center justify-end gap-3 border-t border-line p-4">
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
      <code>{{ annotation.path }} · {{ annotation.side }} line {{ annotation.line }}</code>
      <pre class="max-h-32 overflow-auto rounded-lg bg-inset p-3 text-xs whitespace-pre-wrap wrap-anywhere">{{ annotation.excerpt }}</pre>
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
