<script setup lang="ts">
import type { PlanStep } from '../agent-plan'
import { computed } from 'vue'
import { keyedPlanSteps } from '../agent-plan'

// One segment per step: done, in progress, dropped or still to do. A step finished while shown
// fills its segment from the left; the other changes of colour fade.
const props = defineProps<{ steps: PlanStep[] }>()
const rows = computed(() => keyedPlanSteps(props.steps))
const tracks = {
  done: 'bg-variant',
  active: 'subagent-pulse bg-accent',
  cancelled: 'bg-variant opacity-50',
  pending: 'bg-variant',
}
</script>

<template>
  <span class="flex gap-0.75" aria-hidden="true">
    <span
      v-for="{ key, step } in rows"
      :key="key"
      class="h-1.25 min-w-1.5 flex-1 overflow-hidden rounded-full transition-[background-color,opacity] duration-(--duration-base) motion-reduce:transition-none"
      :class="tracks[step.state]"
      :data-state="step.state"
      data-testid="plan-segment"
    >
      <span
        class="block size-full origin-left rounded-full bg-success transition-transform duration-(--duration-slow) ease-(--ease-settle) motion-reduce:transition-none"
        :class="step.state === 'done' ? 'scale-x-100' : 'scale-x-0'"
        data-testid="plan-segment-fill"
      />
    </span>
  </span>
</template>
