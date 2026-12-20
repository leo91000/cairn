<script setup lang="ts">
import type { Dataset, TableState } from '../interactive-reply'
import { computed, ref } from 'vue'
import { columnTitle, displayValue, toggleOption } from '../interactive-reply'

const props = defineProps<{ node: Dataset }>()
const emit = defineEmits<{ update: [TableState], select: [string[]] }>()
const scene = computed(() => props.node.scene)
const state = computed(() => props.node.value)
// Data series take tones 0 to 6, the seven chart colours of the reply series palette. The chart
// program also draws targets, negative waterfall steps and the critical path with tone 3: only
// those keep the danger colour, so no series shares it. Tone 7 draws muted guides.
const guide = 7
const color = (i: number) => `var(--color-series-${i % 7})`
const flagged = computed(() => props.node.plot === 'waterfall' || ['calendar', 'timeline', 'gantt'].includes(props.node.plot!))

function paint(tone: number, kind: string, index: number) {
  if (tone === guide)
    return 'var(--color-muted)'
  // The target line comes last, after every series.
  const target = kind === 'l' && props.node.targetLine !== undefined && index === scene.value!.marks.length - 1
  return tone === 3 && (flagged.value || target) ? 'var(--color-danger)' : color(tone)
}

// One dash per series; guides keep the long dash of sequence lifelines.
const dashes = ['', '8 3', '3 3', '10 2 2 2', '4 8', '2 5', '12 5', '12 5']
const muted = computed(() => state.value.hidden ?? [])
const locked = computed(() => props.node.disabled || props.node.locked)
const anchor = ref<string>()
const details = computed(() => props.node.rows.map(row => row.cells.map((cell, j) => `${columnTitle(props.node.columns[j]!)} · ${displayValue(cell)}`).join(' / ')))
const cursor = computed(() => Math.max(0, props.node.rows.findIndex(row => row.id === props.node.selected.at(-1))))
const focus = computed(() => new Set([...props.node.selected, ...props.node.related ?? []]))
const marks = computed(() => scene.value?.marks.map(([kind, index, tone, opacity, ...points], i) => {
  const row = props.node.rows[index]?.id
  const active = row && focus.value.has(row)
  return {
    kind,
    index,
    row,
    active,
    tone,
    paint: paint(tone, kind, i),
    opacity: row && focus.value.size && !active ? opacity * 0.35 : opacity,
    points,
    x: points[0],
    y: points[1],
    w: points[2],
    h: points[3],
  }
}))

function select(i: number) {
  if (locked.value || !props.node.rows[i])
    return
  const start = props.node.rows.findIndex(row => row.id === anchor.value)
  const chosen = start < 0 ? [props.node.rows[i]!] : props.node.rows.slice(Math.min(i, start), Math.max(i, start) + 1)
  anchor.value = undefined
  emit('select', chosen.map(row => row.id))
}
</script>

<template>
  <figure v-if="scene" class="space-y-2 text-xs">
    <figcaption class="flex flex-wrap items-center gap-x-2 gap-y-1">
      <strong class="reply-pill reply-tone-info capitalize">{{ node.plot }}</strong>
      <span v-if="node.zone">{{ node.zone }}</span>
      <template v-for="(series, i) of node.columns.slice(1)" :key="series.id">
        <button
          v-if="node.toggleSeries"
          type="button"
          class="reply-btn reply-chip aria-[pressed=false]:line-through"
          :aria-pressed="!muted.includes(series.id)"
          :disabled="node.disabled || (!muted.includes(series.id) && muted.length === node.columns.length - 2)"
          @click="emit('update', { hidden: toggleOption(muted, series.id) })"
        >
          <svg width="20" height="6" aria-hidden="true"><path
            d="M0 3 H20"
            :stroke="color(i)"
            stroke-width="4"
            :stroke-dasharray="dashes[i]"
          /></svg>
          {{ columnTitle(series) }}
        </button>
        <span v-else-if="!node.zone">{{ columnTitle(series) }}</span>
      </template>
      <span v-if="node.targetLine !== undefined" class="reply-pill reply-tone-danger">Target · {{ displayValue(node.targetLine) }}</span>
    </figcaption>
    <div class="max-h-96 overflow-auto rounded-card border border-line bg-inset p-3" dir="ltr">
      <div :style="{ width: `${(state.zoom ?? 1) * 100}%` }">
        <div v-if="scene.scale" class="text-muted">
          {{ displayValue(scene.scale[0]) }} – {{ displayValue(scene.scale[1]) }}{{ node.plot === 'composition' ? '%' : '' }}
        </div>
        <svg :viewBox="`-6 -6 492 ${scene.height + 12}`" class="w-full" aria-hidden="true">
          <g
            v-for="(shape, i) in marks"
            :key="i"
            :opacity="shape.opacity"
            :class="{ 'cursor-pointer': shape.row && !locked }"
            :fill="shape.paint"
            :stroke="shape.active ? 'var(--color-ink)' : 'none'"
            stroke-width="2"
            @click="select(shape.index)"
          >
            <title v-if="shape.row">{{ details[shape.index] }}</title>
            <rect
              v-if="shape.kind === 'r'"
              :x="shape.x"
              :y="shape.y"
              :width="shape.w"
              :height="shape.h"
              :rx="Math.min(4, shape.w! / 2, shape.h! / 2)"
            />
            <circle
              v-else-if="shape.kind === 'd'"
              :cx="shape.x"
              :cy="shape.y"
              :r="shape.active ? 6 : 4"
            />
            <polygon v-else-if="shape.kind === 'p'" :points="shape.points.join(' ')" pointer-events="none" />
            <line
              v-else-if="shape.tone === guide && shape.points.length === 4 && shape.y === shape.h"
              :x1="shape.x"
              :y1="shape.y"
              :x2="shape.w"
              :y2="shape.h"
              :stroke="shape.paint"
              pointer-events="none"
            />
            <polyline
              v-else
              :points="shape.points.join(' ')"
              fill="none"
              :stroke="shape.paint"
              :stroke-dasharray="dashes[shape.tone]"
              pointer-events="none"
            />
          </g>
          <text
            v-for="([x, y, text], i) of scene.labels"
            :key="i"
            :x="x"
            :y="y"
            text-anchor="middle"
            dominant-baseline="central"
            fill="var(--color-ink)"
            font-size="12"
            pointer-events="none"
          >{{ text }}</text>
        </svg>
        <div v-if="scene.axis" class="flex justify-between gap-2 text-muted">
          <span>{{ displayValue(scene.axis[0]) }}</span>
          <span>{{ columnTitle(node.columns[node.zone || ['box', 'distribution', 'histogram'].includes(node.plot!) ? 1 : 0]!) }}</span>
          <span>{{ displayValue(scene.axis[1]) }}</span>
        </div>
      </div>
    </div>
    <p v-for="note in scene.notes" :key="note">
      {{ note }}
    </p>
    <p v-if="node.critical">
      Critical path · {{ node.critical.join(' → ') }}
    </p>
    <p v-for="(note, i) of node.annotations" :key="i">
      <button
        type="button"
        class="reply-btn reply-chip"
        :disabled="locked || !node.rows.some(row => row.id === note.row)"
        @click="emit('select', [note.row])"
      >
        {{ note.row }} · {{ note.label }}
      </button>
    </p>
    <div class="flex flex-wrap items-center gap-1">
      <button
        type="button"
        class="reply-btn"
        :disabled="node.disabled"
        @click="emit('update', { zoom: state.zoom === 4 ? 1 : (state.zoom ?? 1) * 2 })"
      >
        <span aria-hidden="true">🔍</span> Zoom · {{ state.zoom ?? 1 }}×
      </button>
      <button
        type="button"
        class="reply-btn"
        :disabled="locked"
        @click="anchor = anchor ? undefined : node.rows[cursor]!.id"
      >
        <span aria-hidden="true">↔</span> {{ anchor ? `Cancel range · ${anchor}` : 'Start range' }}
      </button>
      <button
        v-if="node.edges"
        type="button"
        class="reply-btn"
        :aria-pressed="!!state.trace"
        :disabled="node.disabled"
        @click="emit('update', { trace: !state.trace })"
      >
        {{ state.trace ? 'Stop tracing' : 'Trace dependencies' }}
      </button>
      <button
        v-if="node.edges"
        type="button"
        class="reply-btn"
        :disabled="node.disabled || (!state.collapsed?.length && !node.selected.length)"
        @click="emit('update', { collapsed: state.collapsed?.length ? [] : node.selected })"
      >
        {{ state.collapsed?.length ? 'Expand all' : 'Collapse selected' }}
      </button>
    </div>
    <label v-if="node.rows.length > 1">
      {{ anchor ? 'Select range end' : 'Explore rows' }} · {{ details[cursor] }}
      <input
        type="range"
        min="0"
        :max="node.rows.length - 1"
        :value="cursor"
        :disabled="locked"
        :aria-valuetext="details[cursor]"
        :style="{ '--fill': `${node.rows.length > 1 ? 100 * cursor / (node.rows.length - 1) : 0}%` }"
        @change="select(Number(($event.target as HTMLInputElement).value))"
      >
    </label>
    <details v-if="node.edges" class="reply-details">
      <summary>
        Connections · {{ node.edges.length }}
      </summary>
      <p v-for="([a, b], i) of node.edges" :key="i" :class="{ 'font-bold': focus.has(a) || focus.has(b) }">
        {{ a }} → {{ b }}
      </p>
    </details>
  </figure>
  <p v-else class="text-muted">
    Review missing values below.
  </p>
</template>
