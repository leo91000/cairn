<script setup lang="ts">
import type { Field, ReplyActions } from '../interactive-reply'
import { computed, ref, watch } from 'vue'
import { toggleOption } from '../interactive-reply'

const props = defineProps<{ node: Field, actions: ReplyActions }>()
const query = ref('')
const page = ref(0)
const layout = ref<'grid' | 'list' | 'carousel' | 'compact'>(props.node.format === 'gallery' ? 'grid' : 'list')
const size = computed(() => layout.value === 'carousel' ? 1 : 6)
const choices = computed(() => props.node.options?.filter(o => [o.label, o.caption].join(' ').toLowerCase().includes(query.value.toLowerCase())) ?? [])
const selected = computed(() => Array.isArray(props.node.value) ? props.node.value : props.node.value === null ? [] : [String(props.node.value)])
const details = computed(() => selected.value.map(id => props.node.options!.find(o => o.id === id)).filter(o => !!o))
watch([query, layout, () => props.node.options?.length], () => page.value = 0)

function choose(id: string) {
  const ids = selected.value
  props.actions.change(props.node.id, props.node.kind === 'multi' ? toggleOption(ids, id) : ids.includes(id) ? null : id)
}

function move(i: number, direction: number) {
  const values = [...selected.value]
  values.splice(i + direction, 0, values.splice(i, 1)[0]!)
  props.actions.change(props.node.id, values)
}
</script>

<template>
  <div class="space-y-3">
    <input
      v-model="query"
      type="search"
      :aria-label="`Search ${node.label}`"
      placeholder="Search choices"
      maxlength="120"
    >
    <select v-if="node.format === 'gallery'" v-model="layout" aria-label="View">
      <option value="grid">
        Grid
      </option><option value="list">
        List
      </option><option value="carousel">
        Carousel
      </option><option value="compact">
        Compact
      </option>
    </select>
    <div class="grid gap-2" :class="layout === 'grid' ? 'grid-cols-[repeat(auto-fit,minmax(min(100%,9rem),1fr))]' : 'grid-cols-1'">
      <button
        v-for="option of choices.slice(page * size, (page + 1) * size)"
        :key="option.id"
        type="button"
        :aria-pressed="selected.includes(option.id)"
        class="min-h-11 rounded-card border border-line bg-inset px-3 py-2 text-start transition-colors hover:bg-hover motion-reduce:transition-none aria-pressed:border-accent aria-pressed:bg-sky"
        @click="choose(option.id)"
      >
        <span v-if="selected.includes(option.id)" aria-hidden="true">✓ </span>{{ option.label }}{{ option.recommended ? ' (recommended)' : '' }}
        <small v-if="layout !== 'compact' && option.caption" class="block text-muted">{{ option.caption }}</small>
      </button>
    </div>
    <div v-if="choices.length > size" class="flex items-center justify-between gap-2">
      <button
        class="reply-btn"
        type="button"
        :disabled="page === 0"
        @click="page--"
      >
        <span aria-hidden="true">←</span> Previous
      </button>
      <span class="text-xs text-muted tabular-nums">{{ page + 1 }} / {{ Math.ceil(choices.length / size) }}</span>
      <button
        class="reply-btn"
        type="button"
        :disabled="(page + 1) * size >= choices.length"
        @click="page++"
      >
        Next <span aria-hidden="true">→</span>
      </button>
    </div>
    <p v-if="!choices.length">
      No matching choices
    </p>
    <ol v-if="details.length" class="space-y-1.5">
      <li v-for="(opt, i) of details" :key="opt.id" class="flex flex-wrap items-center gap-1 rounded-card border border-line bg-inset py-1 ps-3 pe-1">
        <span v-if="node.format === 'rank'" class="reply-pill reply-tone-sun font-heading font-extrabold">{{ `${i + 1}. ` }}</span>
        <span class="me-auto min-w-0 font-medium">{{ opt.label }} <small>{{ opt.caption }}</small></span>
        <template v-if="node.format === 'rank'">
          <button
            type="button"
            class="reply-btn reply-btn-quiet"
            :disabled="!i"
            @click="move(i, -1)"
          >
            <span aria-hidden="true">↑</span> Move up
          </button>
          <button
            type="button"
            class="reply-btn reply-btn-quiet"
            :disabled="i + 1 === details.length"
            @click="move(i, 1)"
          >
            <span aria-hidden="true">↓</span> Move down
          </button>
        </template>
        <button type="button" class="reply-btn reply-btn-danger" @click="choose(opt.id)">
          <span aria-hidden="true">✖</span> Remove
        </button>
        <button type="button" class="reply-btn reply-btn-quiet" @click="actions.ask(`${node.label} · ${opt.label}`)">
          <span aria-hidden="true">❓</span> Ask
        </button>
      </li>
    </ol>
  </div>
</template>
