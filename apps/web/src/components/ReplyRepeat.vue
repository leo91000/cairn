<script setup lang="ts">
import type { Repeating, ReplyActions } from '../interactive-reply'

const props = defineProps<{ node: Repeating, actions: ReplyActions, error?: string }>()

function add(row: Record<string, string> = {}) {
  const values = props.node.value
  let i = 1
  while (values.some(r => r.id === `row${i}`))
    i++
  props.actions.change(props.node.id, [...values, { ...row, id: `row${i}` }])
}

function move(index: number, direction: number) {
  const values = [...props.node.value]
  const removed = values.splice(index, 1)[0]!
  if (direction)
    values.splice(index + direction, 0, removed)
  props.actions.change(props.node.id, values)
}

function update(index: number, key: string, event: Event) {
  props.actions.change(props.node.id, props.node.value.map((row, i) => i === index ? { ...row, [key]: (event.target as HTMLInputElement).value } : row))
}
</script>

<template>
  <fieldset class="min-w-0 space-y-3">
    <legend class="font-semibold">
      {{ node.label }} · {{ node.value.length }}/{{ node.max }}
    </legend>
    <div v-for="(row, index) in node.value" :key="row.id" class="space-y-2 rounded-lg border border-line p-3">
      <label v-for="field in node.fields" :key="field.id" class="block text-sm">
        {{ field.label }} {{ index + 1 }}{{ field.required ? ' *' : '' }}
        <input
          type="text"
          :value="row[field.id] ?? ''"
          maxlength="120"
          autocomplete="off"
          @input="update(index, field.id, $event)"
        >
      </label>
      <div class="flex flex-wrap gap-3 text-sm text-accent">
        <button
          type="button"
          class="min-h-11"
          :disabled="index === 0"
          @click="move(index, -1)"
        >
          Move up
        </button>
        <button
          type="button"
          class="min-h-11"
          :disabled="index + 1 === node.value.length"
          @click="move(index, 1)"
        >
          Move down
        </button>
        <button
          type="button"
          class="min-h-11"
          :disabled="node.value.length >= node.max"
          @click="add(row)"
        >
          Duplicate
        </button>
        <button type="button" class="min-h-11 text-danger" @click="move(index, 0)">
          Remove
        </button>
      </div>
    </div>
    <button
      type="button"
      class="min-h-11 rounded-lg bg-soft px-3 text-accent"
      :disabled="node.value.length >= node.max"
      @click="add()"
    >
      Add row
    </button>
    <p v-if="error" role="status" class="text-sm text-danger">
      {{ error }}
    </p>
  </fieldset>
</template>
