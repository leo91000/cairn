<script setup lang="ts">
import type { ChatAttachment } from '../../../../packages/contracts/chats'
import type { ImageExport } from '../use-chat-attachments'
import {
  computed,
  onMounted,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { guardChatInput } from '../guard-chat-input'
import { imageOrdinal } from '../visual-context'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  images: ChatAttachment[]
  attachments: ChatAttachment[]
  prepare: (chosen: string[], signal: AbortSignal) => Promise<ImageExport[] | string>
  attach: (images: ImageExport[], comments: string[]) => string | undefined
}>()
const emit = defineEmits<{ close: [] }>()
const chosen = ref([props.images[0].id, props.images[1].id])
const previews = ref<Record<string, string>>({})
const dimensions = ref<Record<string, string>>({})
const comments = ref(['', ''])
const error = ref('')
const different = computed(() => {
  const [before, after] = chosen.value.map(id => dimensions.value[id])
  return before && after && before !== after
})

function size(event: Event, id: string) {
  const image = event.target as HTMLImageElement
  if (image.src !== previews.value[id])
    return
  dimensions.value[id] = `${image.naturalWidth} × ${image.naturalHeight}`
}

function ordinal(id: string) {
  return imageOrdinal(props.attachments, id)
}

// Preview the exact files being added. An animated import can otherwise
// display a different frame from the one selected by the image decoder.
const prepared = shallowRef<ImageExport[]>([])
const ready = computed(() => prepared.value.length === 2 && chosen.value.every((id, index) =>
  prepared.value[index].source.id === id && !!dimensions.value[id]))

watch(() => [...chosen.value], async (ids, _, cleanup) => {
  const request = new AbortController()
  const urls: Record<string, string> = {}
  cleanup(() => {
    request.abort()
    for (const url of Object.values(urls))
      URL.revokeObjectURL(url)
  })
  prepared.value = []
  dimensions.value = {}
  previews.value = {}
  error.value = ''
  if (ids[0] === ids[1])
    return
  try {
    const images = await props.prepare(ids, request.signal)
    if (request.signal.aborted)
      return
    if (typeof images === 'string') {
      error.value = images
      return
    }

    for (const [index, image] of images.entries())
      urls[ids[index]] = URL.createObjectURL(image.file)
    prepared.value = images
    previews.value = urls
  }
  catch {
    if (!request.signal.aborted)
      error.value = 'Could not prepare comparison images. Try smaller JPEG, PNG or WebP files.'
  }
}, { immediate: true })

function add() {
  if (!ready.value || !comments.value.some(text => text.trim()))
    return
  error.value = props.attach(prepared.value, comments.value.map(text => text.trim())) ?? ''
  if (!error.value)
    emit('close')
}

onMounted(() => analytics.track('visual_comparison_opened'))
</script>

<template>
  <Modal
    title="Compare draft images"
    wide
    mobile-fullscreen
    @close="emit('close')"
  >
    <div class="grid gap-4 p-5 text-sm">
      <p class="text-xs text-muted">
        Adding the comparison replaces the selected imports with the still PNGs shown here. Check that the theme, revision and framing match before comparing them.
      </p>
      <p v-if="different" role="status" class="text-warning">
        The image dimensions differ.
      </p>
      <div class="grid grid-cols-2 gap-3">
        <section v-for="(label, index) in ['Before', 'After']" :key="label" class="grid min-w-0 content-start gap-2">
          <label class="grid min-w-0 gap-1">
            {{ label }}
            <select
              v-model="chosen[index]"
              class="w-full rounded-lg border border-line p-2"
              @change="comments[index] = ''"
            >
              <option v-for="image in images" :key="image.id" :value="image.id">
                {{ ordinal(image.id) }} · {{ image.name }}
              </option>
            </select>
          </label>
          <img
            v-if="previews[chosen[index]]"
            :key="previews[chosen[index]]"
            :src="previews[chosen[index]]"
            :alt="label"
            class="h-[34dvh] w-full rounded-lg bg-variant object-contain"
            @load="size($event, chosen[index])"
            @error="error = 'Could not display the prepared comparison image.'"
          >
          <p class="text-xs text-muted">
            {{ dimensions[chosen[index]] }}
          </p>
          <textarea
            v-model="comments[index]"
            :disabled="!ready"
            :aria-label="`${label} comment`"
            rows="2"
            maxlength="2000"
            placeholder="Comment"
            class="w-full rounded-xl border border-line p-2"
            @paste.capture="guardChatInput"
            @input.capture="guardChatInput"
          />
        </section>
      </div>
      <p v-if="error" role="alert" class="text-danger">
        {{ error }}
      </p>
      <UiButton variant="primary" :disabled="!ready || !comments.some(text => text.trim())" @click="add">
        Add comparison to draft
      </UiButton>
    </div>
  </Modal>
</template>
