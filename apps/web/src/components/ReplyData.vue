<script setup lang="ts">
import type {
  CellChange,
  DataRow,
  Dataset,
  ReplyActions,
  TableState,
} from '../interactive-reply'
import { computed, ref } from 'vue'
import { notify } from '../api'
import { columnTitle, displayValue, toggleOption } from '../interactive-reply'
import ReplyAnalysis from './ReplyAnalysis.vue'
import ReplyPlot from './ReplyPlot.vue'

const props = defineProps<{ node: Dataset, actions: ReplyActions }>()
const expanded = ref<string[]>([])
const state = computed(() => props.node.value)
const selected = computed(() => props.node.selection)
const pending = computed(() => state.value.pending ?? [])
const chosen = computed(() => props.node.rows.filter(row => selected.value.includes(row.id)))
const paste = ref('')
const editable = computed(() => props.node.columns.filter(col => col.editable))
const locked = computed(() => props.node.disabled || props.node.locked)

function select(ids: string[]) {
  const id = props.node.selectionId ?? props.node.id
  props.actions.change(id, { ...props.actions.raw(id) as TableState, selected: ids })
}

function summary(row: DataRow) {
  return `${row.id} · ${props.node.columns.map((col, i) => `${columnTitle(col)} = ${displayValue(row.cells[i])}`).join(', ')}`
}

function combine(before: CellChange[], next: CellChange[]) {
  const changes = new Map([...before, ...next].map(change => [`${change.row}.${change.column}`, change]))
  return [...changes.values()]
}

function stage(cells: CellChange[]) {
  const changes = combine(pending.value, cells)
  if (changes.length > 100 || changes.some(change => change.value.length > 200)) {
    notify('Use at most 100 edits of 200 characters each')
    return
  }

  update({ pending: changes })
}

function bulk(fill: boolean) {
  const lines = paste.value.replace(/\r?\n$/, '').split(/\r?\n/).map(line => line.split('\t'))
  const targets = selected.value.length ? chosen.value : props.node.rows
  if (!targets.length || lines.length > targets.length || lines.some(row => row.length > editable.value.length) || (fill && lines.length > 1)) {
    notify('Match the visible rows and editable columns. Fill takes one row.')
    return
  }

  stage((fill ? targets : targets.slice(0, lines.length)).flatMap((row, i) => lines[fill ? 0 : i]!.map((value, j) => ({ row: row.id, column: editable.value[j]!.id, value }))))
}

function resetView() {
  props.actions.change(props.node.id, { pending: state.value.pending, committed: state.value.committed })
}

function update(values: Partial<TableState>) {
  props.actions.change(props.node.id, { ...state.value, ...values })
}

function sort(column: string) {
  update({ sort: column, descending: state.value.sort === column && !state.value.descending })
}

function filter(column: string, value: string | null) {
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
    <h3 class="font-heading text-base font-extrabold tracking-tight">
      <span aria-hidden="true" class="me-1.5">{{ node.plot ? '📈' : '🗂' }}</span>{{ node.label }}
    </h3>
    <p class="text-xs text-muted">
      {{ node.source }}
    </p>
    <ReplyPlot
      v-if="node.plot && node.rows.length"
      :node="node"
      @update="update"
      @select="select"
    />
    <div v-if="selected.length" class="reply-card space-y-1 bg-sky text-sm text-ink">
      <p v-for="row of chosen.slice(0, 3)" :key="row.id">
        {{ summary(row) }}
      </p>
      <p v-if="selected.length > Math.min(3, chosen.length)">
        + {{ selected.length - Math.min(3, chosen.length) }} selected
      </p>
      <div class="flex flex-wrap gap-1">
        <button
          type="button"
          :disabled="locked"
          class="reply-btn"
          @click="select([])"
        >
          <span aria-hidden="true">✖</span> Deselect
        </button>
        <button
          type="button"
          :disabled="node.disabled"
          class="reply-btn"
          @click="update({ drill: !state.drill })"
        >
          <span aria-hidden="true">🔎</span> {{ state.drill ? 'Show all rows' : 'Drill into selection' }}
        </button>
        <button type="button" class="reply-btn" @click="actions.ask(`${node.label} · ${selected.join(', ')}\n${chosen.slice(0, 3).map(summary).join('\n')}`)">
          <span aria-hidden="true">❓</span> Ask about selection
        </button>
      </div>
    </div>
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
        :placeholder="state.filter.value === null ? 'Missing value' : 'Exact value'"
        maxlength="200"
        :value="state.filter.value"
        autocomplete="off"
        @input="filter(state.filter.column, read($event))"
      >
      <div class="flex w-full flex-wrap items-center justify-between gap-2 text-sm text-muted">
        <span role="status" class="reply-pill reply-tone-sky">{{ node.rows.length }} / {{ node.total }} · {{ selected.length }} selected</span>
        <button type="button" class="reply-btn reply-btn-quiet" @click="resetView">
          <span aria-hidden="true">↺</span> {{ node.selectionId ? 'Reset view' : 'Clear filters and selection' }}
        </button>
      </div>
    </fieldset>
    <ReplyAnalysis :node="node" @apply="update({ aggregate: $event })" />
    <fieldset v-if="editable.length" class="space-y-2 text-sm" :disabled="node.disabled">
      <details class="reply-details space-y-2">
        <summary>
          Paste or fill editable cells
        </summary>
        <label>Tab-separated {{ editable.map(columnTitle).join(', ') }} · {{ selected.length ? 'selected visible' : 'visible' }} rows in order
          <textarea v-model="paste" maxlength="8000" autocomplete="off" />
        </label>
        <button type="button" class="reply-btn me-1" @click="bulk(false)">
          <span aria-hidden="true">📋</span> Paste rows
        </button>
        <button type="button" class="reply-btn" @click="bulk(true)">
          <span aria-hidden="true">⬇</span> Fill down
        </button>
      </details>
      <div v-if="pending.length" class="reply-card space-y-1">
        <strong class="font-heading font-extrabold"><span aria-hidden="true">✏️ </span>Review edits · calculations use committed values</strong>
        <ul class="max-h-40 overflow-auto">
          <li v-for="change of node.review" :key="`${change.row}.${change.column}`">
            {{ change.row }} · {{ change.column }} · {{ displayValue(change.before) }} → {{ change.value }}
            <span v-if="!change.valid" class="reply-pill reply-tone-danger">Invalid</span>
          </li>
        </ul>
        <button
          type="button"
          class="reply-btn reply-btn-primary me-1"
          :disabled="node.review.some(c => !c.valid)"
          @click="update({ pending: undefined, committed: combine(state.committed ?? [], pending) })"
        >
          <span aria-hidden="true">✅</span> Commit locally
        </button>
        <button type="button" class="reply-btn reply-btn-danger" @click="update({ pending: undefined })">
          <span aria-hidden="true">🗑</span> Discard edits
        </button>
      </div>
    </fieldset>
    <div
      tabindex="0"
      role="region"
      :aria-label="node.label"
      class="reply-table max-h-96 overflow-auto"
    >
      <table class="text-start">
        <caption class="sr-only">
          {{ node.label }}
        </caption>
        <thead class="sticky top-0">
          <tr>
            <th scope="col" class="p-2">
              Select
            </th>
            <th
              v-for="col in node.columns"
              :key="col.id"
              scope="col"
              class="p-0"
              :aria-sort="state.sort !== col.id ? 'none' : state.descending ? 'descending' : 'ascending'"
            >
              <button
                type="button"
                class="min-h-11 px-3 font-semibold"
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
          <template v-for="(row, index) in node.rows" :key="row.id">
            <tr :class="selected.includes(row.id) || node.related?.includes(row.id) ? 'bg-soft' : { 'reply-stripe': index % 2 === 1 }">
              <td class="p-0">
                <label class="min-h-11 cursor-pointer items-center justify-center">
                  <input
                    type="checkbox"
                    :aria-label="`Select ${row.id}`"
                    :checked="selected.includes(row.id)"
                    class="size-4 accent-primary"
                    :disabled="locked"
                    @change="select(toggleOption(selected, row.id))"
                  >
                </label>
              </td>
              <td
                v-for="(col, i) in node.columns"
                :key="col.id"
                class="px-3 py-1 text-sm text-ink"
                :class="{ 'text-end tabular-nums': col.type === 'number' }"
              >
                <label v-if="col.editable">
                  <input
                    class="min-w-24"
                    type="text"
                    :aria-label="`${row.id} · ${columnTitle(col)}`"
                    maxlength="200"
                    autocomplete="off"
                    :disabled="node.disabled"
                    :aria-invalid="node.review.some(c => c.row === row.id && c.column === col.id && !c.valid)"
                    :value="pending.find(c => c.row === row.id && c.column === col.id)?.value ?? row.cells[i] ?? ''"
                    @input="stage([{ row: row.id, column: col.id, value: read($event) }])"
                  >
                  <small v-if="col.min != null || col.max != null">{{ col.min ?? '−∞' }} – {{ col.max ?? '∞' }}</small>
                </label>
                <button
                  v-if="!i"
                  type="button"
                  class="min-h-11 font-semibold text-accent underline decoration-dotted underline-offset-4"
                  :aria-expanded="expanded.includes(row.id)"
                  @click="expanded = toggleOption(expanded, row.id)"
                >
                  {{ col.editable ? 'Details' : displayValue(row.cells[i]) }} <span aria-hidden="true">{{ expanded.includes(row.id) ? '−' : '+' }}</span>
                </button>
                <span v-else-if="!col.editable">{{ displayValue(row.cells[i]) }}</span>
              </td>
            </tr>
            <tr v-if="expanded.includes(row.id)">
              <td :colspan="node.columns.length + 1" class="bg-inset p-3 whitespace-normal">
                <dl class="max-w-[50vw] space-y-2 text-sm">
                  <div v-for="(col, i) in node.columns" :key="col.id">
                    <dt>{{ columnTitle(col) }}</dt>
                    <dd class="text-ink">
                      {{ displayValue(row.cells[i]) }}
                      <button
                        v-if="String(row.cells[i]).length <= 200"
                        type="button"
                        class="reply-btn reply-chip"
                        :aria-label="`Filter by ${columnTitle(col)}`"
                        :disabled="node.disabled"
                        @click="filter(col.id, row.cells[i] === null ? null : String(row.cells[i]))"
                      >
                        Filter by this value
                      </button>
                    </dd>
                  </div>
                </dl>
                <button type="button" class="reply-btn mt-1" @click="copy(row)">
                  <span aria-hidden="true">📋</span> Copy row
                </button>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
    </div>
  </div>
</template>
