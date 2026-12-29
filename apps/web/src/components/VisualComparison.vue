<script setup lang="ts">
import type { ChatAttachment } from '../../../../packages/contracts/chats'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { analytics } from '../analytics'
import { imageOrdinal } from '../visual-context'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  images: ChatAttachment[]
  attachments: ChatAttachment[]
  previews: Record<string, string>
  attach: (chosen: { id: string, comment: string }[], signal: AbortSignal) => Promise<string | undefined>
}>()
const emit = defineEmits<{ close: [] }>()
const chosen = ref([props.images[0].id, props.images[1].id])
const dimensions = ref<Record<string, string>>({})
const comments = ref(['', ''])
const error = ref('')
const different = computed(() => {
  const [before, after] = chosen.value.map(id => dimensions.value[id])
  return before && after && before !== after
})

function size(event: Event, id: string) {
  const image = event.target as HTMLImageElement
  dimensions.value[id] = `${image.naturalWidth} × ${image.naturalHeight}`
}

function ordinal(id: string) {
  return imageOrdinal(props.attachments, id)
}

const busy = ref(false)
const lifetime = new AbortController()

function close() {
  lifetime.abort()
  emit('close')
}

onBeforeUnmount(() => lifetime.abort())

async function add() {
  if (busy.value || lifetime.signal.aborted)
    return
  busy.value = true
  const selection = chosen.value.map((id, index) => ({ id, comment: comments.value[index].trim() }))
  try {
    error.value = await props.attach(selection, lifetime.signal) ?? ''
    if (!error.value && !lifetime.signal.aborted)
      close()
  }
  catch {
    error.value = 'Could not prepare comparison images. Try smaller JPEG, PNG or WebP files.'
  }
  finally {
    busy.value = false
  }
}

onMounted(() => analytics.track('visual_comparison_opened'))
</script>

<template>
  <Modal
    title="Compare draft images"
    wide
    mobile-fullscreen
    @close="close"
  >
    <div class="grid gap-4 p-5 text-sm">
      <p class="text-xs text-muted">
        Adding the comparison replaces the selected imports with flattened PNGs in your draft. Check that the theme, revision and framing match before comparing them.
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
              :disabled="busy"
              @change="comments[index] = ''"
            >
              <option v-for="image in images" :key="image.id" :value="image.id">
                {{ ordinal(image.id) }} · {{ image.name }}
              </option>
            </select>
          </label>
          <img
            :key="chosen[index]"
            :src="previews[chosen[index]]"
            :alt="label"
            class="h-[34dvh] w-full rounded-lg bg-variant object-contain"
            @load="size($event, chosen[index])"
          >
          <p class="text-xs text-muted">
            {{ dimensions[chosen[index]] }}
          </p>
          <textarea
            v-model="comments[index]"
            :disabled="busy"
            :aria-label="`${label} comment`"
            rows="2"
            maxlength="2000"
            placeholder="Comment"
            class="w-full rounded-xl border border-line p-2"
          />
        </section>
      </div>
      <p v-if="error" role="alert" class="text-danger">
        {{ error }}
      </p>
      <UiButton variant="primary" :disabled="busy || chosen[0] === chosen[1] || !comments.some(text => text.trim())" @click="add">
        Add comparison to draft
      </UiButton>
    </div>
  </Modal>
</template>
