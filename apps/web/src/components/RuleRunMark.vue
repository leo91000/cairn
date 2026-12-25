<script setup lang="ts">
import type { IconName } from '../icons'
import type { RunState } from '../rule-calendar'
import { computed } from 'vue'
import {
  Check,
  CircleSlash,
  CircleX,
  LoaderCircle,
  SkipForward,
} from '../icons'
import Icon from './Icon.vue'

const props = defineProps<{
  state: RunState
  size?: number
  /** Among the runs it stands for, how many are in this state. */
  among?: { count: number, stateCount: number }
}>()

const marks: Record<Exclude<RunState, 'next'>, { icon: IconName, tone: string, label: string }> = {
  failed: { icon: CircleX, tone: 'text-danger', label: 'failed' },
  working: { icon: LoaderCircle, tone: 'text-accent', label: 'in progress' },
  stopped: { icon: CircleSlash, tone: 'text-muted', label: 'stopped' },
  skipped: { icon: SkipForward, tone: 'text-muted', label: 'skipped, a conversation was still working' },
  done: { icon: Check, tone: 'text-success', label: 'completed' },
}
const label = computed(() => {
  const text = props.state === 'next' ? 'planned' : marks[props.state].label
  return props.among && props.among.stateCount < props.among.count ? `${props.among.stateCount} of ${props.among.count} ${text}` : text
})
</script>

<template>
  <span v-if="state === 'next'" class="sr-only">{{ label }}</span>
  <span
    v-else
    class="grid shrink-0 place-items-center"
    :class="marks[state].tone"
    :title="label"
  >
    <Icon :name="marks[state].icon" :size="size ?? 16" />
    <span class="sr-only">{{ label }}</span>
  </span>
</template>
