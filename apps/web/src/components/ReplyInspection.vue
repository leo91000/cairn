<script setup lang="ts">
import type { ReplyActions } from '../interactive-reply'
import type {
  HunkReview,
  Inspection,
  InspectionEntry,
  InspectionState,
} from '../reply-inspection'
import {
  computed,
  inject,
  nextTick,
  ref,
} from 'vue'
import { toggleOption } from '../interactive-reply'
import { ArtifactViewer } from '../markdown-viewers'
import { inspectArtifact, inspectionEdit, inspectionLabels } from '../reply-inspection'
import ReplyMedia from './ReplyMedia.vue'

const props = defineProps<{ node: Inspection, actions: ReplyActions }>()
const view = computed(() => props.node.inspect)
const panel = ref<HTMLElement>()
const resolve = inject(inspectArtifact, undefined)
const copied = ref('')
const opening = ref<string>()

function source(id?: string) {
  return id ? resolve?.(id, 'reference') : undefined
}

const opened = computed(() => source(opening.value))

function current() {
  return props.actions.raw(props.node.id) as InspectionState ?? props.node.value
}

function edit(field: string, value: unknown) {
  props.actions.change(props.node.id, inspectionEdit(current(), field, value))
}

async function navigate(id: string) {
  props.actions.change(props.node.id, { ...inspectionEdit(current(), 'focus', id), query: '', toggled: [] })
  await nextTick()
  panel.value?.querySelector<HTMLButtonElement>('[aria-pressed=true]')?.focus()
}

function choose(item: InspectionEntry) {
  const next = inspectionEdit(current(), 'focus', item.id)
  props.actions.change(props.node.id, item.at === undefined ? next : inspectionEdit(next, 'start', item.at))
}

function review(id: string, patch: HunkReview) {
  const reviews = current().reviews
  edit('reviews', { ...reviews, [id]: { ...reviews?.[id], ...patch } })
}

async function copy(value: string) {
  try {
    await navigator.clipboard.writeText(value)
    copied.value = 'Copied'
  }
  catch {
    copied.value = 'Clipboard unavailable'
  }
}
</script>

<template>
  <fieldset class="inspection min-w-0 space-y-2 rounded-card border border-line bg-inset p-3.5 shadow-soft" :disabled="node.disabled">
    <legend class="rounded-full bg-surface px-2 font-heading font-extrabold text-ink">
      <span aria-hidden="true">🔍 </span>
      {{ node.label }}
    </legend>
    <div v-if="view.tree" class="max-h-48 overflow-auto rounded-card bg-surface p-1">
      <template v-for="(file, i) of view.tree" :key="file.path">
        <template v-for="(part, j) of file.parts" :key="j">
          <button
            v-if="j === file.parts.length - 1"
            type="button"
            class="block"
            :style="{ marginInlineStart: `${j}em` }"
            :aria-label="file.path"
            @click="edit('file', file.path)"
          >
            ↳ {{ part }}
          </button>
          <div v-else-if="file.parts.slice(0, j + 1).join('/') !== view.tree[i - 1]?.parts.slice(0, j + 1).join('/')" class="text-sm text-muted" :style="{ marginInlineStart: `${j}em` }">
            {{ part }}/
          </div>
        </template>
      </template>
    </div>
    <div class="grid gap-2" style="grid-template-columns:repeat(auto-fit,minmax(min(100%,9rem),1fr))">
      <label v-for="c in view.controls" :key="c.field" class="min-w-0 text-xs text-muted">
        {{ inspectionLabels[c.field] }}
        <select v-if="c.options" :value="c.value" @change="edit(c.field, ($event.target as HTMLSelectElement).value)">
          <option v-for="option of c.options" :key="option" :value="option">{{ option || 'All' }}</option>
        </select>
        <template v-else-if="c.max !== undefined">
          <input
            type="number"
            :value="c.value"
            :min="c.min"
            :max="c.max"
            @change="edit(c.field, Math.max(c.min!, Math.min(c.max, Math.round(Number(($event.target as HTMLInputElement).value)))))"
          >
          <input
            v-if="['visual', 'upload'].includes(node.kind)"
            type="range"
            :aria-label="inspectionLabels[c.field]"
            :value="c.value"
            :min="c.min"
            :max="c.max"
            :style="{ '--fill': c.max > c.min! ? `${((Number(c.value) - c.min!) / (c.max - c.min!)) * 100}%` : '0%' }"
            @input="edit(c.field, Number(($event.target as HTMLInputElement).value))"
          >
        </template>
        <input
          v-else
          :value="c.value"
          maxlength="160"
          type="text"
          @input="edit(c.field, ($event.target as HTMLInputElement).value)"
        >
      </label>
    </div>
    <p v-if="view.breadcrumb">
      {{ view.breadcrumb }}
      <button v-if="source(view.source)" type="button" @click="opening = view.source">
        Open source
      </button>
    </p>
    <div v-if="view.symbols?.length" class="flex max-h-32 flex-wrap overflow-auto">
      <button
        v-for="symbol in view.symbols"
        :key="symbol.id"
        type="button"
        @click="navigate(symbol.id)"
      >
        {{ symbol.label }}
      </button>
    </div>
    <ReplyMedia
      v-if="view.artifact || node.kind === 'upload'"
      :key="node.kind"
      :node="node"
      :actions="actions"
    />
    <div ref="panel" class="max-h-96 overflow-auto rounded-card border border-line bg-surface font-mono text-sm">
      <div
        v-for="item of view.entries"
        :key="item.id"
        class="border-b border-line p-1 last:border-b-0"
        :class="{ 'bg-sky': item.inRange || node.value.focus === item.id }"
        :style="{ paddingInlineStart: `${item.depth ?? 0}em` }"
      >
        <button
          v-if="item.folded !== undefined"
          type="button"
          :aria-expanded="!item.folded"
          :aria-label="`Toggle ${item.label}`"
          @click="edit('toggled', toggleOption(node.value.toggled, item.id))"
        >
          {{ item.folded ? '▸' : '▾' }}
        </button>
        <button type="button" :aria-pressed="node.value.focus === item.id" @click="choose(item)">
          {{ item.label }} {{ item.count ? `×${item.count}` : '' }}
        </button>
        <small v-if="item.hint" class="text-muted">{{ item.hint }}</small>
        <del v-if="item.previous" class="block text-warning">{{ item.previous }}</del>
        <span class="whitespace-pre-wrap">{{ item.text }}</span>
        <button v-if="source(item.source)" type="button" @click="opening = item.source">
          Open source
        </button>
        <details v-if="item.evidence" class="reply-details my-1 font-sans">
          <summary>Evidence</summary><code class="whitespace-pre-wrap">{{ item.evidence }}</code>
        </details>
        <button v-if="item.copy" type="button" @click="copy(item.copy)">
          Copy value
        </button>
        <template v-if="!item.folded">
          <div v-for="related in item.related" :key="related.id" class="border-s-2 border-control ps-3">
            {{ related.label }} · {{ related.evidence }}
            <button v-if="source(related.source)" type="button" @click="opening = related.source">
              Open source
            </button>
          </div>
        </template>
        <template v-if="node.kind === 'diff'">
          <div class="whitespace-pre-wrap" :class="{ 'grid grid-cols-2 gap-2': item.mode === 'split' }">
            <del class="reply-mono reply-mono-removed" :class="{ block: item.mode === 'unified' }">− {{ item.before }}</del>
            <ins class="reply-mono reply-mono-added block no-underline">+ {{ item.after }}</ins>
          </div>
          <template v-if="node.value.focus === item.id">
            <button
              v-for="decision of (['accept', 'reject'] as const)"
              :key="decision"
              type="button"
              :aria-pressed="node.value.reviews?.[item.id]?.decision === decision"
              @click="review(item.id, { decision: node.value.reviews?.[item.id]?.decision === decision ? undefined : decision })"
            >
              {{ decision }}
            </button>
            <label>Annotation<input maxlength="300" :value="node.value.reviews?.[item.id]?.note" @input="review(item.id, { note: ($event.target as HTMLInputElement).value })"></label>
          </template>
        </template>
      </div>
      <p v-if="!view.entries.length && !view.artifact && !view.region">
        No results
      </p>
    </div>
    <span role="status">{{ copied }}</span>
    <template v-if="node.kind === 'diff'">
      <button type="button" @click="edit('review', !node.value.review)">
        {{ node.value.review ? 'Exclude from draft' : 'Review patch for draft' }}
      </button>
      <p class="flex gap-1.5 text-sm text-muted">
        <span aria-hidden="true">🔒</span>Local decisions only. No patch will be applied.
      </p>
      <p v-if="node.value.review" class="whitespace-pre-wrap">
        {{ view.review || 'Select a hunk and add a decision or note.' }}
      </p>
    </template>
    <template v-if="node.kind !== 'upload' && view.selection">
      <p class="whitespace-pre-wrap text-xs">
        {{ view.selection }}
      </p>
      <button type="button" @click="actions.ask(`${node.label} · ${view.selection}`)">
        Ask about selection
      </button>
    </template>
  </fieldset>
  <ArtifactViewer
    v-if="opened"
    :items="[opened]"
    :initial="opened.id"
    @close="opening = undefined"
  />
</template>

<style scoped>
.inspection button { min-height: 2.75rem; padding: 0.4rem 0.75rem; border-radius: 999px; color: var(--color-accent); font-weight: 600; transition: background-color 0.18s ease-out; }
.inspection button:enabled:hover { background: var(--color-soft); }
.inspection button[aria-pressed=true] { font-weight: 800; background: var(--color-sun); color: var(--color-sun-ink); }
.inspection .reply-details > summary { min-height: 2.75rem; }
.inspection :is(select,input) { width: 100%; min-width: 0; display: block; }
.inspection :is(select,input:not([type=range])) { min-height: 2.75rem; padding-inline: .75rem; border: 1px solid var(--color-control); border-radius: 12px; }
@media (prefers-reduced-motion: reduce) {
  .inspection button { transition: none; }
}
</style>
