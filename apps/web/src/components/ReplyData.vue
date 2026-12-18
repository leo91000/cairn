<script setup lang="ts">
import type {
  DataRow,
  Dataset,
  ReplyActions,
  TableState,
} from '../interactive-reply'
import { computed, ref } from 'vue'
import { notify } from '../api'
import { columnTitle, displayValue, toggleOption } from '../interactive-reply'
import ReplyPlot from './ReplyPlot.vue'

const props = defineProps<{ node: Dataset, actions: ReplyActions }>()
const expanded = ref<string[]>([])
const state = computed(() => props.node.value)
const selected = computed(() => state.value.selected ?? [])

function update(values: Partial<TableState>) {
  props.actions.change(props.node.id, { ...state.value, ...values })
}

function sort(column: string) {
  update({ sort: column, descending: state.value.sort === column && !state.value.descending })
}

function filter(column: string, value: string) {
  update({ filter: column ? { column, value } : undefined })
}

function read(event: Event) {
  return (event.target as HTMLInputElement).value
}

async function copy(row: DataRow) {
  try {
    await navigator.clipboard.writeText(props.node.columns.map((col, i) => `${columnTitle(col)}: ${row.cells[i] ?? '—'}`).join('\n'))
    notify('Row copied')
  }
  catch {
    notify('Clipboard unavailable. Select the text to copy it.')
  }
}
</script>

<template>
  <div class="space-y-3">
    <h3 class="font-semibold">
      {{ node.label }}
    </h3>
    <p class="text-xs text-muted">
      {{ node.source }}
    </p>
    <ReplyPlot v-if="node.plot && node.rows.length" :node="node" />
    <fieldset class="flex min-w-0 flex-wrap gap-2" :disabled="node.disabled">
      <legend class="sr-only">
        {{ node.label }}
      </legend>
      <input
        type="search"
        class="flex-[1_1_10rem]"
        aria-label="Search rows"
        placeholder="Search rows"
        maxlength="200"
        :value="state.query ?? ''"
        autocomplete="off"
        @input="update({ query: read($event) })"
      >
      <select
        aria-label="Filter by column"
        :value="state.filter?.column ?? ''"
        class="flex-[1_1_9rem]"
        @change="filter(read($event), '')"
      >
        <option value="">
          All columns
        </option>
        <option v-for="col in node.columns" :key="col.id" :value="col.id">
          {{ col.label }}
        </option>
      </select>
      <input
        v-if="state.filter"
        type="text"
        class="flex-[1_1_9rem]"
        aria-label="Exact value"
        placeholder="Exact value"
        maxlength="200"
        :value="state.filter.value"
        autocomplete="off"
        @input="filter(state.filter.column, read($event))"
      >
      <div class="flex w-full flex-wrap items-center justify-between gap-2 text-sm text-muted">
        <span role="status">{{ node.rows.length }} / {{ node.total }} · {{ selected.length }} selected</span>
        <button type="button" class="min-h-11 text-accent underline" @click="actions.change(node.id, {})">
          Clear filters and selection
        </button>
      </div>
    </fieldset>
    <div
      tabindex="0"
      role="region"
      :aria-label="node.label"
      class="max-h-96 overflow-auto rounded-lg border border-line"
    >
      <table class="text-start">
        <caption class="sr-only">
          {{ node.label }}
        </caption>
        <thead class="sticky top-0">
          <tr>
            <th scope="col" class="bg-inset p-2">
              Select
            </th>
            <th
              v-for="col in node.columns"
              :key="col.id"
              scope="col"
              class="bg-inset p-0"
              :aria-sort="state.sort !== col.id ? 'none' : state.descending ? 'descending' : 'ascending'"
            >
              <button
                type="button"
                class="min-h-11 px-3 text-accent"
                :disabled="node.disabled"
                @click="sort(col.id)"
              >
                {{ columnTitle(col) }}
                <span aria-hidden="true">{{ state.sort !== col.id ? '↕' : state.descending ? '↓' : '↑' }}</span>
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="!node.rows.length">
            <td :colspan="node.columns.length + 1">
              No rows match these filters.
            </td>
          </tr>
          <template v-for="row in node.rows" :key="row.id">
            <tr :class="{ 'bg-soft': selected.includes(row.id) }">
              <td class="p-0">
                <label class="min-h-11 cursor-pointer items-center justify-center">
                  <input
                    type="checkbox"
                    :aria-label="`Select ${row.id}`"
                    :checked="selected.includes(row.id)"
                    class="size-4 accent-primary"
                    :disabled="node.disabled"
                    @change="update({ selected: toggleOption(selected, row.id) })"
                  >
                </label>
              </td>
              <td
                v-for="(col, i) in node.columns"
                :key="col.id"
                class="px-3 py-1 text-sm text-ink"
                :class="{ 'text-end tabular-nums': col.type === 'number' }"
              >
                <button
                  v-if="!i"
                  type="button"
                  class="min-h-11 text-accent underline"
                  :aria-expanded="expanded.includes(row.id)"
                  @click="expanded = toggleOption(expanded, row.id)"
                >
                  {{ displayValue(row.cells[i]) }} <span aria-hidden="true">{{ expanded.includes(row.id) ? '−' : '+' }}</span>
                </button>
                <span v-else>{{ displayValue(row.cells[i]) }}</span>
              </td>
            </tr>
            <tr v-if="expanded.includes(row.id)">
              <td :colspan="node.columns.length + 1" class="bg-inset p-3 whitespace-normal">
                <dl class="max-w-[50vw] space-y-2 text-sm">
                  <div v-for="(col, i) in node.columns" :key="col.id">
                    <dt>{{ columnTitle(col) }}</dt>
                    <dd class="text-ink">
                      {{ displayValue(row.cells[i]) }}
                    </dd>
                  </div>
                </dl>
                <button type="button" class="min-h-11 text-accent underline" @click="copy(row)">
                  Copy row
                </button>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
    </div>
  </div>
</template>
