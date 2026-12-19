<script lang="ts">
import type { ReplyActions, ReplyBlock, ReplyValues } from '../interactive-reply'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { notify } from '../api'
import { countReplyEvent, evaluateReply } from '../interactive-reply'
import { exportReply } from '../reply-export'
import ReplyDecision from './ReplyDecision.vue'
import ReplyNodeView from './ReplyNodeView.vue'
import UiButton from './UiButton.vue'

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
    nextTick(() => region.value?.querySelector<HTMLElement>('[data-selection-review]')?.focus())
  },
  summary: () => ready.value?.draft ?? '',
  change(id, value) {
    const next = { ...edits, [id]: value }
    const result = evaluateReply(props.block.source, next, { memo: ready.value?.memo ?? {} })
    if ('error' in result) {
      // Keep the last editable view, even when an edit exceeds a block budget.
      resetKey.value++
      notify(`Change not applied. ${result.error}`)
      return
    }

    resetNotice.value = false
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
      class="my-4 min-w-0 overflow-clip rounded-card border border-line bg-surface text-base leading-normal text-ink shadow-arcade"
    >
      <div class="flex flex-wrap items-center justify-between gap-1 border-b border-line bg-inset px-3 py-1 text-xs text-muted">
        <button
          type="button"
          class="flex min-h-11 items-center gap-2 font-semibold hover:text-ink"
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
          class="min-h-11 text-accent"
          @click="wide ? shrink() : expand()"
        >
          {{ wide ? 'Return to chat' : 'Expand reply' }}
        </button>
        <button
          type="button"
          class="min-h-11 rounded-lg px-2 hover:bg-hover"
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
        <p v-if="block.summary" dir="auto" class="font-semibold">
          {{ block.summary }}
        </p>
        <div v-show="!collapsed" class="space-y-4">
          <p v-if="resetNotice" role="status" class="text-sm text-warning">
            This reply changed. Incompatible edits were reset. {{ lost }}
          </p>
          <div v-if="ready" :key="resetKey" class="space-y-4">
            <ReplyNodeView
              v-for="node in ready.nodes"
              :key="node.id"
              :node="node"
              :actions="actions"
              :errors="ready.errors"
            />
            <div v-if="!ready.valid" class="rounded-lg bg-danger-surface p-3 text-sm text-danger" role="status">
              <p>Check these values before adding the results.</p>
              <button
                v-for="(message, id) in ready.errors"
                :key="id"
                type="button"
                class="block min-h-11 text-start underline"
                @click="actions.jump(String(id))"
              >
                {{ message }}
              </button>
            </div>
          </div>
          <p v-else-if="preview && 'error' in preview" class="text-sm text-warning" role="status">
            Interactive preview unavailable. {{ preview.error }} View the source or ask the agent to revise it.
          </p>
          <div v-if="!block.pending" class="flex flex-wrap items-center gap-2 border-t border-line pt-3">
            <p v-if="ready" class="w-full text-xs text-muted">
              Local preview. Keep secrets out of fields. Adding results does not send them.
            </p>
            <UiButton v-if="ready" size="small" @click="track();reset()">
              Reset
            </UiButton>
            <UiButton v-if="ready || block.summary" size="small" @click="copy">
              Copy text
            </UiButton>
            <UiButton
              v-if="canDraft && ready"
              variant="primary"
              class="ms-auto max-w-full whitespace-normal"
              :disabled="!ready.valid || !ready.draft"
              @click="handoff(ready.draft)"
            >
              Add results to draft
            </UiButton>
          </div>
          <template v-if="ready">
            <div class="flex flex-wrap gap-3 text-sm text-accent">
              <button
                type="button"
                class="min-h-11 disabled:text-muted"
                :disabled="!undo.length"
                @click="travel(true)"
              >
                Undo
              </button>
              <button
                type="button"
                class="min-h-11 disabled:text-muted"
                :disabled="!redo.length"
                @click="travel(false)"
              >
                Redo
              </button>
              <button
                type="button"
                class="min-h-11 disabled:text-muted"
                :disabled="!ready.valid || baselines.length >= 3"
                @click="baselines = [...baselines, { edits, draft: ready.draft }]"
              >
                Save scenario
              </button>
            </div>
            <div v-if="baselines.length" class="grid gap-3 [grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr))]">
              <div v-for="(scenario, index) in baselines" :key="index" class="rounded-lg border border-line p-3 text-sm">
                <strong>Scenario {{ index + 1 }}</strong>
                <p class="max-h-48 overflow-auto whitespace-pre-wrap">
                  {{ scenario.draft }}
                </p>
                <button type="button" class="me-3 min-h-11 text-accent" @click="track();applySnapshot(scenario.edits)">
                  Use as copy
                </button>
                <button type="button" class="min-h-11 text-danger" @click="baselines = baselines.filter((_, i) => i !== index)">
                  Delete
                </button>
              </div>
              <div class="rounded-lg bg-soft p-3 text-sm">
                <strong>Current</strong>
                <p class="max-h-48 overflow-auto whitespace-pre-wrap">
                  {{ ready.draft || 'Complete the fields to compare.' }}
                </p>
              </div>
            </div>
            <details v-if="ready.explanation" class="text-sm">
              <summary class="cursor-pointer">
                How this was calculated
              </summary>
              <pre class="max-h-64 overflow-auto whitespace-pre-wrap">{{ ready.explanation }}</pre>
            </details>
            <div
              v-if="selected"
              data-selection-review
              tabindex="-1"
              class="rounded-lg bg-inset p-3"
            >
              <p class="whitespace-pre-wrap">
                {{ selected }}
              </p>
              <UiButton v-if="canDraft" size="small" @click="handoff(selected)">
                Draft question
              </UiButton>
              <UiButton size="small" @click="selected = ''">
                Dismiss
              </UiButton>
            </div>
            <details class="text-sm">
              <summary class="cursor-pointer">
                Review and export
              </summary>
              <p class="py-2 text-xs text-muted">
                Visible values and selected rows · {{ ready.id }} · {{ ready.revision }}
              </p>
              <pre class="max-h-52 overflow-auto whitespace-pre-wrap">{{ ready.review || 'Complete required fields or shorten your response.' }}</pre>
              <UiButton v-if="canDraft && ready.review" size="small" @click="handoff(ready.review)">
                Add structured reply to draft
              </UiButton>
              <div class="flex flex-wrap gap-3">
                <button
                  v-for="format in (['markdown', 'csv', 'json', 'pdf'] as const)"
                  :key="format"
                  type="button"
                  class="min-h-11 text-accent"
                  :disabled="!ready.valid"
                  @click="download(format)"
                >
                  {{ format === 'markdown' ? 'Copy Markdown' : format === 'pdf' ? 'Print / PDF' : format.toUpperCase() }}
                </button>
              </div>
            </details>
            <ReplyDecision :question-id="ready.questionId" :question-field="ready.questionField" :payload="!streaming && canDraft ? ready.review : ''" />
          </template>
          <details class="text-xs text-muted">
            <summary class="cursor-pointer py-2">
              View source
            </summary>
            <pre class="max-h-64 overflow-auto whitespace-pre-wrap">{{ block.source }}</pre>
          </details>
        </div>
      </div>
    </section>
  </Teleport>
</template>
