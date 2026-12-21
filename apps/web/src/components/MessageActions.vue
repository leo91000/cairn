<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import { notify } from '../api'
import { Check, Copy, GitFork } from '../icons'
import { iconBase, iconButton } from '../ui'

const props = defineProps<{ text: string, source?: number, reserve?: boolean }>()
const emit = defineEmits<{ fork: [source: number] }>()
const copied = ref(false)
let timer: ReturnType<typeof setTimeout>

async function copy() {
  try {
    await navigator.clipboard.writeText(props.text)
    copied.value = true
    clearTimeout(timer)
    timer = setTimeout(() => copied.value = false, 2000)
  }
  catch {
    notify('Clipboard unavailable. Select the text to copy it.')
  }
}

onBeforeUnmount(() => clearTimeout(timer))
</script>

<template>
  <div v-if="reserve" class="message-actions invisible flex" inert>
    <span :class="iconButton" />
  </div>
  <div v-else-if="text || source" class="message-actions flex items-center gap-0.5 transition-opacity motion-reduce:transition-none">
    <button
      v-if="text"
      type="button"
      :class="iconButton"
      :aria-label="copied ? 'Message copied' : 'Copy message'"
      :title="copied ? 'Copied' : 'Copy message'"
      @click="copy"
    >
      <i aria-hidden="true" class="size-[16px]" :class="[iconBase, copied ? Check : Copy]" />
    </button>
    <button
      v-if="source"
      type="button"
      :class="iconButton"
      aria-label="Fork from this message"
      title="Fork from this message"
      aria-haspopup="dialog"
      @click="emit('fork', source)"
    >
      <i aria-hidden="true" class="size-[16px]" :class="[iconBase, GitFork]" />
    </button>
  </div>
</template>

<style>
/* Reserve the row so hovering never shifts the transcript under the pointer. */
@media (hover: hover) and (pointer: fine) {
  .chat-message:not(:hover, :focus-within) .message-actions {
    opacity: 0;
  }
}
</style>
