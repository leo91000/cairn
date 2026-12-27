<script setup lang="ts">
import { Check, Copy, GitFork } from '../icons'
import { iconBase, iconButton } from '../ui'
import { useCopyText } from '../use-copy-text'

const props = defineProps<{ text: string, source?: number, reserve?: boolean }>()
const emit = defineEmits<{ fork: [source: number] }>()
const { copy, copied } = useCopyText(() => props.text)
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
