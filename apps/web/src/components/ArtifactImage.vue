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
let fittedWidth = 0
let fittedHeight = 0
const x = ref(0)
const y = ref(0)

function bound(offset: number, imageSize: number, viewport: number) {
  const edge = Math.max(0, (imageSize * scale.value - viewport) / 2)
  return Math.max(-edge, Math.min(edge, offset))
}

// The anchor stays under the cursor or the midpoint of the two fingers.
function zoom(to: number, anchorX = 0, anchorY = 0, dx = 0, dy = 0) {
  if (!stage.value || !image.value)
    return

  const next = Math.max(1, Math.min(maximum.value, to))
  const ratio = next / scale.value
  scale.value = next
  const viewport = stage.value.getBoundingClientRect()
  x.value = bound(anchorX + (x.value - anchorX) * ratio + dx, fittedWidth, viewport.width)
  y.value = bound(anchorY + (y.value - anchorY) * ratio + dy, fittedHeight, viewport.height)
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

function cancelTap() {
  window.clearTimeout(timer)
  tap = undefined
}

function down(event: PointerEvent) {
  if (event.button !== 0)
    return

  stage.value!.setPointerCapture(event.pointerId)
  pointers.set(event.pointerId, event)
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

  if (pointers.size === 2) {
    const other = [...pointers.values()].find(p => p.pointerId !== event.pointerId)!
    const distance = (p: PointerEvent) => Math.hypot(other.clientX - p.clientX, other.clientY - p.clientY)
    const [ax, ay] = relative(last)
    const [bx, by] = relative(other)
    if (distance(last))
      zoom(scale.value * distance(event) / distance(last), (ax + bx) / 2, (ay + by) / 2, dx / 2, dy / 2)
  }
}

function up(event: PointerEvent) {
  if (!pointers.delete(event.pointerId) || !start)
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
  start = undefined
}

function measure() {
  const img = image.value
  if (!img || !img.naturalWidth || !fittedWidth || !fittedHeight)
    return

  // Use the longer side to minimize layout rounding on very tall or wide images.
  const nativeScale = img.naturalHeight > img.naturalWidth
    ? img.naturalHeight / fittedHeight
    : img.naturalWidth / fittedWidth
  actualSize.value = Math.max(1, nativeScale)
  zoom(scale.value)
}

// contentRect retains fractional CSS pixels and excludes the zoom transform.
const observer = new ResizeObserver((entries) => {
  for (const entry of entries) {
    if (entry.target === image.value) {
      fittedWidth = entry.contentRect.width
      fittedHeight = entry.contentRect.height
    }
  }

  measure()
})
onMounted(() => {
  observer.observe(stage.value!)
  observer.observe(image.value!)
})
onBeforeUnmount(() => {
  observer.disconnect()
  cancel()
})
defineExpose({ adjust: (factor: number) => zoom(scale.value * factor) })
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
      @contextmenu.prevent
    >
      <img
        ref="image"
        :src="url"
        :alt="title"
        draggable="false"
        class="max-h-full max-w-full rounded-sm phone:rounded-none"
        :style="{ transform: `translate(${x}px,${y}px) scale(${scale})` }"
        @load="measure"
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
        @click="zoom(actualSize)"
      >
        1:1
      </button>
      <button
        :class="iconButton"
        aria-label="Fit image"
        title="Fit image"
        @click="zoom(1)"
      >
        <Icon :name="Scan" />
      </button>
    </div>
  </div>
</template>
