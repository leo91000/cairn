<script setup lang="ts">
import type { Explorer, ExplorerState, ReplyActions } from '../interactive-reply'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { toggleOption } from '../interactive-reply'
import { onSeriesColor, seriesColor, seriesTone } from '../reply-look'

const props = defineProps<{ node: Explorer, actions: ReplyActions }>()
const view = computed(() => props.node.explorer)
const entries = computed(() => view.value.entries)
const cursor = computed(() => entries.value.findIndex(entry => entry.id === view.value.focus))
const active = computed(() => entries.value[cursor.value]!)
const hidden = computed(() => props.node.value.hidden ?? [])
const steps = computed(() => active.value.next ?? entries.value.slice(cursor.value + 1, cursor.value + 2).map(item => item.id))
const frame = ref<HTMLElement>()
const running = ref(0)
const reduced = ref(false)
const visible = ref(false)
const zoom = computed(() => view.value.zoom)
const color = seriesColor
const icon = computed(() => ({ map: '🗺', trace: '⏱', machine: '🔁' })[props.node.kind])
const modes = computed(() => view.value.resourceUnit ? ['waterfall', 'flame', 'resources'] : ['waterfall', 'flame'])

function change(update: ExplorerState, automatic = false) {
  if (props.node.disabled)
    return
  if (!automatic)
    running.value = 0
  props.actions.change(props.node.id, { ...props.node.value, ...update }, automatic)
}

function toggleLayer(layer: string) {
  const update: ExplorerState = { hidden: toggleOption(hidden.value, layer) }
  if (active.value.layer === layer)
    update.focus = undefined
  if (entries.value.some(item => item.layer === layer && item.id === props.node.value.measure))
    update.measure = undefined
  change(update)
}

function toggle() {
  if (!props.node.disabled && !reduced.value && visible.value && steps.value.length)
    running.value = running.value ? 0 : Math.min(60, Math.floor(120000 / view.value.interval))
}

// Playback is always an explicit local gesture. Stop on visibility loss, a
// new definition, reduced motion, disabled controls or after a bounded run.
let observer: IntersectionObserver | undefined
const motion = window.matchMedia('(prefers-reduced-motion: reduce)')

function updateMotion() {
  reduced.value = motion.matches
  if (motion.matches)
    running.value = 0
}

function background() {
  if (document.hidden)
    running.value = 0
}

// Trace durations sit inside their bar when they fit the lane's measured width.
const lanes = ref<HTMLElement>()
const laneWidth = ref(320)
let resize: ResizeObserver | undefined

onMounted(() => {
  if (typeof ResizeObserver !== 'undefined') {
    resize = new ResizeObserver(([entry]) => {
      laneWidth.value = entry?.contentRect.width ?? laneWidth.value
    })
    watch(lanes, (element, previous) => {
      if (previous)
        resize?.unobserve(previous)
      if (element)
        resize?.observe(element)
    }, { immediate: true })
  }

  updateMotion()
  motion.addEventListener('change', updateMotion)
  document.addEventListener('visibilitychange', background)
  // Without the observer (older browsers, tests) the explorer counts as on screen.
  if (typeof IntersectionObserver === 'undefined') {
    visible.value = true
    return
  }

  observer = new IntersectionObserver((entries) => {
    visible.value = !!entries.at(-1)?.isIntersecting
    if (!visible.value)
      running.value = 0
  })
  observer.observe(frame.value!)
})

onBeforeUnmount(() => {
  motion.removeEventListener('change', updateMotion)
  document.removeEventListener('visibilitychange', background)
  observer?.disconnect()
  resize?.disconnect()
})

watch(() => JSON.stringify([props.node.kind, props.node.disabled, view.value.source, view.value.interval, entries.value]), () => running.value = 0)
watch([running, () => view.value.focus], (_, __, cleanup) => {
  if (!running.value)
    return
  const next = steps.value[0]
  if (!next) {
    running.value = 0
    return
  }

  const timer = setTimeout(() => {
    if (document.hidden || !visible.value || motion.matches || props.node.disabled) {
      running.value = 0
      return
    }

    running.value--
    change({ focus: next }, true)
  }, view.value.interval)
  cleanup(() => clearTimeout(timer))
})

const x = ref(0)
const y = ref(0)

function pan(dx: number, dy: number) {
  const bound = (n: number) => Math.min(1 - 1 / zoom.value, Math.max(0, n))
  x.value = bound(x.value + dx)
  y.value = bound(y.value + dy)
}

const marks = computed(() => view.value.marks.map(mark => ({
  ...mark,
  label: entries.value.find(entry => entry.id === mark.id)!.label,
  selected: mark.id === view.value.focus,
  points: mark.xy.map((n, i) => n * (i % 2 ? 240 : 480)),
})))

// Map pins and labels are HTML over the scene, placed in the current viewBox. Both
// the SVG and the pins fill an inset box: its margins keep an edge pin (above its
// point) and its label (below) inside the map at 1×. Labels near a side align inwards.
const scene = ref<HTMLElement>()
const pins = computed(() => marks.value.filter(mark => mark.shape === 'point').map((mark) => {
  const left = (mark.points[0]! / 480 - x.value) * zoom.value
  return {
    ...mark,
    left: `${left * 100}%`,
    top: `${(mark.points[1]! / 240 - y.value) * zoom.value * 100}%`,
    align: left < 0.2 ? 'start' : left > 0.8 ? 'end' : undefined,
  }
}))
// Draw regions before paths so overlapping paths always render and receive clicks on top.
const shapes = computed(() => [
  ...marks.value.filter(mark => mark.shape === 'region'),
  ...marks.value.filter(mark => mark.shape === 'path'),
])

// Trace bars as waterfall lanes: one lane per span, or per level in flame mode.
const flame = computed(() => view.value.mode === 'flame')
const traceLanes = computed(() => {
  if (props.node.kind !== 'trace')
    return []
  const rows = new Map<number, typeof marks.value>()
  for (const mark of marks.value)
    rows.set(mark.xy[1]!, [...rows.get(mark.xy[1]!) ?? [], mark])
  const width = flame.value ? laneWidth.value : laneWidth.value * 0.68 - 8
  return [...rows.entries()].sort(([a], [b]) => a - b).map(([key, row]) => {
    const first = entries.value.find(entry => entry.id === row[0]!.id)!
    return {
      key,
      label: first.label,
      level: first.level ?? 0,
      bars: row.map((mark) => {
        const entry = entries.value.find(item => item.id === mark.id)!
        const start = (mark.xy[0]! - x.value) * zoom.value
        const size = mark.xy[2]! * zoom.value
        const end = start + size
        const text = flame.value ? entry.label : view.value.mode === 'resources' ? `${entry.resource ?? ''} ${view.value.resourceUnit ?? ''}` : `${entry.duration ?? ''} ms`
        const textPx = text.length * 6.6 + 16
        const visibleStart = Math.max(0, start)
        const visibleEnd = Math.min(1, end)
        const visibleSpan = Math.max(0, visibleEnd - visibleStart)
        const inside = visibleSpan * width >= textPx
        const onScreen = end > 0 && start < 1
        const rightSpace = (1 - end) * width
        const leftSpace = start * width
        return {
          id: mark.id,
          label: entry.label,
          selected: mark.selected,
          color: mark.color,
          start,
          end,
          size,
          text,
          inside,
          outside: !inside && !flame.value && onScreen,
          outsideRight: rightSpace >= textPx || rightSpace >= leftSpace,
          inset: start < 0 ? `${-start * width}px` : undefined,
        }
      }),
    }
  })
})

const origin = computed(() => entries.value.find(entry => entry.id === props.node.value.measure))
// The pill rounds for reading; the caption and the program keep the measured value.
const distance = (km: number) => km >= 100 ? Math.round(km) : Math.round(km * 10) / 10
const measured = computed(() => origin.value && active.value.shape === 'point' && active.value.id !== origin.value.id && active.value.distance !== undefined
  ? `${distance(active.value.distance)} km · ${origin.value.label} → ${active.value.label}`
  : '')
// Trace lanes only scroll horizontally.
const panButtons = computed(() => {
  const all = [[-1, 0, 'Pan left', '←'], [1, 0, 'Pan right', '→'], [0, -1, 'Pan up', '↑'], [0, 1, 'Pan down', '↓']] as const
  return props.node.kind === 'trace' ? all.slice(0, 2) : all
})

watch([zoom, () => view.value.focus, () => view.value.mode], () => {
  const mark = marks.value.find(m => m.selected)
  const center = 0.5 / zoom.value
  pan((mark?.xy[0] ?? 0) - center - x.value, (mark?.xy[1] ?? 0) - center - y.value)
}, { immediate: true })

const dragging = ref(false)
let drag: {
  x: number
  y: number
  id: number
  mark?: string
  moved: boolean
} | undefined

function down(e: PointerEvent) {
  if (!e.isPrimary || e.button !== 0 || props.node.disabled)
    return
  const mark = (e.target as Element).closest('[data-mark]')?.getAttribute('data-mark') ?? undefined
  drag = {
    x: e.clientX,
    y: e.clientY,
    id: e.pointerId,
    moved: false,
    mark,
  }
}

function move(e: PointerEvent) {
  if (!drag || drag.id !== e.pointerId)
    return
  const trace = props.node.kind === 'trace'
  if (zoom.value === 1) {
    if (!drag.moved && Math.hypot(e.clientX - drag.x, e.clientY - drag.y) >= 4)
      drag.moved = true
    return
  }

  const target = trace
    ? lanes.value?.querySelector('.reply-lane') ?? e.currentTarget as Element
    : scene.value ?? e.currentTarget as Element
  const box = target.getBoundingClientRect()
  if (!box.width || (!trace && !box.height))
    return
  const distance = trace ? Math.abs(e.clientX - drag.x) : Math.hypot(e.clientX - drag.x, e.clientY - drag.y)
  if (!drag.moved && distance < 4)
    return
  if (!drag.moved) {
    drag.moved = true
    dragging.value = true
    try {
      ;(e.currentTarget as Element).setPointerCapture(e.pointerId)
    }
    catch {}
  }

  pan((drag.x - e.clientX) / box.width / zoom.value, trace ? 0 : (drag.y - e.clientY) / box.height / zoom.value)
  drag.x = e.clientX
  drag.y = e.clientY
}

function up(e: PointerEvent) {
  if (!drag || drag.id !== e.pointerId)
    return
  const target = (e.target as Element).closest('[data-mark]')?.getAttribute('data-mark') ?? undefined
  if (!drag.moved && drag.mark && (zoom.value > 1 || target === drag.mark))
    change({ focus: drag.mark })
  drag = undefined
  dragging.value = false
}

function cancel() {
  drag = undefined
  dragging.value = false
}

function keyboard(event: KeyboardEvent) {
  if (props.node.disabled || event.altKey || event.metaKey || event.ctrlKey)
    return
  const delta = 0.25 / zoom.value
  switch (event.key) {
    case ' ':
      toggle()
      break
    case 'ArrowLeft':
      if (!marks.value.length)
        return
      pan(-delta, 0)
      break
    case 'ArrowRight':
      if (!marks.value.length)
        return
      pan(delta, 0)
      break
    case 'ArrowDown':
    case 'ArrowUp':
      if (props.node.kind === 'trace' || !marks.value.length)
        return
      pan(0, event.key === 'ArrowDown' ? delta : -delta)
      break
    case '+':
      if (zoom.value < 4 && marks.value.length)
        change({ zoom: zoom.value * 2 })
      break
    case '-':
      if (zoom.value > 1)
        change({ zoom: zoom.value / 2 })
      break
    case 'Enter':
      if (steps.value.length)
        change({ focus: steps.value[0] })
      break
    default:
      return
  }

  event.stopPropagation()
  event.preventDefault()
}
</script>

<template>
  <section class="space-y-3 text-sm" :aria-label="node.label">
    <div class="flex flex-wrap items-baseline gap-x-2">
      <strong class="font-heading text-[15px] font-extrabold"><span aria-hidden="true" class="me-1.5">{{ icon }}</span>{{ node.label }}</strong>
      <p class="text-xs text-muted">
        <span aria-hidden="true">· </span>{{ view.source }}
      </p>
    </div>
    <div v-if="view.layers || measured" class="flex flex-wrap items-center gap-1">
      <button
        v-for="(layer, i) in view.layers"
        :key="layer"
        type="button"
        class="reply-btn reply-chip aria-[pressed=false]:line-through"
        :class="seriesTone(i)"
        :aria-pressed="!hidden.includes(layer)"
        :disabled="node.disabled || (!hidden.includes(layer) && hidden.length + 1 === view.layers!.length)"
        @click="toggleLayer(layer)"
      >
        <span aria-hidden="true" class="size-2.5 rounded-full" :style="{ background: color(i) }" />{{ layer }}
      </button>
      <span v-if="measured" class="reply-pill reply-tone-info ms-auto text-[13px]" aria-hidden="true">📏 {{ measured }}</span>
    </div>
    <div v-if="view.mode" class="reply-segments w-fit max-w-full">
      <button
        v-for="mode of modes"
        :key="mode"
        type="button"
        class="reply-segment capitalize"
        :aria-pressed="view.mode === mode"
        :disabled="node.disabled"
        @click="change({ mode })"
      >
        {{ mode === 'resources' ? `Resources · ${view.resourceUnit}` : mode }}
      </button>
    </div>
    <div
      ref="frame"
      class="space-y-2 rounded-card border border-line bg-inset p-2.5 focus-visible:outline-2 focus-visible:outline-accent"
      role="group"
      :tabindex="node.disabled ? -1 : 0"
      :aria-label="marks.length ? 'Enter advances, Space plays, plus and minus zoom, arrows pan' : 'Enter advances, Space plays'"
      @keydown.self="keyboard"
    >
      <div
        v-if="marks.length && node.kind !== 'trace'"
        class="reply-map relative aspect-[2/1] min-h-44 w-full overflow-hidden rounded-card"
        :class="{ 'touch-none cursor-grab': zoom > 1 }"
        aria-hidden="true"
        @pointerdown="down"
        @pointermove="move"
        @pointerup="up"
        @pointercancel="cancel"
      >
        <div ref="scene" class="reply-map-scene">
          <!-- Selection halos are opaque: the light halo keeps 3:1 against the map only at full strength. -->
          <svg class="absolute inset-0 size-full overflow-visible" :viewBox="`${x * 480} ${y * 240} ${480 / zoom} ${240 / zoom}`" preserveAspectRatio="none">
            <g
              v-for="mark in shapes"
              :key="mark.id"
              :data-mark="mark.id"
              class="cursor-pointer"
              fill="none"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <title>{{ mark.label }}</title>
              <template v-if="mark.shape === 'region'">
                <polygon
                  v-if="mark.selected"
                  :points="mark.points.join(' ')"
                  stroke="var(--color-halo)"
                  stroke-width="7"
                />
                <polygon
                  :points="mark.points.join(' ')"
                  :fill="color(mark.color)"
                  fill-opacity="0.24"
                  :stroke="color(mark.color)"
                  stroke-width="2.5"
                />
              </template>
              <template v-else>
                <!-- Wide solid hit target so clicks in dash gaps or slightly off-line still select the path. -->
                <polyline
                  :points="mark.points.join(' ')"
                  stroke="transparent"
                  stroke-width="14"
                />
                <polyline
                  v-if="mark.selected"
                  :points="mark.points.join(' ')"
                  stroke="var(--color-halo)"
                  stroke-width="9"
                />
                <!-- A surface gap keeps the dashed path readable inside its halo. -->
                <polyline
                  v-if="mark.selected"
                  :points="mark.points.join(' ')"
                  stroke="var(--color-surface)"
                  stroke-width="5"
                />
                <polyline
                  :points="mark.points.join(' ')"
                  :stroke="color(mark.color)"
                  stroke-width="3.5"
                  stroke-dasharray="9 7"
                />
              </template>
            </g>
          </svg>
          <div
            v-for="pin in pins"
            :key="pin.id"
            :data-mark="pin.id"
            class="reply-pin cursor-pointer"
            :class="{ 'reply-pin-selected': pin.selected }"
            :style="{ left: pin.left, top: pin.top }"
            :title="pin.label"
          >
            <svg viewBox="0 0 24 32">
              <path
                d="M12 31C12 31 22 19.6 22 12A10 10 0 0 0 2 12C2 19.6 12 31 12 31Z"
                :fill="color(pin.color)"
                stroke="#fff"
                stroke-width="2"
              />
              <circle
                v-if="pin.count! <= 1"
                cx="12"
                cy="12"
                r="4"
                fill="#fff"
              />
              <text
                v-else
                x="12"
                y="12.5"
                text-anchor="middle"
                dominant-baseline="central"
                font-size="10"
                font-weight="800"
                :fill="onSeriesColor(pin.color)"
              >{{ pin.count }}</text>
            </svg>
          </div>
          <!-- Labels follow every pin body, so no pin covers a neighbour's label. -->
          <div
            v-for="pin in pins"
            :key="`label:${pin.id}`"
            :data-mark="pin.id"
            class="reply-pin cursor-pointer"
            :style="{ left: pin.left, top: pin.top }"
            :title="pin.label"
          >
            <span class="reply-pin-label" :class="{ 'reply-pin-label-selected': pin.selected }" :data-align="pin.align">{{ pin.label }}</span>
          </div>
        </div>
      </div>
      <div
        v-else-if="marks.length"
        ref="lanes"
        class="space-y-1.5"
        :class="{ 'touch-pan-y cursor-grab': zoom > 1, 'reply-dragging': dragging }"
        aria-hidden="true"
        @pointerdown="down"
        @pointermove="move"
        @pointerup="up"
        @pointercancel="cancel"
      >
        <div
          v-for="lane in traceLanes"
          :key="lane.key"
          class="grid items-center gap-2"
          :class="flame ? 'grid-cols-1' : 'grid-cols-[minmax(0,32%)_minmax(0,1fr)]'"
        >
          <span
            v-if="!flame"
            class="truncate text-[13px]"
            :class="lane.level ? 'text-muted' : 'font-semibold'"
            :style="{ paddingInlineStart: `${lane.level * 0.6}rem` }"
          >
            {{ lane.level ? '↳ ' : '' }}{{ lane.label }}
          </span>
          <div class="reply-lane">
            <template v-for="bar in lane.bars" :key="bar.id">
              <div
                :data-mark="bar.id"
                class="reply-bar cursor-pointer"
                :class="{ 'reply-bar-selected': bar.selected }"
                :style="{ left: `${bar.start * 100}%`, width: `${bar.size * 100}%`, background: color(bar.color), color: onSeriesColor(bar.color) }"
                :title="bar.label"
              >
                <span v-if="bar.inside" class="truncate" :style="bar.inset ? { paddingInlineStart: bar.inset } : undefined">{{ bar.text }}</span>
              </div>
              <span
                v-if="bar.outside"
                class="reply-bar-outside"
                :style="bar.outsideRight ? { left: `calc(${bar.end * 100}% + 6px)` } : { right: `calc(${(1 - bar.start) * 100}% + 6px)` }"
              >{{ bar.text }}</span>
            </template>
          </div>
        </div>
      </div>
      <div v-if="node.kind === 'machine'" class="flex flex-wrap items-center gap-y-3 py-2" aria-hidden="true">
        <template v-for="(item, i) in entries" :key="item.id">
          <span v-if="i" class="reply-arrow" />
          <span class="reply-state" :class="{ 'reply-state-current': item.id === active.id }">
            {{ item.id === active.id ? '🟠 ' : '' }}{{ item.label }}
          </span>
        </template>
      </div>
      <p v-if="node.kind === 'map'" class="text-xs text-muted">
        Local projection · North up · Distances are approximate
      </p>
      <p v-if="view.mode === 'flame'" class="text-xs text-muted">
        Each level divides its parent’s width by relative span duration.
      </p>
      <div class="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          class="reply-round reply-btn-primary"
          :disabled="node.disabled || reduced || !steps.length"
          @click="toggle"
        >
          <span aria-hidden="true">{{ running ? '⏸' : '▶' }}</span>
          <span class="sr-only">{{ running ? 'Pause' : 'Play' }}</span>
        </button>
        <span class="me-1 text-xs tabular-nums text-muted">{{ cursor + 1 }} / {{ entries.length }} · {{ view.interval / 1000 }} s</span>
        <button
          v-if="node.kind !== 'machine'"
          type="button"
          class="reply-btn"
          :disabled="node.disabled || !cursor"
          @click="change({ focus: entries[cursor - 1]?.id })"
        >
          <span aria-hidden="true">←</span> Previous
        </button>
        <button
          v-for="step in steps"
          :key="step"
          type="button"
          class="reply-btn"
          :class="{ 'reply-btn-primary': node.kind === 'machine' }"
          :disabled="node.disabled"
          @click="change({ focus: step })"
        >
          <template v-if="node.kind === 'machine'">
            <span aria-hidden="true">→</span> {{ entries.find(item => item.id === step)!.label }}
          </template>
          <template v-else>
            Next <span aria-hidden="true">→</span>
          </template>
        </button>
        <button
          type="button"
          class="reply-btn"
          :disabled="node.disabled"
          @click="running = 0; actions.change(node.id, {})"
        >
          <span aria-hidden="true">↺</span> Restart
        </button>
      </div>
      <p v-if="reduced" class="text-xs text-muted">
        Reduced motion · Advance manually
      </p>
      <div v-if="marks.length" class="flex flex-wrap items-center gap-1.5">
        <button
          v-for="size of [1, 2, 4]"
          :key="size"
          type="button"
          class="reply-round"
          :aria-pressed="zoom === size"
          :disabled="node.disabled"
          @click="change({ zoom: size })"
        >
          {{ size }}×
        </button>
        <template v-if="zoom > 1">
          <button
            v-for="[dx, dy, name, arrow] of panButtons"
            :key="name"
            type="button"
            class="reply-round"
            :aria-label="name"
            :disabled="node.disabled"
            @click="pan(dx * 0.25 / zoom, dy * 0.25 / zoom)"
          >
            {{ arrow }}
          </button>
        </template>
      </div>
    </div>
    <div aria-live="polite" class="rounded-card bg-sky px-3.5 py-2.5 text-ink">
      <strong class="font-heading font-extrabold">{{ active.label }}</strong>
      <p class="text-[13px]">
        {{ active.caption }}
      </p>
      <p v-if="active.detail" class="text-[13px]">
        {{ active.detail }}
      </p>
    </div>
    <div class="flex flex-wrap gap-1.5">
      <button
        v-if="active.shape === 'point'"
        type="button"
        class="reply-btn"
        :disabled="node.disabled"
        @click="change({ measure: node.value.measure ? undefined : active.id })"
      >
        <span aria-hidden="true">📏</span> {{ node.value.measure ? 'Clear distance' : 'Measure from here' }}
      </button>
      <button
        type="button"
        class="reply-btn"
        :disabled="node.disabled"
        @click="actions.ask(`${node.label} · ${view.selection}\n${view.source}`)"
      >
        <span aria-hidden="true">❓</span> Ask about selection
      </button>
    </div>
    <details v-if="active.logs?.length || active.source || active.snippet || active.points" :key="active.id" class="reply-details">
      <summary>
        {{ active.points ? 'Coordinates' : 'Source and correlated logs' }}
      </summary>
      <pre class="reply-mono text-xs">{{ [active.source, active.snippet, ...active.logs ?? [], ...active.points?.map(p => p.join(', ')) ?? []].filter(Boolean).join('\n') }}</pre>
    </details>
    <div v-if="node.kind !== 'machine'" class="max-h-64 space-y-1 overflow-auto">
      <button
        v-for="(item, i) of entries"
        :key="item.id"
        type="button"
        class="block min-h-11 w-full rounded-card border border-transparent py-1.5 pe-2 text-start transition-colors hover:bg-hover motion-reduce:transition-none aria-pressed:border-halo aria-pressed:border-s-4 aria-pressed:bg-sun aria-pressed:text-sun-ink"
        :aria-pressed="active.id === item.id"
        :disabled="node.disabled"
        :style="{ paddingInlineStart: `${0.6 + (item.level ?? 0) * 0.7}rem` }"
        @click="change({ focus: item.id })"
      >
        <!-- Beyond colour, the selected row shows a check and a thick inline-start bar. -->
        <strong><span v-if="active.id === item.id" aria-hidden="true">✓ </span>{{ i + 1 }} · {{ item.label }}</strong>
        <span v-if="item.parent" class="text-xs text-muted"> ↳ {{ entries.find(e => e.id === item.parent)?.label }}</span>
        <small class="block text-muted">{{ item.caption }}</small>
      </button>
    </div>
  </section>
</template>
