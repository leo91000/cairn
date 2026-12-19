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
        class="min-h-11 rounded-lg border border-line p-2 text-start aria-pressed:border-accent aria-pressed:bg-soft"
        @click="choose(option.id)"
      >
        {{ selected.includes(option.id) ? '✓ ' : '' }}{{ option.label }}{{ option.recommended ? ' (recommended)' : '' }}
        <small v-if="layout !== 'compact' && option.caption" class="block text-muted">{{ option.caption }}</small>
      </button>
    </div>
    <div v-if="choices.length > size" class="flex items-center justify-between gap-2">
      <button
        class="min-h-11 text-accent"
        type="button"
        :disabled="page === 0"
        @click="page--"
      >
        Previous
      </button>
      {{ page + 1 }} / {{ Math.ceil(choices.length / size) }}
      <button
        class="min-h-11 text-accent"
        type="button"
        :disabled="(page + 1) * size >= choices.length"
        @click="page++"
      >
        Next
      </button>
    </div>
    <p v-if="!choices.length">
      No matching choices
    </p>
    <ol v-if="details.length" class="border-t border-line">
      <li v-for="(opt, i) of details" :key="opt.id" class="flex flex-wrap items-center gap-3">
        <span>{{ node.format === 'rank' ? `${i + 1}. ` : '' }}{{ opt.label }} <small>{{ opt.caption }}</small></span>
        <template v-if="node.format === 'rank'">
          <button
            type="button"
            class="min-h-11 text-accent"
            :disabled="!i"
            @click="move(i, -1)"
          >
            Move up
          </button>
          <button
            type="button"
            class="min-h-11 text-accent"
            :disabled="i + 1 === details.length"
            @click="move(i, 1)"
          >
            Move down
          </button>
        </template>
        <button type="button" class="min-h-11 text-accent" @click="choose(opt.id)">
          Remove
        </button>
        <button type="button" class="min-h-11 text-accent" @click="actions.ask(`${node.label} · ${opt.label}`)">
          Ask
        </button>
      </li>
    </ol>
  </div>
</template>
