<script lang="ts">
import type { ReplyActions, ReplyBlock, ReplyValues } from '../interactive-reply'
import {
  computed,
  nextTick,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { notify } from '../api'
import { evaluateReply } from '../interactive-reply'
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
const resetKey = ref(0)
const resetNotice = ref(false)
const collapsed = ref(false)
const region = ref<HTMLElement>()
const preview = shallowRef<ReturnType<typeof evaluateReply>>()
const ready = computed(() => preview.value && 'nodes' in preview.value ? preview.value : null)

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
  const corrected = evaluateReply(source, edits, { memo: {}, previous: editSource !== source ? editSource : undefined })
  if ('error' in corrected && Object.keys(edits).length) {
    reset()
    resetNotice.value = true
    return
  }

  if (editSource !== undefined)
    editSource = source
  preview.value = corrected
}, { immediate: true })

const actions: ReplyActions = {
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
          This reply changed. Incompatible edits were reset.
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
          <UiButton v-if="ready" size="small" @click="reset">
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
            @click="emit('draft', ready.draft)"
          >
            Add results to draft
          </UiButton>
        </div>
        <details class="text-xs text-muted">
          <summary class="cursor-pointer py-2">
            View source
          </summary>
          <pre class="max-h-64 overflow-auto whitespace-pre-wrap">{{ block.source }}</pre>
        </details>
      </div>
    </div>
  </section>
</template>
