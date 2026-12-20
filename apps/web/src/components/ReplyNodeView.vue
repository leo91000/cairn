<script setup lang="ts">
import type { Field, ReplyActions, ReplyNode } from '../interactive-reply'
import {
  computed,
  ref,
  useId,
  watch,
} from 'vue'
import { displayValue } from '../interactive-reply'
import { toneClass } from '../reply-look'
import ReplyData from './ReplyData.vue'
import ReplyExplorer from './ReplyExplorer.vue'
import ReplyField from './ReplyField.vue'
import ReplyInspection from './ReplyInspection.vue'
import ReplyRepeat from './ReplyRepeat.vue'

const props = defineProps<{
  node: ReplyNode
  actions: ReplyActions
  errors: Record<string, string>
}>()
const uid = useId()
const selection = ref('')
const tab = computed(() => {
  const node = props.node
  if (node.kind === 'tabs' || node.kind === 'steps')
    return node.kind === 'steps' && selection.value === '#review' ? undefined : node.children.find(child => child.id === selection.value) ?? node.children[0]
  return undefined
})

// A value pops when it changes, as on Android, not when the reply first renders or remounts.
const popping = ref(false)
// Each source compares by value, so a re-evaluation that keeps the value leaves it alone.
watch([() => props.node.id, () => 'value' in props.node ? String(props.node.value) : undefined], ([id], [previous]) => {
  popping.value = id === previous
})

const step = computed(() => props.node.kind === 'steps' ? tab.value ? props.node.children.findIndex(c => c.id === tab.value?.id) : props.node.children.length : 0)

function isField(node: ReplyNode): node is Field {
  // Unanswered fields still need an input even when the value is absent.
  return ['input', 'textarea', 'checkbox', 'toggle', 'radio', 'select', 'multi', 'segmented', 'number', 'slider'].includes(node.kind)
}

function navigate(event: KeyboardEvent) {
  const group = event.currentTarget as HTMLElement
  const tabs = Array.from(group.querySelectorAll('button'))
  const next = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0
  if (!next)
    return
  event.preventDefault()
  const direction = getComputedStyle(group).direction === 'rtl' ? -next : next
  const i = tabs.indexOf(event.target as HTMLButtonElement)
  const target = tabs[(i + direction + tabs.length) % tabs.length]!
  target.focus()
  target.click()
}
</script>

<template>
  <div
    :data-reply-node="node.id"
    tabindex="-1"
    class="min-w-0 wrap-anywhere focus-visible:outline-2 focus-visible:outline-accent"
    :class="{ 'text-accent': node.tone === 'accent', 'text-warning': node.tone === 'warning' }"
  >
    <ReplyRepeat
      v-if="node.kind === 'repeat'"
      :node="node"
      :actions="actions"
      :error="errors[node.id]"
    />
    <template v-else-if="node.kind === 'tabs' || node.kind === 'steps'">
      <div v-if="node.kind === 'steps'" class="mb-3 flex flex-wrap items-center justify-between gap-2">
        <button
          type="button"
          class="reply-btn"
          :disabled="step === 0"
          @click="selection = node.children[step - 1]!.id"
        >
          <span aria-hidden="true">←</span> Back
        </button>
        <span class="flex items-center gap-2 text-xs text-muted tabular-nums">
          <span class="flex items-center gap-1" aria-hidden="true">
            <span
              v-for="n in node.children.length + 1"
              :key="n"
              class="reply-dot"
              :class="{ 'reply-dot-on': n === step + 1 }"
            />
          </span>
          {{ step + 1 }} / {{ node.children.length + 1 }}
        </span>
        <button
          type="button"
          class="reply-btn"
          :class="{ 'reply-btn-primary': step + 1 === node.children.length }"
          :disabled="step === node.children.length"
          @click="selection = node.children[step + 1]?.id ?? '#review'"
        >
          {{ step + 1 === node.children.length ? 'Review' : 'Next' }} <span aria-hidden="true">→</span>
        </button>
      </div>
      <pre v-if="node.kind === 'steps' && selection === '#review'" class="reply-mono mb-3 bg-inset">{{ actions.summary() || 'Complete required fields to review.' }}</pre>
      <div
        role="tablist"
        :aria-label="node.label"
        class="reply-segments mb-3"
        @keydown="navigate"
      >
        <button
          v-for="(child, i) of node.children"
          :id="`${uid}-tab-${i}`"
          :key="child.id"
          type="button"
          role="tab"
          :aria-controls="`${uid}-panel-${i}`"
          :aria-selected="tab === child"
          :tabindex="tab === child || (!tab && i === 0) ? 0 : -1"
          class="reply-segment"
          @click="selection = child.id"
        >
          {{ child.label }}
        </button>
      </div>
      <div
        v-for="(child, i) of node.children"
        v-show="tab === child"
        :id="`${uid}-panel-${i}`"
        :key="child.id"
        data-panel
        role="tabpanel"
        :aria-labelledby="`${uid}-tab-${i}`"
        tabindex="0"
        @activate="selection = child.id"
      >
        <ReplyNodeView :node="child" :actions="actions" :errors="errors" />
      </div>
    </template>
    <component
      :is="node.kind === 'details' ? 'details' : 'div'"
      v-else-if="'children' in node"
      class="min-w-0"
      :class="{ 'reply-card': node.kind === 'card', 'reply-details': node.kind === 'details' }"
    >
      <summary v-if="node.kind === 'details'">
        {{ node.label || 'Details' }}
      </summary>
      <h3 v-else-if="node.label" class="mb-2 font-heading text-base font-extrabold tracking-tight">
        {{ node.label }}
      </h3>
      <div
        class="gap-3"
        :class="{
          'grid': node.kind === 'grid',
          'flex flex-wrap': node.kind === 'row' || node.kind === 'wrap',
          'flex flex-col': !['row', 'wrap', 'grid'].includes(node.kind),
        }"
        :style="node.kind === 'grid' ? { gridTemplateColumns: `repeat(auto-fit, minmax(min(100%, max(9rem, calc((100% + .75rem) / ${node.columns} - .75rem))), 1fr))` } : undefined"
      >
        <ReplyNodeView
          v-for="child in node.children"
          :key="child.id"
          :node="child"
          :actions="actions"
          :errors="errors"
          :class="node.kind === 'row' ? 'flex-[1_1_9rem]' : 'max-w-full'"
        />
      </div>
    </component>
    <ReplyExplorer v-else-if="'explorer' in node" :node="node" :actions="actions" />
    <ReplyInspection v-else-if="'inspect' in node" :node="node" :actions="actions" />
    <ReplyData v-else-if="'rows' in node" :node="node" :actions="actions" />
    <ReplyField
      v-else-if="isField(node)"
      :node="node"
      :actions="actions"
      :error="errors[node.id]"
    />
    <div v-else-if="'value' in node" aria-live="polite">
      <div class="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
        <span class="font-medium">{{ node.label }}</span>
        <strong :key="String(node.value)" class="reply-value" :class="{ 'reply-value-pop': popping }">{{ displayValue(node.value) }} {{ node.unit }}</strong>
      </div>
      <div v-if="node.kind !== 'metric' && node.max && node.value != null" class="reply-track mt-2" aria-hidden="true">
        <div class="reply-fill" :style="{ width: `${Math.max(0, Math.min(100, 100 * Number(node.value) / node.max))}%` }" />
      </div>
      <small v-if="node.max" class="mt-1 block">of {{ displayValue(node.max) }} {{ node.unit }}</small>
      <small v-if="node.detail" class="block">{{ node.detail }}</small>
    </div>
    <hr v-else-if="node.kind === 'divider'" class="border-line">
    <div v-else-if="node.kind === 'spacer'" class="h-3" />
    <h3 v-else-if="node.kind === 'heading'" class="font-heading text-base font-extrabold tracking-tight">
      {{ node.label }}
    </h3>
    <span v-else-if="node.kind === 'badge'" class="reply-pill" :class="toneClass(node.tone === 'warning' ? 'sun' : 'sky')">{{ node.label }}</span>
    <blockquote v-else-if="node.kind === 'quote'" class="rounded-e-xl border-s-4 border-lilac-ink/40 bg-lilac/50 py-2 ps-3 pe-3 italic">
      {{ node.label }}
    </blockquote>
    <p v-else-if="node.kind === 'callout'" class="reply-callout font-normal" :class="toneClass(node.tone === 'warning' ? 'sun' : 'info')">
      <span aria-hidden="true">{{ node.tone === 'warning' ? '⚠️' : '💡' }}</span><span class="min-w-0">{{ node.label }}</span>
    </p>
    <code v-else-if="node.kind === 'code'" class="reply-mono block bg-inset text-ink">{{ node.label }}</code>
    <template v-else-if="node.kind === 'list'">
      <strong>{{ node.label }}</strong>
      <ul class="list-disc ps-4">
        <li v-for="(item, i) in node.items" :key="i">
          {{ item }}
        </li>
      </ul>
    </template>
    <button
      v-else-if="node.kind === 'jump'"
      type="button"
      class="reply-btn reply-chip"
      :disabled="node.disabled"
      @click="actions.jump(node.target)"
    >
      <span aria-hidden="true">↪</span> {{ node.label }}
    </button>
    <p v-else dir="auto" class="whitespace-pre-wrap">
      {{ node.label }}
    </p>
    <small v-if="node.help && !isField(node)" class="block">{{ node.help }}</small>
  </div>
</template>
