<script setup lang="ts">
import type { Field, ReplyActions } from '../interactive-reply'
import { computed, useId } from 'vue'
import { toggleOption } from '../interactive-reply'
import ReplyCollection from './ReplyCollection.vue'
import UiSwitch from './UiSwitch.vue'

const props = defineProps<{
  node: Field
  actions: ReplyActions
  error?: string
}>()
const uid = useId()

const label = computed(() => [props.node.label, props.node.unit].filter(Boolean).join(' · '))
const description = computed(() => [
  props.node.disabled ? `Unavailable · ${props.node.help}` : props.node.help,
  props.node.kind === 'number' || props.node.kind === 'slider' ? `${props.node.min} – ${props.node.max} (step ${props.node.step})` : '',
  props.node.kind === 'multi' ? `Choose ${props.node.min}–${props.node.max}` : '',
  props.node.required ? 'Required' : '',
].filter(Boolean).join(' · '))

function read(event: Event) {
  return (event.target as HTMLInputElement).value
}

function change(value: Field['value']) {
  props.actions.change(props.node.id, value)
}
</script>

<template>
  <fieldset
    :disabled="node.disabled"
    :aria-invalid="!!error"
    :aria-describedby="`${uid}-help`"
    class="min-w-0 disabled:opacity-70"
  >
    <legend :class="['toggle', 'checkbox'].includes(node.kind) ? 'sr-only' : 'mb-2 font-medium'">
      {{ label }}
    </legend>
    <div v-if="node.kind === 'toggle'" class="flex items-center justify-between gap-3">
      <span>{{ label }}</span>
      <UiSwitch
        :model-value="!!node.value"
        :label="label"
        :disabled="node.disabled"
        @update:model-value="change"
      />
    </div>
    <label v-else-if="node.kind === 'checkbox'" class="flex min-h-11 cursor-pointer flex-row items-center justify-between gap-3 text-base text-ink">
      {{ label }}
      <input
        type="checkbox"
        class="size-5 shrink-0 accent-primary"
        :checked="!!node.value"
        @change="change(!node.value)"
      >
    </label>
    <textarea
      v-else-if="node.kind === 'textarea'"
      :aria-label="label"
      :aria-invalid="!!error"
      :aria-describedby="`${uid}-help`"
      :value="String(node.value ?? '')"
      rows="3"
      dir="auto"
      maxlength="1000"
      autocomplete="off"
      @input="change(read($event))"
    />
    <template v-else-if="node.kind === 'input'">
      <input
        :type="['date', 'time'].includes(node.format ?? '') ? node.format : 'text'"
        :list="node.suggestions ? `${uid}-values` : undefined"
        :placeholder="node.format === 'date' ? 'YYYY-MM-DD' : node.format === 'time' ? 'HH:MM' : node.format === 'zone' ? 'UTC+02:00' : node.format === 'color' ? '#123456' : node.format === 'tags' ? 'Tag, tag' : undefined"
        :aria-label="label"
        :aria-invalid="!!error"
        :aria-describedby="`${uid}-help`"
        :value="node.value"
        maxlength="1000"
        dir="auto"
        autocomplete="off"
        @input="change(read($event))"
      >
      <input
        v-if="node.format === 'color'"
        type="color"
        :aria-label="`${label} picker`"
        :value="node.value || '#000000'"
        @input="change(read($event))"
      >
      <datalist v-if="node.suggestions" :id="`${uid}-values`">
        <option v-for="item of node.suggestions" :key="item" :value="item" />
      </datalist>
    </template>
    <div v-else-if="node.kind === 'number' || node.kind === 'slider'" class="flex flex-wrap items-center gap-2">
      <input
        v-if="node.kind === 'slider'"
        type="range"
        class="h-11 flex-[1_1_10rem] p-0 accent-primary"
        :aria-label="label"
        :min="node.min"
        :max="node.max"
        :step="node.step"
        :value="node.value ?? node.min"
        @input="change(Number(read($event)))"
      >
      <input
        type="text"
        inputmode="decimal"
        :aria-label="label"
        :aria-invalid="!!error"
        :aria-describedby="`${uid}-help`"
        class="flex-[0_1_9rem] text-end tabular-nums"
        maxlength="24"
        autocomplete="off"
        :value="actions.raw(node.id) ?? node.value ?? ''"
        @input="change(read($event))"
      >
    </div>
    <ReplyCollection v-else-if="node.format && ['rank', 'search', 'gallery'].includes(node.format)" :node="node" :actions="actions" />
    <select
      v-else-if="node.kind === 'select'"
      :aria-label="label"
      :aria-invalid="!!error"
      :aria-describedby="`${uid}-help`"
      :value="String(node.value ?? '')"
      @change="change(read($event) || null)"
    >
      <option value="">
        Choose…
      </option>
      <option v-for="opt in node.options" :key="opt.id" :value="opt.id">
        {{ opt.label }}{{ opt.recommended ? ' (recommended)' : '' }}
      </option>
    </select>
    <div v-else class="flex flex-wrap gap-1" :class="{ 'flex-col': node.kind !== 'segmented' }">
      <label
        v-for="opt in node.options"
        :key="opt.id"
        class="min-h-11 cursor-pointer flex-row items-center rounded-lg border border-line p-2 text-sm text-ink hover:bg-hover has-checked:border-accent has-checked:bg-soft"
      >
        <input
          :type="node.kind === 'multi' ? 'checkbox' : 'radio'"
          :name="uid"
          class="size-4 shrink-0 accent-primary"
          :checked="Array.isArray(node.value) ? node.value.includes(opt.id) : node.value === opt.id"
          @change="change(Array.isArray(node.value) ? toggleOption(node.value, opt.id) : opt.id)"
        >
        <span>{{ opt.label }} <small v-if="opt.recommended">(recommended)</small></span>
      </label>
      <button
        v-if="(node.kind === 'radio' || node.kind === 'segmented') && node.value !== null"
        type="button"
        class="min-h-11 px-2 text-start text-accent underline"
        @click="change(null)"
      >
        Clear selection
      </button>
    </div>
    <button
      v-if="node.options && !node.format && node.value && String(node.value)"
      type="button"
      class="min-h-11 text-accent"
      @click="actions.ask(`${node.label} · ${node.options.filter(o => Array.isArray(node.value) ? node.value.includes(o.id) : node.value === o.id).map(o => o.label).join(', ')}`)"
    >
      Ask about selection
    </button>
    <div :id="`${uid}-help`" class="text-xs text-muted" :class="{ 'mt-2': description || error }">
      {{ description }}
      <p v-if="error" class="text-danger">
        {{ error }}
      </p>
    </div>
  </fieldset>
</template>
