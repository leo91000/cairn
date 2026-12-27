<script setup lang="ts">
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import {
  computed,
  defineAsyncComponent,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { fileSize, latestArtifacts } from '../../../../packages/contracts/artifacts'
import { deleteChatArtifacts } from '../../../../packages/contracts/generated/deleteChatArtifacts'
import { analytics } from '../analytics'
import { api, notify, state } from '../api'
import {
  codePreviewBytes,
  documentPreviewBytes,
  formatJson,
  parseDelimited,
} from '../artifact-preview'
import { writeClipboard } from '../clipboard'
import {
  deliverableFrameUrl,
  feedDeliverableFrame,
  usercontentOrigin,
} from '../deliverable-frame'
import { artifactIcon, artifactUrl, hasArtifactThumbnail } from '../deliverables'
import { highlight } from '../highlight'
import {
  ArrowDown,
  ChevronLeft,
  ChevronRight,
  Copy,
  FileText,
  Images,
  Link,
  Maximize2,
  Minimize2,
  Play,
  Trash2,
  X,
} from '../icons'
import { inertPage } from '../inert-page'
import { sharedSource } from '../shared-source'
import { iconButton } from '../ui'
import ArtifactGallery from './ArtifactGallery.vue'
import ArtifactImage from './ArtifactImage.vue'
import ArtifactSharing from './ArtifactSharing.vue'
import Icon from './Icon.vue'
import Markdown from './Markdown.vue'
import Modal from './Modal.vue'
import VirtualSelect from './VirtualSelect.vue'

const props = defineProps<{
  items: Deliverable[]
  initial?: string
  conversationGallery?: boolean
  /** The window has room for a file beside the conversation, which stays usable. */
  docked?: boolean
}>()
const emit = defineEmits<{ close: [], beside: [open: boolean], select: [id: string] }>()
const ArtifactPdf = defineAsyncComponent(() => import('./ArtifactPdf.vue'))
const dialog = ref<HTMLDialogElement>()
const viewer = ref<HTMLElement>()
const selected = ref(props.initial ?? '')
// Beside the conversation, another file can be opened from there.
watch(() => props.initial, (initial = '') => {
  if (initial === selected.value)
    return

  selected.value = initial
  trackOpened()
})
watch(selected, id => emit('select', id))

function trackOpened() {
  const item = props.items.find(item => item.id === props.initial) ?? props.items[0]
  analytics.track('artifact_opened', item ? { kind: item.kind } : undefined)
}

const current = computed(() => props.items.find(item => item.id === selected.value))
const latest = computed(() => latestArtifacts(props.items))
const selecting = ref(false)
const checked = ref<string[]>([])
const selection = computed(() => latest.value.filter(item => checked.value.includes(item.id)))
const pending = ref<Deliverable[]>()
const deleting = ref(false)
const deletionError = ref('')

// Reports retain their existing private image URLs. Only chat replies accept artifact: references.
function resolveDocumentImage(id: string, source: 'reference' | 'url') {
  if (source !== 'url')
    return
  return props.items.find(item => item.chatId === current.value?.chatId && item.id === id && item.kind === 'image')
}

function askDelete(files: Deliverable[]) {
  pending.value = files
  deletionError.value = ''
}

async function confirmDelete() {
  const files = pending.value
  if (!files?.length || deleting.value)
    return
  deleting.value = true
  deletionError.value = ''
  try {
    await deleteChatArtifacts(api, {
      chatId: files[0]!.chatId,
      latestArtifactIds: files.map(file => file.id),
    })
    pending.value = undefined
    emit('close')
    notify(files.length === 1 ? 'File deleted.' : `${files.length} files deleted.`)
  }
  catch (e) {
    deletionError.value = (e as Error).message
  }
  finally {
    deleting.value = false
  }
}

const versions = computed(() => props.items.filter(item => item.key === current.value?.key && item.chatId === current.value?.chatId).sort((a, b) => b.version - a.version))
const previousVersion = computed(() => {
  const item = current.value
  if (item?.kind !== 'image')
    return undefined
  return versions.value.find(previous => previous.version === item.version - 1 && previous.kind === 'image')
})
const compare = ref(false)
const split = ref(50)
const image = ref<InstanceType<typeof ArtifactImage>>()
const position = computed(() => latest.value.findIndex(item => item.key === current.value?.key && item.chatId === current.value?.chatId))
const media = computed(() => ['image', 'video', 'audio'].includes(current.value?.kind ?? ''))
const immersive = ref(false)
const strip = ref<HTMLElement>()

function revealCurrent(moveFocus = false) {
  const thumbnail = strip.value?.querySelector<HTMLButtonElement>('[aria-current=true]')
  if (moveFocus && strip.value?.contains(document.activeElement))
    thumbnail?.focus({ preventScroll: true })
  thumbnail?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
}

watch(position, () => revealCurrent(true), { flush: 'post' })
// A hidden strip has no layout. Reveal the active file again once it has
// dimensions, including when rotation makes fewer thumbnails fit.
watch(strip, (element, _, cleanup) => {
  if (!element)
    return
  const observer = new ResizeObserver(() => revealCurrent())
  observer.observe(element)
  cleanup(() => observer.disconnect())
}, { flush: 'post' })
const full = ref(false)
const sharing = ref(false)
// Deleted elsewhere while it was beside the conversation: it leaves without taking over the window.
const lost = ref(false)
const beside = computed(() => !!props.docked && (!!current.value || lost.value) && !full.value && !immersive.value)
watch(current, (value, previous) => {
  if (value || !previous || !selected.value || !props.docked || full.value || immersive.value)
    return

  lost.value = true
  emit('close')
}, { flush: 'sync' })

const content = ref('')
const error = ref('')
const loading = ref(false)
const previousFocus = document.activeElement as HTMLElement | null
const source = ref(false)
const extension = computed(() => current.value?.name.split('.').at(-1)?.toLowerCase() ?? '')
// highlight.js resolves most extensions through its own language aliases.
const language = computed(() => ({
  htm: 'xml',
  vue: 'xml',
  svelte: 'xml',
  cfg: 'ini',
  conf: 'ini',
  jsonl: 'json',
  ndjson: 'json',
  fish: 'bash',
})[extension.value] ?? extension.value)
const rendering = computed(() => {
  if (current.value?.kind !== 'code')
    return undefined
  if (['csv', 'tsv'].includes(extension.value))
    return 'table'
  if (['html', 'htm'].includes(extension.value))
    return 'page'
  return undefined
})
const table = computed(() => rendering.value === 'table' ? parseDelimited(content.value, extension.value === 'tsv' ? '\t' : ',') : undefined)
const pageDocument = computed(() => inertPage(content.value))
const pageFrame = ref<HTMLIFrameElement>()
// One frame name per opened deliverable: re-rendering must not reload the frame.
const pageFrameUrl = ref('')
watch(() => current.value?.id, () => {
  pageFrameUrl.value = usercontentOrigin ? deliverableFrameUrl(usercontentOrigin) : ''
}, { immediate: true })
// Deliverable whose user content frame did not load; it uses the inert preview.
const unavailableFrame = ref('')
watch([pageFrame, content], ([frame, page], _, cleanup) => {
  const id = current.value?.id
  if (frame && usercontentOrigin && id)
    cleanup(feedDeliverableFrame(frame, page, { onUnavailable: () => unavailableFrame.value = id }))
})
const formatted = computed(() => extension.value === 'json' ? formatJson(content.value) : content.value)
// Limit source layout even when the whole HTML page fits in its isolated frame.
const sourceExcerpt = computed(() => rendering.value === 'page' && content.value.length > codePreviewBytes
  ? content.value.slice(0, codePreviewBytes).toWellFormed()
  : undefined)
const html = computed(() => highlight(sourceExcerpt.value ?? formatted.value, language.value))
watch(() => current.value?.id, async (_, __, cleanup) => {
  const item = current.value
  const controller = new AbortController()
  cleanup(() => controller.abort())
  content.value = ''
  error.value = ''
  immersive.value = false
  full.value = false
  sharing.value = false
  compare.value = false
  source.value = false
  loading.value = false
  if (!item || !['markdown', 'code'].includes(item.kind))
    return
  const limit = documentPreviewBytes(item.kind, rendering.value)
  if (item.size > limit) {
    error.value = `This document exceeds the ${fileSize(limit)} preview limit. Download the original to read it.`
    return
  }

  loading.value = true
  try {
    const response = await fetch(artifactUrl(item), { signal: controller.signal })
    if (!response.ok)
      throw new Error('Preview unavailable. Try again or download the original.')
    const text = await response.text()
    if (!controller.signal.aborted)
      content.value = text
  }
  catch (e) {
    if (!controller.signal.aborted)
      error.value = (e as Error).message
  }
  finally {
    if (!controller.signal.aborted)
      loading.value = false
  }
}, { immediate: true })

function navigate(direction: number) {
  if (latest.value.length < 2)
    return

  const index = position.value
  selected.value = latest.value[(index + direction + latest.value.length) % latest.value.length]?.id ?? ''
}

function dismiss() {
  if (immersive.value)
    immersive.value = false
  else if (full.value)
    full.value = false
  else
    emit('close')
}

// Removing the gallery or hiding its toolbar can leave keyboard focus on the
// document body. Keep shortcuts inside this dialog without interrupting inputs.
watch([selected, full, immersive], () => {
  if (full.value || immersive.value || document.activeElement === document.body)
    viewer.value?.focus({ preventScroll: true })
}, { flush: 'post' })

// Without an origin, a browser opens the file's address: a refusal must not replace the page.
const downloadTarget = computed(() => sharedSource.value ? { target: '_blank', rel: 'noopener noreferrer' } : {})

function imageFailed() {
  immersive.value = false
  full.value = false
  error.value = 'Image preview unavailable. Download the original to open it.'
}

async function copySource() {
  try {
    await writeClipboard(content.value)
    notify('Source copied.')
  }
  catch {
    notify(sourceExcerpt.value
      ? 'Could not copy the source. Download the original for the full source.'
      : 'Could not copy the source. Select the text to copy it manually.')
  }
}

function shortcut(event: KeyboardEvent) {
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || !current.value || pending.value)
    return
  if ((event.target as Element).closest('input, textarea, select, video, audio, [role="combobox"], [role="listbox"]'))
    return

  if (event.key === 'Escape' && beside.value) {
    // Beside the conversation the dialog is not modal, so the browser does not cancel it.
    emit('close')
  }
  else if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
    const target = event.target as HTMLElement
    if (latest.value.length < 2 || (target.scrollWidth > target.clientWidth && getComputedStyle(target).overflowX === 'auto'))
      return
    navigate(event.key === 'ArrowRight' ? 1 : -1)
  }
  else if (image.value && ['+', '=', '-', '0'].includes(event.key)) {
    image.value.adjust(event.key === '0' ? 0 : event.key === '-' ? 1 / 1.5 : 1.5)
  }
  else {
    return
  }

  event.preventDefault()
}

// Bars above the workspace, such as a new installation's command, push it down: the file follows.
const workspaceTop = ref(0)
watch(beside, (value, _, cleanup) => {
  const workspace = document.querySelector('.shell')
  if (!value || !workspace)
    return

  const observer = new ResizeObserver(() => workspaceTop.value = workspace.getBoundingClientRect().top)
  observer.observe(workspace)
  cleanup(() => observer.disconnect())
}, { immediate: true })

// The same element serves both places: a file keeps its position when it takes the whole window.
function present() {
  const element = dialog.value
  if (!element)
    return

  const focused = document.activeElement
  if (element.open)
    element.close()
  if (beside.value)
    element.show()
  else
    element.showModal()
  if (focused instanceof HTMLElement && element.contains(focused))
    focused.focus({ preventScroll: true })
  emit('beside', beside.value)
}

watch(beside, present, { flush: 'post' })
onMounted(() => {
  present()
  revealCurrent()
  trackOpened()
})
onBeforeUnmount(() => {
  // Beside the conversation, the focus may already be elsewhere in the workspace: leave it there.
  const restore = !beside.value || dialog.value?.contains(document.activeElement) || document.activeElement === document.body
  emit('beside', false)
  dialog.value?.close()
  if (!restore)
    return
  if (!beside.value) {
    previousFocus?.focus()
    return
  }

  // The panel the file was opened from comes back with this update.
  void nextTick(() => {
    if (!document.activeElement || document.activeElement === document.body)
      previousFocus?.focus()
  })
})
</script>

<template>
  <Teleport to="body">
    <dialog
      ref="dialog"
      class="artifact-viewer fixed m-0 bg-canvas p-0 text-ink backdrop:bg-black/60"
      :class="beside
        ? 'inset-auto right-5.5 bottom-5.5 z-20 h-auto max-h-none w-(--file-width) max-w-none overflow-hidden rounded-[20px] border border-line bg-surface shadow-pop'
        : ['inset-0 h-dvh max-h-dvh w-screen max-w-full border-0', { 'scheme-dark': media }]"
      :style="beside ? { top: `calc(${workspaceTop}px + var(--spacing) * 5.5)` } : undefined"
      aria-label="Deliverables viewer"
      @cancel.prevent="dismiss"
      @keydown="shortcut"
    >
      <div ref="viewer" tabindex="-1" class="flex h-full min-h-0 flex-col outline-none">
        <header v-show="!immersive && !full" class="flex min-w-0 shrink-0 items-center gap-3 px-6 py-3 tablet:flex-wrap tablet:gap-1 phone:px-2 phone:py-2" :class="{ 'flex-wrap gap-1! border-b border-line px-4!': beside }">
          <button
            v-if="current"
            :class="iconButton"
            aria-label="All deliverables"
            @click="selected = ''"
          >
            <Icon :name="Images" :size="18" />
          </button>
          <div class="min-w-0 flex-1">
            <h2 class="m-0! truncate text-base!">
              {{ current?.title ?? 'Files' }}
              <span v-if="current && versions.length === 1 && !rendering" class="ml-1 rounded bg-hover px-1.5 py-0.5 text-2xs font-medium text-muted">v{{ current.version }}</span>
            </h2><p class="m-0! mt-1! truncate text-xs text-muted">
              {{ current ? `${current.name} · ${fileSize(current.size)}` : `${latest.length} deliverables` }}
            </p>
          </div>
          <div v-if="current && (versions.length > 1 || rendering)" class="flex shrink-0 items-center gap-2 tablet:order-last tablet:w-full" :class="{ 'order-last w-full': beside }">
            <VirtualSelect
              v-if="versions.length > 1"
              v-model="selected"
              class="w-32! min-w-0!"
              label="Version"
              hide-label
              compact
              :options="versions.map(item => ({ value: item.id, label: `Version ${item.version}` }))"
            />
            <span v-else class="rounded-md bg-hover px-2 py-1 text-xs text-muted">v{{ current.version }}</span>
            <button
              v-if="previousVersion"
              class="rounded-md px-3 py-2 text-xs hover:bg-hover"
              :class="{ 'bg-hover text-accent': compare }"
              :aria-pressed="compare"
              @click="compare = !compare"
            >
              Compare
            </button>
            <button
              v-if="rendering && !loading && !error"
              class="rounded-md px-3 py-2 text-xs hover:bg-hover"
              :class="{ 'bg-hover text-accent': source }"
              :aria-pressed="source"
              @click="source = !source"
            >
              Source
            </button>
            <button
              v-if="rendering === 'page' && source"
              :class="iconButton"
              title="Copy source"
              aria-label="Copy source"
              @click="copySource"
            >
              <Icon :name="Copy" />
            </button>
          </div>
          <button
            v-if="current && state.installationRole === 'owner'"
            :class="iconButton"
            aria-label="Delete file"
            title="Delete file and all versions"
            @click="askDelete(versions.slice(0, 1))"
          >
            <Icon :name="Trash2" :size="16" class="hover:text-danger" />
          </button>
          <button
            v-if="current && !sharedSource"
            :class="iconButton"
            aria-label="Share file"
            :aria-expanded="sharing"
            @click="sharing = !sharing"
          >
            <Icon :name="Link" :size="18" />
          </button>
          <a
            v-if="current"
            :href="artifactUrl(current, 'download')"
            :download="current.name"
            v-bind="downloadTarget"
            :class="iconButton"
            aria-label="Download original"
          ><Icon :name="ArrowDown" :size="19" /></a>
          <button
            v-if="current"
            class="phone:hidden"
            :class="[iconButton]"
            aria-label="Fullscreen preview"
            @click="full = !full"
          >
            <Icon :name="Maximize2" :size="18" />
          </button>
          <button :class="iconButton" aria-label="Close viewer" @click="emit('close')">
            <Icon :name="X" :size="20" />
          </button>
        </header>
        <button
          v-if="full && !immersive"
          class="absolute top-3 right-4 z-10 rounded-full border border-line bg-raised p-3 shadow"
          aria-label="Exit fullscreen"
          @click="full = false"
        >
          <Icon :name="Minimize2" />
        </button>
        <div v-if="conversationGallery && state.installationRole === 'owner' && !current && latest.length" class="flex flex-wrap items-center gap-2 border-b border-line px-5 py-2 text-sm phone:px-3">
          <button class="rounded-md px-3 py-2 hover:bg-hover" @click="selecting = !selecting; checked = []">
            {{ selecting ? 'Cancel selection' : 'Select files' }}
          </button>
          <button
            v-if="selecting"
            class="rounded-md px-3 py-2 text-danger hover:bg-hover disabled:opacity-50"
            :disabled="!selection.length"
            @click="askDelete(selection)"
          >
            Delete selected ({{ selection.length }})
          </button>
          <button v-else class="ml-auto rounded-md px-3 py-2 text-danger hover:bg-hover" @click="askDelete(latest)">
            Clear artifacts
          </button>
        </div>
        <Modal v-if="pending" :title="pending.length === 1 ? 'Delete file?' : `Delete ${pending.length} files?`" @close="!deleting && (pending = undefined)">
          <div class="space-y-4 p-5 text-sm">
            <p v-if="pending.length === 1" class="wrap-anywhere font-semibold">
              {{ pending[0]!.title }}
            </p>
            <p>All versions will be permanently deleted and public links revoked. The conversation will be kept.</p>
            <p v-if="deletionError" role="alert" class="text-danger">
              {{ deletionError }}
            </p>
            <div class="flex justify-end gap-3">
              <button :disabled="deleting" class="rounded-lg px-4 py-2 hover:bg-hover" @click="pending = undefined">
                Cancel
              </button>
              <button :disabled="deleting" class="rounded-lg bg-danger px-4 py-2 text-on-danger disabled:opacity-50" @click="confirmDelete">
                {{ deleting ? 'Deleting…' : 'Delete permanently' }}
              </button>
            </div>
          </div>
        </Modal>
        <p
          v-if="state.toast && !beside"
          role="status"
          aria-live="polite"
          class="m-0! shrink-0 border-y border-line px-5 py-2 text-xs text-muted"
        >
          {{ state.toast }}
        </p>
        <ArtifactSharing v-if="current && sharing && !full && !immersive" :key="current.id" :item="current" />
        <div
          :key="current?.id"
          class="min-h-0 flex-1 overscroll-contain"
          :class="media && !compare ? 'overflow-hidden' : 'overflow-auto px-6 py-4 phone:px-3 phone:py-3'"
        >
          <p v-if="!latest.length" role="status" class="text-sm text-muted">
            No files remain in this conversation.
          </p>
          <ArtifactGallery
            v-else-if="!current"
            v-model:checked="checked"
            :selecting="selecting"
            :items="latest"
            @open="selected = $event.id"
          />
          <template v-else>
            <p v-if="loading" role="status" class="text-sm text-muted">
              Loading document…
            </p>
            <p v-else-if="error" role="alert" class="text-sm text-muted">
              {{ error }}
            </p>
            <div v-else-if="compare && previousVersion" class="flex h-full flex-col items-center justify-center">
              <div class="relative flex min-h-0 max-w-full justify-center overflow-hidden rounded-lg">
                <img :src="artifactUrl(current)" :alt="`Version ${current.version}`" class="block max-h-full max-w-full object-contain">
                <img
                  :src="artifactUrl(previousVersion)"
                  :alt="`Version ${previousVersion.version}`"
                  class="absolute inset-0 size-full object-contain"
                  :style="{ clipPath: `inset(0 ${100 - split}% 0 0)` }"
                >
                <span class="pointer-events-none absolute inset-y-0 w-0.5 bg-white shadow" :style="{ left: `${split}%` }" />
              </div>
              <label class="mt-4! flex! w-full max-w-xl shrink-0 flex-row! items-center gap-3 text-xs"><span>v{{ previousVersion.version }}</span><input
                v-model.number="split"
                type="range"
                min="0"
                max="100"
                aria-label="Comparison position"
                class="min-w-0 flex-1 accent-accent"
              ><span>v{{ current.version }}</span></label>
            </div>
            <ArtifactImage
              v-else-if="current.kind === 'image'"
              ref="image"
              :title="current.title"
              :url="artifactUrl(current)"
              :immersive="immersive || full"
              @navigate="navigate"
              @toggle="full ? full = false : immersive = !immersive"
              @close="emit('close')"
              @error="imageFailed"
            />
            <video
              v-else-if="current.kind === 'video'"
              :src="artifactUrl(current)"
              :poster="current.previewStatus === 'ready' ? artifactUrl(current, 'preview') : undefined"
              controls
              playsinline
              preload="metadata"
              :aria-label="current.title"
              class="size-full object-contain"
              @error="error = 'Your browser cannot play this format. Download the original to open it.'"
            />
            <div v-else-if="current.kind === 'audio'" class="flex size-full overflow-auto p-4">
              <div class="m-auto flex w-full min-w-0 max-w-lg shrink-0 flex-col items-center gap-4 rounded-2xl border border-line bg-surface px-6 py-8 shadow-lg short:gap-1 short:py-2">
                <Icon :name="Play" :size="36" class="text-accent short:hidden" />
                <h3 class="max-w-full text-center wrap-anywhere">
                  {{ current.title }}
                </h3>
                <span class="text-xs text-muted">{{ current.name.split('.').at(-1)?.toUpperCase() }} · {{ fileSize(current.size) }}</span>
                <audio
                  :src="artifactUrl(current)"
                  controls
                  preload="metadata"
                  :aria-label="current.title"
                  class="w-full"
                  @error="error = 'Your browser cannot play this format. Download the original to open it.'"
                />
              </div>
            </div>
            <ArtifactPdf
              v-else-if="current.kind === 'pdf'"
              :url="artifactUrl(current)"
              :title="current.title"
            />
            <article v-else-if="current.kind === 'markdown'" class="mx-auto max-w-3xl rounded-xl bg-surface p-8 phone:p-4">
              <Markdown :content="content" :resolve-artifact="resolveDocumentImage" />
            </article>
            <div
              v-else-if="table && !source"
              tabindex="0"
              role="region"
              aria-label="Table preview"
              class="max-h-full overflow-auto rounded-lg border border-line bg-surface"
            >
              <table class="min-w-full border-collapse text-xs" :aria-label="current.title">
                <thead v-if="table.rows.length" class="sticky top-0 bg-surface">
                  <tr>
                    <th
                      v-for="column in table.columns"
                      :key="column"
                      scope="col"
                      class="border-b border-line px-3 py-2 text-left font-semibold whitespace-nowrap"
                    >
                      {{ table.rows[0]![column - 1] }}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  <tr v-for="(row, index) in table.rows.slice(1)" :key="index" class="even:bg-surface/50">
                    <td v-for="column in table.columns" :key="column" class="border-b border-line/60 px-3 py-1.5 align-top whitespace-pre-wrap">
                      {{ row[column - 1] }}
                    </td>
                  </tr>
                </tbody>
              </table>
              <p v-if="table.truncated" class="m-0! px-3 py-2 text-xs text-muted">
                Preview limited to {{ table.rows.length }} rows and {{ table.columns }} columns. Download the original to see everything.
              </p>
            </div>
            <iframe
              v-else-if="rendering === 'page' && !source && usercontentOrigin && unavailableFrame !== current.id"
              ref="pageFrame"
              :src="pageFrameUrl"
              sandbox="allow-scripts allow-forms"
              referrerpolicy="no-referrer"
              :title="current.title"
              class="block size-full rounded-lg border border-line bg-white"
            />
            <iframe
              v-else-if="rendering === 'page' && !source"
              :srcdoc="pageDocument"
              sandbox=""
              referrerpolicy="no-referrer"
              :title="current.title"
              class="block size-full rounded-lg border border-line bg-white"
            />
            <div v-else-if="current.kind === 'code'" class="mx-auto max-w-6xl">
              <p v-if="sourceExcerpt" class="text-sm text-muted">
                Showing a source excerpt. Copy or download for the full source.
              </p>
              <pre class="overflow-x-auto rounded-xl bg-inset p-5 whitespace-pre-wrap wrap-anywhere text-sm leading-relaxed phone:p-3"><code v-html="html" /></pre>
            </div>
            <div v-else class="mx-auto flex min-h-full max-w-md flex-col items-center justify-center gap-4 text-center">
              <Icon :name="FileText" :size="44" class="text-accent" /><p class="max-w-full text-sm wrap-anywhere text-muted">
                {{ current.name }} · {{ fileSize(current.size) }}
              </p><a
                :href="artifactUrl(current, 'download')"
                :download="current.name"
                v-bind="downloadTarget"
                class="rounded-lg bg-brand px-4 py-2 text-sm text-on-brand"
              >Download original</a>
            </div>
          </template>
        </div>
        <footer
          v-if="current && latest.length > 1"
          v-show="!immersive && !full"
          class="flex shrink-0 items-center justify-center gap-3 px-5 py-2 phone:gap-1 phone:px-1"
          :class="{ 'gap-1! border-t border-line px-2!': beside }"
        >
          <button :class="iconButton" aria-label="Previous file" @click="navigate(-1)">
            <Icon :name="ChevronLeft" />
          </button>
          <div ref="strip" :class="beside ? 'flex-1 gap-2' : 'max-w-3xl gap-3'" class="flex min-w-0 items-center overflow-x-auto p-1.5 [scrollbar-width:none]">
            <button
              v-for="(file, index) in latest"
              :key="file.id"
              :aria-current="position === index"
              :aria-label="`View ${file.title}`"
              :title="file.title"
              class="shrink-0"
              :class="beside
                ? 'flex h-8.5 max-w-44 items-center gap-2 rounded-xl border border-line bg-surface px-3 text-xs font-semibold text-ink hover:bg-hover aria-current:border-accent aria-current:bg-soft aria-current:text-accent'
                : 'flex h-12 w-16 flex-col items-center justify-center overflow-hidden rounded-lg border border-line bg-raised text-muted opacity-75 hover:opacity-100 aria-current:opacity-100 aria-current:ring-2 aria-current:ring-accent aria-current:ring-offset-2 aria-current:ring-offset-canvas phone:w-12'"
              @click="selected = file.id"
            >
              <template v-if="beside">
                <Icon :name="artifactIcon(file)" :size="15" class="shrink-0" />
                <span class="truncate">{{ file.title }}</span>
              </template>
              <img
                v-else-if="hasArtifactThumbnail(file)"
                :src="artifactUrl(file, file.previewStatus === 'ready' ? 'preview' : undefined)"
                alt=""
                loading="lazy"
                class="size-full object-cover"
              >
              <template v-else>
                <Icon :name="artifactIcon(file)" />
                <span class="max-w-full truncate px-1 text-[10px] uppercase">{{ file.name.split('.').at(-1) }}</span>
              </template>
            </button>
          </div>
          <button :class="iconButton" aria-label="Next file" @click="navigate(1)">
            <Icon :name="ChevronRight" />
          </button>
          <span v-if="!beside" class="shrink-0 text-xs text-muted tabular-nums phone:hidden">{{ position + 1 }} / {{ latest.length }}</span>
        </footer>
      </div>
    </dialog>
  </Teleport>
</template>
