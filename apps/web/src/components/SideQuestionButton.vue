<script setup lang="ts">
import type { SideQuestionIndicator } from '../side-questions'
import { computed, onBeforeUnmount, ref } from 'vue'
import { ChevronRight, MessageSquareQuote } from '../icons'
import Icon from './Icon.vue'

const props = defineProps<{
  indicator: SideQuestionIndicator
}>()
const emit = defineEmits<{ click: [], moveFocus: [leaving: HTMLButtonElement] }>()
const button = ref<HTMLButtonElement>()
defineExpose({ button })

onBeforeUnmount(() => {
  if (button.value && button.value === document.activeElement)
    emit('moveFocus', button.value)
})

const badgeClass = computed(() => {
  switch (props.indicator.badgeTone) {
    case 'accent':
      return 'bg-accent text-surface'
    case 'danger':
      return 'bg-danger text-surface'
    default:
      return 'border border-line bg-raised text-ink'
  }
})
</script>

<template>
  <button
    ref="button"
    type="button"
    data-testid="side-question-button"
    class="-mx-1.5 flex min-h-13 w-[calc(100%+12px)] shrink-0 items-center gap-3 rounded-xl px-1.5 py-1.5 text-sm font-medium transition-colors hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent"
    :aria-label="indicator.label"
    :title="indicator.label"
    aria-haspopup="dialog"
    @click="emit('click')"
  >
    <span class="grid size-8.5 shrink-0 place-items-center rounded-[10px] bg-answer-surface text-answer"><Icon :name="MessageSquareQuote" :size="16" /></span>
    Side questions
    <span class="ml-auto flex items-center gap-2 text-xs text-muted">
      <span v-if="indicator.kind === 'pending'" class="side-question-spin size-3.5 rounded-full border-2 border-accent border-r-transparent" />
      <span
        v-if="indicator.badge"
        aria-hidden="true"
        class="min-w-5 rounded-full px-1.5 text-center text-[11px] font-semibold leading-5"
        :class="badgeClass"
      >{{ indicator.badge }}</span>
      <Icon :name="ChevronRight" :size="14" />
    </span>
  </button>
</template>
