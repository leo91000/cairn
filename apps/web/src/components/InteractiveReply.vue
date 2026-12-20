<script lang="ts">
import type { ReplyActions, ReplyBlock, ReplyValues } from '../interactive-reply'
import type { WorkspaceBlock, WorkspaceOutput, WorkspacePartition } from '../reply-workspace'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  ref,
  shallowRef,
  useId,
  watch,
} from 'vue'
import { routeLocationKey } from 'vue-router'
import { notify, state } from '../api'
import { countReplyEvent, evaluateReply } from '../interactive-reply'
import { decisionChat } from '../reply-decision'
import { exportReply } from '../reply-export'
import { replyIcon } from '../reply-look'
import { claimBlockLink, peekReplyWorkspace } from '../reply-workspace'
import ReplyDecision from './ReplyDecision.vue'
import ReplyNodeView from './ReplyNodeView.vue'
import ReplyWorkspace from './ReplyWorkspace.vue'

function prefersText() {
  try {
    return localStorage.getItem('cairn.reply.textOnly') === 'true'
  }
  catch {
    return false
  }
}

const textOnly = ref(prefersText())

function toggleText() {
  textOnly.value = !textOnly.value
  try {
    localStorage.setItem('cairn.reply.textOnly', String(textOnly.value))
  }
  catch { /* The preference still applies in this tab. */ }
}
</script>

<script setup lang="ts">
const props = defineProps<{
  block: ReplyBlock
  canDraft?: boolean
  streaming?: boolean
  messageId?: string
}>()
const emit = defineEmits<{ draft: [summary: string] }>()
let edits: ReplyValues = {}
let editSource: string | undefined
const undo = shallowRef<ReplyValues[]>([])
const redo = shallowRef<ReplyValues[]>([])
const baselines = shallowRef<{ draft: string, edits: ReplyValues }[]>([])
const selected = ref('')
const modal = ref<HTMLDialogElement>()
const wide = ref(false)
const expandButton = ref<HTMLButtonElement>()
const lost = ref('')
const resetKey = ref(0)
const resetNotice = ref(false)
const collapsed = ref(false)
const region = ref<HTMLElement>()
const preview = shallowRef<ReturnType<typeof evaluateReply>>()
const ready = computed(() => preview.value && 'nodes' in preview.value ? preview.value : null)
const icon = computed(() => replyIcon(ready.value?.nodes))
// The reference the latest "Ask about selection" named, while that selection is shown.
const asked = ref('')
const chatContext = inject(decisionChat, undefined)
const workspaceId = useId()
const workspaceOpen = ref(false)
const workspacePanel = ref<InstanceType<typeof ReplyWorkspace>>()
const highlighted = ref(false)
// The web UI is English unless the document declares a French locale.
const french = typeof document !== 'undefined' && document.documentElement.lang.toLowerCase().startsWith('fr')
const workspacePartition = computed<WorkspacePartition | undefined>(() => {
  const chat = chatContext?.()
  const id = ready.value?.id
  if (!chat?.id || !id || props.streaming)
    return undefined
  return {
    installationId: state.installationId,
    accountId: state.accountId,
    role: state.installationRole,
    chatId: chat.id,
    messageId: props.messageId ?? '',
    blockId: id,
    revision: ready.value!.revision,
  }
})
const workspaceBlock = computed<WorkspaceBlock | undefined>(() => {
  const current = ready.value
  if (!current)
    return undefined
  return {
    id: current.id,
    revision: current.revision,
    source: props.block.source,
    // Every edit replaces the preview, so this reads the edits it was evaluated with.
    values: edits as Record<string, unknown>,
    scenarios: baselines.value.map(scenario => ({ draft: scenario.draft, values: scenario.edits as Record<string, unknown> })),
    anchor: selected.value ? asked.value : '',
    draft: current.draft,
    valid: current.valid,
  }
})

function applySnapshot(snapshot: ReplyValues) {
  edits = snapshot
  editSource = props.block.source
  preview.value = evaluateReply(props.block.source, edits, { memo: {} })
  resetKey.value++
  selected.value = ''
}

function track() {
  undo.value = [...undo.value.slice(-19), edits]
  redo.value = []
  selected.value = ''
}

function travel(back: boolean) {
  const from = back ? undo : redo
  const to = back ? redo : undo
  if (!from.value.length)
    return
  to.value = [...to.value, edits]
  applySnapshot(from.value.at(-1)!)
  from.value = from.value.slice(0, -1)
}

async function expand() {
  wide.value = true
  await nextTick()
  if (modal.value?.isConnected)
    modal.value.showModal()
}

function shrink() {
  modal.value?.close()
  wide.value = false
  nextTick(() => expandButton.value?.focus())
}

onBeforeUnmount(() => modal.value?.close())

function handoff(text: string) {
  if (!props.canDraft || !text || !ready.value)
    return
  modal.value?.close()
  wide.value = false
  selected.value = ''
  countReplyEvent('drafted')
  emit('draft', text)
}

async function download(format: Parameters<typeof exportReply>[3]) {
  if (!ready.value?.valid)
    return
  try {
    await exportReply(props.block.source, edits, ready.value.id, format)
    if (format === 'markdown')
      notify('Markdown copied')
  }
  catch { notify('Unable to export. Try a smaller selection or copy text.') }
}

watch(() => props.block.source, () => {
  undo.value = []
  redo.value = []
  baselines.value = []
  selected.value = ''
}, { flush: 'sync' })

function reset() {
  edits = {}
  editSource = undefined
  resetKey.value++
  resetNotice.value = false
  preview.value = evaluateReply(props.block.source, edits, { memo: {} })
}

// Reuse field edits by block ID as the timeline is revised. Skip reevaluation
// when a streaming revision only appends prose after this block.
watch([() => props.block.source, () => props.block.pending, textOnly], () => {
  if (props.block.pending || textOnly.value) {
    preview.value = undefined
    return
  }

  // A text-only interval or an incomplete stream can skip several revisions.
  // Compare with the last source that actually accepted these values.
  const source = props.block.source
  const corrected = evaluateReply(source, edits, { memo: {}, reconcile: true, previous: editSource !== source ? editSource : undefined })
  if ('error' in corrected && Object.keys(edits).length) {
    countReplyEvent('stale')
    lost.value = Object.keys(edits).join(', ')
    reset()
    resetNotice.value = true
    return
  }

  if ('discarded' in corrected && corrected.discarded) {
    countReplyEvent('stale')
    lost.value = corrected.discarded.join(', ')
    resetNotice.value = true
    for (const key of corrected.discarded)
      delete edits[key]
  }

  if (editSource !== undefined)
    editSource = source
  preview.value = corrected
}, { immediate: true })

watch(preview, (next, old) => {
  if (next && 'error' in next)
    countReplyEvent(next.error.includes('unsupported') ? 'unsupported' : 'invalid')
  if (next && 'nodes' in next && old && 'error' in old)
    countReplyEvent('repaired')
}, { immediate: true })
const actions: ReplyActions = {
  ask(selection) {
    if (!ready.value)
      return
    selected.value = `About ${ready.value.id} · ${ready.value.revision}\n${selection.slice(0, 4000).replace(/[\uD800-\uDBFF]$/u, '')}`
    asked.value = (selection.split('\n')[0] ?? '').slice(0, 512).replace(/[\uD800-\uDBFF]$/u, '')
    nextTick(() => region.value?.querySelector<HTMLElement>('[data-selection-review]')?.focus())
  },
  summary: () => ready.value?.draft ?? '',
  change(id, value, automatic = false) {
    const next = { ...edits, [id]: value }
    const result = evaluateReply(props.block.source, next, { memo: ready.value?.memo ?? {} })
    if ('error' in result) {
      // Keep the last editable view, even when an edit exceeds a block budget.
      resetKey.value++
      notify(`Change not applied. ${result.error}`)
      return
    }

    resetNotice.value = false
    if (!automatic)
      track()
    edits = next
    editSource = props.block.source
    preview.value = result
  },
  raw(id) {
    return edits[id]
  },
  async jump(target) {
    const node = Array.from(region.value!.querySelectorAll<HTMLElement>('[data-reply-node]'))
      .find(el => el.dataset.replyNode === target)
    if (!node)
      return
    // Open enclosing disclosures and select enclosing tabs before moving focus.
    for (let el: HTMLElement | null = node; el && el !== region.value; el = el.parentElement) {
      if (el instanceof HTMLDetailsElement)
        el.open = true
      if (el.hasAttribute('data-panel'))
        el.dispatchEvent(new Event('activate'))
    }

    await nextTick()
    node.focus({ preventScroll: true })
    node.scrollIntoView({ block: 'nearest' })
  },
}

const workspaceShown = computed(() => workspaceOpen.value && !collapsed.value)

function toggleWorkspace() {
  const partition = workspacePartition.value
  if (workspaceShown.value) {
    workspaceOpen.value = false
    if (partition)
      peekReplyWorkspace(partition)?.hide()
  }
  else {
    collapsed.value = false
    workspaceOpen.value = true
  }
}

// Saved values come from the program after its compatibility check. Keep undo available.
function restoreWorkspace(restore: NonNullable<WorkspaceOutput['restore']>) {
  const values = restore.values as ReplyValues
  const result = evaluateReply(props.block.source, values, { memo: {} })
  if ('error' in result) {
    notify(`Change not applied. ${result.error}`)
    return
  }

  track()
  applySnapshot(values)
  baselines.value = restore.scenarios.slice(0, 3).map(scenario => ({ draft: scenario.draft, edits: scenario.values as ReplyValues }))
}

let cancelBlockLink = () => {}
let highlightTimer: ReturnType<typeof setTimeout> | undefined

// Follow a link to this block's workspace, on load or by navigating inside the app.
function followBlockLink(partition: WorkspacePartition) {
  cancelBlockLink()
  cancelBlockLink = claimBlockLink(window.location.href, partition.blockId, () => void openLinkedWorkspace())
}

async function openLinkedWorkspace() {
  collapsed.value = false
  workspaceOpen.value = true
  await nextTick()
  region.value?.scrollIntoView({ block: 'center' })
  workspacePanel.value?.focus()
  highlighted.value = true
  if (highlightTimer)
    clearTimeout(highlightTimer)
  highlightTimer = setTimeout(() => {
    highlighted.value = false
    highlightTimer = undefined
  }, 1600)
}

onBeforeUnmount(() => {
  cancelBlockLink()
  if (highlightTimer)
    clearTimeout(highlightTimer)
})

// Reopen a panel left open before the message list re-rendered, or follow a link to it.
watch(workspacePartition, (partition, previous) => {
  if (!partition || (previous && previous.chatId === partition.chatId && previous.messageId === partition.messageId && previous.blockId === partition.blockId))
    return
  workspaceOpen.value = !!peekReplyWorkspace(partition)?.open
  followBlockLink(partition)
}, { immediate: true })

const route = inject(routeLocationKey, undefined)
watch(() => route?.fullPath, () => {
  if (workspacePartition.value)
    followBlockLink(workspacePartition.value)
})

async function copy() {
  try {
    await navigator.clipboard.writeText(ready.value?.draft || props.block.summary)
    notify('Copied')
  }
  catch {
    notify('Clipboard unavailable. Select the text to copy it.')
  }
}
</script>

<template>
  <dialog
    ref="modal"
    aria-label="Expanded reply"
    class="fixed inset-0 m-auto max-h-[96dvh] w-[min(96vw,72rem)] overflow-auto rounded-card bg-canvas text-ink backdrop:bg-black/50"
    @cancel.prevent="shrink()"
  />
  <Teleport :to="modal" :disabled="!wide || !modal">
    <section
      ref="region"
      data-interactive-reply
      aria-label="Interactive reply"
      class="my-4 min-w-0 overflow-clip rounded-card border border-line bg-surface text-base leading-normal text-ink shadow-soft"
      :class="{ 'ring-2 ring-accent': highlighted }"
      :data-reply-block="ready?.id"
    >
      <div class="flex flex-wrap items-center justify-between gap-1 border-b border-line bg-inset px-2 py-1 text-xs text-muted">
        <button
          type="button"
          class="flex min-h-11 items-center gap-2 rounded-full px-2 font-semibold hover:bg-hover hover:text-ink"
          :aria-expanded="!collapsed"
          @click="collapsed = !collapsed"
        >
          <span aria-hidden="true">{{ collapsed ? '＋' : '−' }}</span>
          Agent preview
        </button>
        <button
          v-if="wide || ready"
          ref="expandButton"
          type="button"
          class="min-h-11 rounded-full px-3 font-semibold text-accent hover:bg-soft"
          @click="wide ? shrink() : expand()"
        >
          <span aria-hidden="true">{{ wide ? '↙' : '⤢' }}</span> {{ wide ? 'Return to chat' : 'Expand reply' }}
        </button>
        <button
          v-if="workspacePartition && workspaceBlock"
          type="button"
          class="min-h-11 rounded-full px-3 font-semibold hover:bg-hover hover:text-ink aria-expanded:bg-soft aria-expanded:text-accent"
          :aria-expanded="workspaceShown"
          :aria-controls="workspaceShown ? workspaceId : undefined"
          @click="toggleWorkspace"
        >
          <span aria-hidden="true">🧭</span> {{ french ? 'Espace de travail' : 'Workspace' }}
        </button>
        <button
          type="button"
          class="min-h-11 rounded-full px-3 font-semibold hover:bg-hover hover:text-ink"
          :aria-pressed="textOnly"
          @click="toggleText"
        >
          {{ textOnly ? 'Enable interactive replies' : 'Text only' }}
        </button>
      </div>
      <div class="space-y-4 p-4 phone:p-3">
        <p v-if="block.pending" role="status" class="min-h-14 text-muted">
          {{ streaming ? 'Receiving interactive reply…' : 'Incomplete interactive reply. Ask the agent to resend it.' }}
        </p>
        <div v-if="block.summary" class="flex min-w-0 items-center gap-3">
          <span class="reply-badge" aria-hidden="true">{{ icon }}</span>
          <p dir="auto" class="min-w-0 font-heading text-[17px] leading-snug font-extrabold tracking-tight break-words">
            {{ block.summary }}
          </p>
        </div>
        <div v-show="!collapsed" class="space-y-4">
          <p v-if="resetNotice" role="status" class="reply-callout reply-tone-sun">
            <span aria-hidden="true">🪄</span><span>This reply changed. Incompatible edits were reset. {{ lost }}</span>
          </p>
          <div v-if="ready" :key="resetKey" class="space-y-4">
            <ReplyNodeView
              v-for="node in ready.nodes"
              :key="node.id"
              :node="node"
              :actions="actions"
              :errors="ready.errors"
            />
            <div v-if="!ready.valid" class="space-y-1 rounded-card bg-sun p-3 text-sm text-sun-ink" role="status">
              <p class="flex gap-2 font-semibold">
                <span aria-hidden="true">⚠️</span><span>Check these values before adding the results.</span>
              </p>
              <div class="flex flex-wrap gap-1">
                <button
                  v-for="(message, id) in ready.errors"
                  :key="id"
                  type="button"
                  class="reply-btn reply-chip bg-surface text-sun-ink underline decoration-dotted underline-offset-4"
                  @click="actions.jump(String(id))"
                >
                  {{ message }}
                </button>
              </div>
            </div>
          </div>
          <p v-else-if="preview && 'error' in preview" class="reply-callout reply-tone-sun" role="status">
            <span aria-hidden="true">🧩</span><span>Interactive preview unavailable. {{ preview.error }} View the source or ask the agent to revise it.</span>
          </p>
          <div v-if="!block.pending" class="flex flex-wrap items-center gap-2 border-t border-line pt-3">
            <p v-if="ready" class="flex w-full gap-1.5 text-xs text-muted">
              <span aria-hidden="true">🔒</span><span>Local preview. Keep secrets out of fields. Adding results does not send them.</span>
            </p>
            <button
              v-if="ready"
              type="button"
              class="reply-btn"
              @click="track();reset()"
            >
              <span aria-hidden="true">↺</span> Reset
            </button>
            <button
              v-if="ready || block.summary"
              type="button"
              class="reply-btn"
              @click="copy"
            >
              <span aria-hidden="true">📋</span> Copy text
            </button>
            <button
              v-if="canDraft && ready"
              type="button"
              class="reply-btn reply-btn-primary ms-auto px-5"
              :disabled="!ready.valid || !ready.draft"
              @click="handoff(ready.draft)"
            >
              <span aria-hidden="true">✨</span> Add results to draft
            </button>
          </div>
          <template v-if="ready">
            <div class="flex flex-wrap gap-1">
              <button
                type="button"
                class="reply-btn reply-btn-quiet"
                :disabled="!undo.length"
                @click="travel(true)"
              >
                <span aria-hidden="true">↶</span> Undo
              </button>
              <button
                type="button"
                class="reply-btn reply-btn-quiet"
                :disabled="!redo.length"
                @click="travel(false)"
              >
                <span aria-hidden="true">↷</span> Redo
              </button>
              <button
                type="button"
                class="reply-btn reply-btn-quiet"
                :disabled="!ready.valid || baselines.length >= 3"
                @click="baselines = [...baselines, { edits, draft: ready.draft }]"
              >
                <span aria-hidden="true">💾</span> Save scenario
              </button>
            </div>
            <div v-if="baselines.length" class="grid gap-3 [grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr))]">
              <div v-for="(scenario, index) in baselines" :key="index" class="reply-card text-sm">
                <strong class="font-heading font-extrabold"><span aria-hidden="true">🧪 </span>Scenario {{ index + 1 }}</strong>
                <p class="max-h-48 overflow-auto whitespace-pre-wrap">
                  {{ scenario.draft }}
                </p>
                <div class="flex flex-wrap gap-1">
                  <button type="button" class="reply-btn reply-btn-quiet" @click="track();applySnapshot(scenario.edits)">
                    <span aria-hidden="true">↩</span> Use as copy
                  </button>
                  <button type="button" class="reply-btn reply-btn-danger" @click="baselines = baselines.filter((_, i) => i !== index)">
                    <span aria-hidden="true">🗑</span> Delete
                  </button>
                </div>
              </div>
              <div class="rounded-card bg-sky p-3.5 text-sm text-ink">
                <strong class="font-heading font-extrabold"><span aria-hidden="true">📍 </span>Current</strong>
                <p class="max-h-48 overflow-auto whitespace-pre-wrap">
                  {{ ready.draft || 'Complete the fields to compare.' }}
                </p>
              </div>
            </div>
            <details v-if="ready.explanation" class="reply-details text-sm">
              <summary>
                How this was calculated
              </summary>
              <pre class="reply-mono max-h-64 overflow-auto">{{ ready.explanation }}</pre>
            </details>
            <div
              v-if="selected"
              data-selection-review
              tabindex="-1"
              class="reply-card space-y-2 bg-lilac text-ink"
            >
              <p class="whitespace-pre-wrap">
                {{ selected }}
              </p>
              <div class="flex flex-wrap gap-1">
                <button
                  v-if="canDraft"
                  type="button"
                  class="reply-btn reply-btn-primary"
                  @click="handoff(selected)"
                >
                  <span aria-hidden="true">❓</span> Draft question
                </button>
                <button type="button" class="reply-btn" @click="selected = ''">
                  Dismiss
                </button>
              </div>
            </div>
            <details class="reply-details space-y-2 text-sm">
              <summary>
                Review and export
              </summary>
              <p class="pb-2 text-xs text-muted">
                Visible values and selected rows · {{ ready.id }} · {{ ready.revision }}
              </p>
              <pre class="reply-mono max-h-52 overflow-auto">{{ ready.review || 'Complete required fields or shorten your response.' }}</pre>
              <button
                v-if="canDraft && ready.review"
                type="button"
                class="reply-btn"
                @click="handoff(ready.review)"
              >
                <span aria-hidden="true">📝</span> Add structured reply to draft
              </button>
              <div class="flex flex-wrap gap-1">
                <button
                  v-for="format in (['markdown', 'csv', 'json', 'pdf'] as const)"
                  :key="format"
                  type="button"
                  class="reply-btn reply-chip"
                  :disabled="!ready.valid"
                  @click="download(format)"
                >
                  {{ format === 'markdown' ? 'Copy Markdown' : format === 'pdf' ? 'Print / PDF' : format.toUpperCase() }}
                </button>
              </div>
            </details>
            <ReplyDecision :question-id="ready.questionId" :question-field="ready.questionField" :payload="!streaming && canDraft ? ready.review : ''" />
            <ReplyWorkspace
              v-if="workspaceOpen && workspacePartition && workspaceBlock"
              :id="workspaceId"
              ref="workspacePanel"
              :partition="workspacePartition"
              :block="workspaceBlock"
              :owner="state.installationRole === 'owner'"
              :fr="french"
              @restore="restoreWorkspace"
            />
          </template>
          <details class="reply-details text-xs text-muted">
            <summary>
              View source
            </summary>
            <pre class="reply-mono max-h-64 overflow-auto text-ink">{{ block.source }}</pre>
          </details>
        </div>
      </div>
    </section>
  </Teleport>
</template>
