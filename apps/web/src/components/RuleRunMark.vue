<script setup lang="ts">
import type { IconName } from '../icons'
import type { RunState } from '../rule-calendar'
import {
  Check,
  CircleSlash,
  CircleX,
  LoaderCircle,
} from '../icons'
import Icon from './Icon.vue'

defineProps<{ state: RunState, size?: number }>()

const marks: Record<Exclude<RunState, 'next'>, { icon: IconName, tone: string, label: string }> = {
  failed: { icon: CircleX, tone: 'text-danger', label: 'failed' },
  working: { icon: LoaderCircle, tone: 'text-accent', label: 'in progress' },
  stopped: { icon: CircleSlash, tone: 'text-muted', label: 'stopped' },
  done: { icon: Check, tone: 'text-success', label: 'completed' },
}
</script>

<template>
  <span v-if="state === 'next'" class="sr-only">planned</span>
  <span v-else class="grid shrink-0 place-items-center" :class="marks[state].tone">
    <Icon :name="marks[state].icon" :size="size ?? 16" />
    <span class="sr-only">{{ marks[state].label }}</span>
  </span>
</template>
