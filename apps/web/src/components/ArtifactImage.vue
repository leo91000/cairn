<script setup lang="ts">
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { Minus, Plus, Scan } from '../icons'
import { iconButton } from '../ui'
import Icon from './Icon.vue'

defineProps<{ url: string, title: string, immersive: boolean }>()
const emit = defineEmits<{
  navigate: [step: number]
  close: []
  toggle: []
  error: []
}>()
const stage = ref<HTMLElement>()
const image = ref<HTMLImageElement>()
const scale = ref(1)
const actualSize = ref(1)
const maximum = computed(() => Math.max(8, actualSize.value))
let nativeZoom = false
let fittedWidth = 0
let fittedHeight = 0
const x = ref(0)
const y = ref(0)

function bound(offset: number, imageSize: number, viewport: number) {
  const edge = Math.max(0, (imageSize * scale.value - viewport) / 2)
  return Math.max(-edge, Math.min(edge, offset))
}

function transform() {
  return { scale: scale.value, x: x.value, y: y.value }
}

// The anchor stays under the cursor or the midpoint of the two fingers.
function zoom(to: number, anchorX = 0, anchorY = 0, dx = 0, dy = 0, from = transform()) {
  if (!stage.value || !image.value)
    return

  const next = Math.max(1, Math.min(maximum.value, to))
  const ratio = next / from.scale
  if (next !== scale.value)
    nativeZoom = false
  scale.value = next
  const viewport = stage.value.getBoundingClientRect()
  x.value = bound(anchorX + (from.x - anchorX) * ratio + dx, fittedWidth, viewport.width)
  y.value = bound(anchorY + (from.y - anchorY) * ratio + dy, fittedHeight, viewport.height)
}

function wheel(event: WheelEvent) {
  const amount = event.deltaMode ? Math.sign(event.deltaY) * 100 : event.deltaY
  const factor = Math.exp(-amount * (event.ctrlKey ? 0.012 : 0.002))
  zoom(scale.value * factor, ...relative(event))
}

function relative(event: PointerEvent | WheelEvent): [number, number] {
  const box = stage.value!.getBoundingClientRect()
  return [event.clientX - box.left - box.width / 2, event.clientY - box.top - box.height / 2]
}

const pointers = new Map<number, PointerEvent>()
let start: PointerEvent | undefined
let moved = false
let tap: PointerEvent | undefined
let timer: number | undefined

// Browsers deliver one pointer at a time. Deriving each frame from the
// original pair avoids accumulating rounding or clamping between the events.
function pair() {
  if (pointers.size !== 2)
    return
  const [a, b] = pointers.values()
  if (!a || !b)
    return
  const [ax, ay] = relative(a)
  const [bx, by] = relative(b)
  return {
    distance: Math.hypot(ax - bx, ay - by),
    cx: (ax + bx) / 2,
    cy: (ay + by) / 2,
  }
}

function pinchStart() {
  const initial = pair()
  return initial?.distance ? { ...initial, from: transform() } : undefined
}

let pinch: ReturnType<typeof pinchStart>

function cancelTap() {
  window.clearTimeout(timer)
  tap = undefined
}

function down(event: PointerEvent) {
  if (event.button !== 0)
    return

  stage.value!.setPointerCapture(event.pointerId)
  pointers.set(event.pointerId, event)
  pinch = pinchStart()
  start = pointers.size === 1 ? event : undefined
  moved = false
  if (!start)
    cancelTap()
  else
    window.clearTimeout(timer)
}

function move(event: PointerEvent) {
  const last = pointers.get(event.pointerId)
  if (!last)
    return

  pointers.set(event.pointerId, event)
  const dx = event.clientX - last.clientX
  const dy = event.clientY - last.clientY
  if (start && Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY) > 8)
    moved = true

  if (pointers.size === 1) {
    zoom(scale.value, 0, 0, dx, dy)
    return
  }

  const current = pair()
  if (current && pinch) {
    const {
      distance,
      cx,
      cy,
      from,
    } = pinch
    zoom(from.scale * current.distance / distance, cx, cy, current.cx - cx, current.cy - cy, from)
  }
  else {
    pinch = pinchStart()
  }
}

function up(event: PointerEvent) {
  if (!pointers.delete(event.pointerId))
    return
  pinch = pinchStart()
  if (!start)
    return

  const dx = event.clientX - start.clientX
  const dy = event.clientY - start.clientY
  start = undefined

  if (moved || Math.hypot(dx, dy) > 8) {
    cancelTap()
    if (scale.value === 1 && Math.abs(dx) > Math.max(56, Math.abs(dy) * 1.4))
      emit('navigate', dx < 0 ? 1 : -1)
    else if (scale.value === 1 && dy > Math.max(96, Math.abs(dx) * 1.4))
      emit('close')
    return
  }

  if (tap && event.timeStamp - tap.timeStamp < 320 && Math.hypot(event.clientX - tap.clientX, event.clientY - tap.clientY) < 36) {
    cancelTap()
    zoom(scale.value > 1 ? 1 : 2.5, ...relative(event))
    return
  }

  tap = event
  timer = window.setTimeout(() => {
    cancelTap()
    emit('toggle')
  }, 320)
}

function cancel() {
  cancelTap()
  pointers.clear()
  pinch = undefined
  start = undefined
}

function actual() {
  zoom(actualSize.value)
  nativeZoom = true
}

function fit() {
  nativeZoom = false
  zoom(1)
}

function measure(width = fittedWidth, height = fittedHeight) {
  const img = image.value
  if (!img || !width || !height)
    return

  // Keep the same point of the source image at the center when the controls
  // or viewport resize. zoom() then applies the scale change and clamps edges.
  if (fittedWidth && fittedHeight) {
    x.value *= width / fittedWidth
    y.value *= height / fittedHeight
  }

  fittedWidth = width
  fittedHeight = height
  if (!img.naturalWidth)
    return

  // Use the longer side to minimize layout rounding on very tall or wide images.
  const nativeScale = img.naturalHeight > img.naturalWidth
    ? img.naturalHeight / height
    : img.naturalWidth / width
  actualSize.value = Math.max(1, nativeScale)
  if (nativeZoom)
    actual()
  else
    zoom(scale.value)
  pinch = pinchStart()
}

// contentRect retains fractional CSS pixels and excludes the zoom transform.
const observer = new ResizeObserver((entries) => {
  const box = entries.find(entry => entry.target === image.value)?.contentRect
  measure(box?.width, box?.height)
})
onMounted(() => {
  observer.observe(stage.value!)
  observer.observe(image.value!)
})
onBeforeUnmount(() => {
  observer.disconnect()
  cancel()
})
defineExpose({ adjust: (factor: number) => factor === 0 ? fit() : zoom(scale.value * factor) })
</script>

<template>
  <div class="flex size-full flex-col items-center">
    <div
      ref="stage"
      class="flex min-h-0 w-full flex-1 touch-none items-center justify-center overflow-hidden select-none"
      :class="scale > 1 ? 'cursor-grab active:cursor-grabbing' : 'cursor-zoom-in'"
      @wheel.prevent="wheel"
      @pointerdown="down"
      @pointermove="move"
      @pointerup="up"
      @pointercancel="cancel"
    >
      <img
        ref="image"
        :src="url"
        :alt="title"
        draggable="false"
        class="max-h-full max-w-full rounded-sm phone:rounded-none"
        :style="{ transform: `translate(${x}px,${y}px) scale(${scale})` }"
        @load="measure()"
        @error="emit('error')"
      >
    </div>
    <div v-show="!immersive" class="my-2 flex shrink-0 items-center rounded-full border border-line bg-raised px-1 py-0.5">
      <!-- Keep focus in the modal when zoom reaches either limit. -->
      <button
        :class="iconButton"
        class="aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
        :aria-disabled="scale <= 1"
        aria-label="Zoom out"
        @click="scale > 1 && zoom(scale / 1.5)"
      >
        <Icon :name="Minus" />
      </button>
      <output class="w-16 text-center text-sm tabular-nums" aria-label="Image zoom">{{ Math.round(scale * 100) }}%</output>
      <button
        :class="iconButton"
        class="aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
        :aria-disabled="scale >= maximum"
        aria-label="Zoom in"
        @click="scale < maximum && zoom(scale * 1.5)"
      >
        <Icon :name="Plus" />
      </button>
      <button
        :class="iconButton"
        aria-label="Actual size"
        title="Actual size"
        @click="actual"
      >
        1:1
      </button>
      <button
        :class="iconButton"
        aria-label="Fit image"
        title="Fit image"
        @click="fit"
      >
        <Icon :name="Scan" />
      </button>
    </div>
  </div>
</template>
