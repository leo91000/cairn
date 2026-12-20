<script setup lang="ts">
import type { Aggregate, Dataset } from '../interactive-reply'
import { computed, ref, watch } from 'vue'
import { columnTitle, displayValue } from '../interactive-reply'

const props = defineProps<{ node: Dataset }>()
const emit = defineEmits<{ apply: [Aggregate | undefined] }>()
const by = ref('')
const pivot = ref('')
const value = ref('')
const op = ref('count')
const p = ref(50)
const text = computed(() => props.node.columns.find(c => c.id === value.value)?.type === 'string')

// Avoid resetting an in-progress calculation on every row edit. A new
// effective spec, changed schema or explicit restore owns the controls.
watch(() => JSON.stringify([props.node.columns, props.node.analysis?.spec, props.node.value.aggregate]), () => {
  const initial = props.node.analysis?.spec
  by.value = initial?.by ?? ''
  pivot.value = initial?.pivot ?? ''
  value.value = initial?.column ?? props.node.columns.find(c => c.type === 'number')?.id ?? props.node.columns[0]!.id
  op.value = initial?.op ?? 'count'
  p.value = initial?.p ?? 50
}, { immediate: true })

function apply() {
  const operation = text.value ? 'count' : op.value
  emit('apply', {
    by: by.value || undefined,
    pivot: pivot.value || undefined,
    column: value.value,
    op: operation,
    p: operation === 'percentile' ? p.value : undefined,
  })
}
</script>

<template>
  <div class="space-y-2 text-sm">
    <details class="reply-details">
      <summary>
        Group, pivot and total
      </summary>
      <fieldset class="flex flex-wrap items-end gap-2" :disabled="node.disabled">
        <label>Group by
          <select v-model="by">
            <option value="">All rows</option>
            <option v-for="col of node.columns" :key="col.id" :value="col.id">{{ col.label }}</option>
          </select>
        </label>
        <label>Pivot
          <select v-model="pivot">
            <option value="">None</option>
            <option v-for="col of node.columns" :key="col.id" :value="col.id">{{ col.label }}</option>
          </select>
        </label>
        <label>Values
          <select v-model="value">
            <option v-for="col of node.columns" :key="col.id" :value="col.id">{{ columnTitle(col) }}</option>
          </select>
        </label>
        <label v-if="!text">Statistic
          <select v-model="op">
            <option v-for="stat in ['count', 'sum', 'mean', 'min', 'max', 'percentile']" :key="stat">{{ stat }}</option>
          </select>
        </label>
        <label v-if="!text && op === 'percentile'">Percentile
          <input
            v-model.number="p"
            min="0"
            max="100"
            type="number"
          >
        </label>
        <button
          type="button"
          class="reply-btn reply-btn-primary"
          :disabled="!text && op === 'percentile' && (!Number.isFinite(p) || p < 0 || p > 100)"
          @click="apply"
        >
          <span aria-hidden="true">🧮</span> Calculate
        </button>
        <button
          v-if="node.value.aggregate"
          type="button"
          class="reply-btn"
          @click="emit('apply', undefined)"
        >
          <span aria-hidden="true">↺</span> Restore
        </button>
      </fieldset>
    </details>
    <div
      v-if="node.analysis"
      class="max-h-60 overflow-auto rounded-card border border-line bg-lilac/60 px-3.5 py-2.5"
      tabindex="0"
      role="region"
      aria-label="Aggregation"
    >
      <strong class="font-heading font-extrabold">{{ node.analysis.spec.column }} · {{ node.analysis.spec.op }} {{ node.analysis.spec.p }} · {{ displayValue(node.analysis.total) }}</strong>
      <table v-if="node.analysis.spec.pivot || node.analysis.spec.by">
        <thead>
          <tr>
            <th scope="col">
              {{ node.analysis.spec.by }} {{ node.analysis.spec.pivot }}
            </th>
            <th v-for="(h, i) of node.analysis.headings" :key="i" scope="col">
              {{ node.analysis.spec.pivot ? displayValue(h) : node.analysis.spec.op }}
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="(group, i) of node.analysis.groups" :key="i">
            <th scope="row">
              {{ node.analysis.spec.by ? displayValue(group.key) : 'All' }}
            </th>
            <td v-for="(cell, j) of group.cells" :key="j" class="px-2 text-end tabular-nums">
              {{ displayValue(cell) }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>
