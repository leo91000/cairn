<script setup lang="ts">
import type { Mark, VisualSource } from '../visual-context'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { analytics } from '../analytics'
import { guardChatInput } from '../guard-chat-input'
import {
  dragArea,
  flatten,
  paint,
  pointInImage,
  selectedElement,
} from '../visual-context'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  source: VisualSource
  filename: string
  attach: (source: VisualSource, file: File, comment: string) => string | undefined
}>()
const emit = defineEmits<{ close: [] }>()
const canvas = ref<HTMLCanvasElement>()
const tools = computed(() => ['Highlight', 'Redact', 'Crop', ...(props.source.elements?.length ? ['Element' as const] : []), 'Pan'] as const)
const tool = ref<Mark['tool'] | 'Element' | 'Pan'>('Highlight')
const marks = ref<Mark[]>([])
const zoom = ref(1)
const comment = ref('')
const error = ref('')
const busy = ref(false)
const loaded = ref(false)
const drag = ref<{ id: number, x: number, y: number }>()
let original: ImageBitmap | undefined
let closed = false

onMounted(async () => {
  try {
    const bitmap = await createImageBitmap(props.source.file)
    if (closed) {
      bitmap.close()
      return
    }

    original = bitmap
    if (bitmap.width * bitmap.height > 16777216 || Math.max(bitmap.width, bitmap.height) > 8192) {
      error.value = 'Use an image up to 16 megapixels and 8192 pixels per side.'
      return
    }

    paint(canvas.value!, original, [])
    loaded.value = true
  }
  catch {
    error.value = 'This image could not be opened. Try a smaller JPEG, PNG or WebP.'
  }
})

onBeforeUnmount(() => {
  closed = true
  original?.close()
})

function position(event: PointerEvent) {
  return pointInImage(event.clientX, event.clientY, canvas.value!.getBoundingClientRect())
}

function start(event: PointerEvent) {
  if (!event.isPrimary || event.button !== 0 || !loaded.value || busy.value || tool.value === 'Pan')
    return

  error.value = ''
  if (marks.value.length >= 32) {
    error.value = 'Use up to 32 annotations per image.'
    return
  }

  const point = position(event)
  if (tool.value === 'Element') {
    const matched = selectedElement(props.source.elements ?? [], point)
    if (matched) {
      marks.value.push({ ...matched, tool: 'Highlight' })
      paint(canvas.value!, original!, marks.value)
    }
    else {
      error.value = 'No element here. Drag with Highlight to mark the region manually.'
    }

    return
  }

  canvas.value!.setPointerCapture(event.pointerId)
  drag.value = { ...point, id: event.pointerId }
}

function move(event: PointerEvent, done: boolean) {
  if (drag.value?.id !== event.pointerId || tool.value === 'Element' || tool.value === 'Pan')
    return
  const area = dragArea(drag.value, position(event))
  const mark = { ...area, tool: tool.value }
  if (done) {
    drag.value = undefined
    if (mark.width && mark.height)
      marks.value.push(mark)
  }

  paint(canvas.value!, original!, done ? marks.value : [...marks.value, mark])
}

function cancelDrag() {
  if (drag.value) {
    drag.value = undefined
    paint(canvas.value!, original!, marks.value)
  }
}

function undo() {
  marks.value.pop()
  paint(canvas.value!, original!, marks.value)
}

async function apply() {
  if (!original || busy.value || drag.value)
    return
  busy.value = true
  try {
    const file = await flatten(original, marks.value, props.filename)
    if (closed)
      return

    error.value = props.attach(props.source, file, comment.value.trim()) ?? ''
    if (!error.value && marks.value.length) {
      analytics.track('annotation_added', {
        source: props.source.id ? 'image' : 'live',
        count: marks.value.length,
        redacted: marks.value.some(mark => mark.tool === 'Redact'),
      })
    }
  }
  catch {
    error.value = 'Could not export the image. Try cropping to a smaller region.'
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <Modal
    title="Annotate image"
    wide
    mobile-fullscreen
    @close="emit('close')"
  >
    <div class="grid min-w-0 gap-3 p-5 text-sm phone:p-3">
      <div class="flex flex-wrap gap-1">
        <UiButton
          v-for="name in tools"
          :key="name"
          size="small"
          :variant="tool === name ? 'primary' : 'default'"
          :aria-pressed="tool === name"
          :disabled="busy || !!drag"
          @click="tool = name"
        >
          {{ name }}
        </UiButton>
        <UiButton size="small" :disabled="busy || !!drag || !marks.length" @click="undo">
          Undo
        </UiButton>
        <label class="ml-auto flex items-center gap-2">
          Zoom
          <select v-model="zoom" class="rounded-lg border border-line p-1" :disabled="!!drag">
            <option v-for="level in [1, 2, 3, 4]" :key="level" :value="level">{{ level }}×</option>
          </select>
        </label>
      </div>
      <p class="text-xs text-muted">
        {{ tool === 'Element' ? 'Tap an element in this historical snapshot to highlight it.' : tool === 'Pan' ? 'Scroll to inspect the image.' : tool === 'Crop' ? 'Drag to keep only the selected region. The latest crop wins.' : tool === 'Redact' ? 'Drag to permanently cover sensitive pixels with black.' : 'Drag a rectangle to highlight a region.' }}
      </p>
      <div class="max-h-[52dvh] min-w-0 overflow-auto rounded-xl bg-variant">
        <canvas
          ref="canvas"
          aria-label="Image annotation canvas"
          class="block max-w-none"
          :class="tool === 'Pan' ? '' : 'cursor-crosshair touch-none'"
          :style="{ width: `${zoom * 100}%` }"
          @pointerdown="start"
          @pointermove="move($event, false)"
          @pointerup="move($event, true)"
          @pointercancel="cancelDrag"
          @lostpointercapture="cancelDrag"
        />
      </div>
      <label class="grid gap-1">
        Draft comment (optional)
        <textarea
          v-model="comment"
          rows="2"
          maxlength="2000"
          class="w-full rounded-xl border border-line p-2"
          :disabled="busy"
          @paste.capture="guardChatInput"
          @input.capture="guardChatInput"
        />
      </label>
      <p class="text-xs text-muted">
        {{ source.id ? 'This flattened PNG will replace the original in your draft.' : 'Only this flattened PNG joins your draft. Live may have changed since capture.' }} Review all sensitive areas before sending.
      </p>
      <p v-if="error" role="alert" class="text-danger">
        {{ error }}
      </p>
      <div class="flex flex-wrap justify-end gap-2">
        <UiButton @click="emit('close')">
          Cancel
        </UiButton>
        <UiButton variant="primary" :disabled="!loaded || busy || !!drag" @click="apply">
          {{ source.id ? 'Replace in draft' : 'Attach to draft' }}
        </UiButton>
      </div>
    </div>
  </Modal>
</template>
