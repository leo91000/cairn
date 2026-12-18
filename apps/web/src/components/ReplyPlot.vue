<script setup lang="ts">
import type { Dataset } from '../interactive-reply'
import { computed } from 'vue'
import { columnTitle, displayValue } from '../interactive-reply'

const props = defineProps<{ node: Dataset }>()
const colors = ['accent', 'success', 'answer', 'danger', 'warning', 'ink', 'muted']
const dashes = ['', '8 3', '3 3', '10 2 2 2', '4 8', '2 5', '12 5']
const width = 480
const height = 180
const plot = computed(() => {
  const { rows, columns, plot } = props.node
  const scatter = plot === 'scatter'
  const stacked = plot === 'stacked'
  const x = rows.map(row => row.cells[0])
  if (rows.some(row => row.cells.includes(null)))
    return
  const left = scatter ? Math.min(...x.map(Number)) : x[0]
  const right = scatter ? Math.max(...x.map(Number)) : x.at(-1)
  const values = rows.map(row => row.cells.slice(1).map(Number))
  const max = Math.max(...values.map(row => stacked ? row.reduce((sum, n) => sum + n, 0) : Math.max(...row))) || 1
  const band = width / rows.length
  const barWidth = band * 0.8 / (stacked ? 1 : columns.length - 1)
  const series = columns.slice(1).map((col, i) => {
    const points = values.map((row, j) => {
      const offset = stacked ? row.slice(0, i).reduce((sum, n) => sum + n, 0) : 0
      const center = rows.length === 1 ? width / 2 : width * j / (rows.length - 1)
      const position = scatter && left !== right ? width * (Number(x[j]) - Number(left)) / (Number(right) - Number(left)) : scatter ? width / 2 : center
      return {
        label: `${displayValue(x[j])} · ${columnTitle(col)} · ${displayValue(row[i])}`,
        x: position,
        y: height - height * (row[i]! + offset) / max,
        start: band * (j + 0.1) + (stacked ? 0 : barWidth * i),
        h: height * row[i]! / max,
      }
    })
    return {
      col,
      color: `var(--color-${colors[i]})`,
      dash: dashes[i],
      points,
      line: points.map(p => `${p.x},${p.y}`).join(' '),
    }
  })
  return {
    max,
    series,
    left,
    right,
    barWidth,
  }
})
</script>

<template>
  <figure v-if="plot" class="space-y-2 text-xs">
    <figcaption class="flex flex-wrap gap-3">
      <span v-for="(series, i) in plot.series" :key="series.col.id" class="flex min-w-0 items-center gap-1">
        <svg
          width="20"
          height="6"
          aria-hidden="true"
          class="shrink-0"
        >
          <path
            d="M0 3 H20"
            :stroke="series.color"
            stroke-width="4"
            :stroke-dasharray="series.dash"
          />
        </svg>
        {{ i + 1 }} · {{ columnTitle(series.col) }}
      </span>
    </figcaption>
    <div class="flex gap-2" aria-hidden="true" dir="ltr">
      <div class="flex max-w-[25%] flex-col justify-between text-end tabular-nums text-muted">
        <span>{{ plot.max.toLocaleString(undefined, { maximumFractionDigits: 6 }) }}</span><span>0</span>
      </div>
      <svg :viewBox="`-6 -6 ${width + 12} ${height + 12}`" class="w-full min-w-0">
        <path :d="`M0 0 V${height} H${width} M0 0 H${width} M0 ${height / 2} H${width}`" stroke="var(--color-control)" fill="none" />
        <g v-for="(series, i) in plot.series" :key="series.col.id" :fill="series.color">
          <template v-if="node.plot === 'bar' || node.plot === 'stacked'">
            <rect
              v-for="(p, j) in series.points"
              :key="j"
              :x="p.start"
              :y="p.y"
              :width="plot.barWidth"
              :height="p.h"
            ><title>{{ p.label }}</title></rect>
          </template>
          <template v-else>
            <polygon v-if="node.plot === 'area' && node.rows.length > 1" :points="`0,${height} ${series.line} ${width},${height}`" opacity=".14" />
            <polyline
              v-if="node.plot !== 'scatter'"
              fill="none"
              :points="series.line"
              :stroke="series.color"
              stroke-width="3"
              :stroke-dasharray="series.dash"
            />
            <template v-for="(p, j) in series.points" :key="j">
              <rect
                v-if="i % 2"
                :x="p.x - 3"
                :y="p.y - 3"
                width="6"
                height="6"
              ><title>{{ p.label }}</title></rect>
              <circle
                v-else
                :cx="p.x"
                :cy="p.y"
                r="3"
              ><title>{{ p.label }}</title></circle>
            </template>
          </template>
        </g>
      </svg>
    </div>
    <div dir="ltr" class="flex justify-between gap-2 text-muted">
      <span>{{ displayValue(plot.left) }}</span>
      <span>{{ columnTitle(node.columns[0]!) }}</span>
      <span v-if="plot.left !== plot.right">{{ displayValue(plot.right) }}</span>
    </div>
  </figure>
  <p v-else class="text-muted">
    Some values are missing. Review the data below.
  </p>
</template>
