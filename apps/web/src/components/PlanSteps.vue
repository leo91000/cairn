<script setup lang="ts">
import type { PlanStep, PlanStepState } from '../agent-plan'
import { computed } from 'vue'
import { keyedPlanSteps } from '../agent-plan'
import { X } from '../icons'
import { useLiveChanges } from '../live-changes'
import Icon from './Icon.vue'

// The steps of the agent's plan, with the one in progress and what the agent does during it.
const props = defineProps<{ steps: PlanStep[] }>()
const rows = computed(() => keyedPlanSteps(props.steps))
const labels: Record<PlanStepState, string> = {
  pending: 'To do',
  active: 'In progress',
  done: 'Done',
  cancelled: 'Dropped',
}

// A step finished while shown pops its mark and draws its check; finished steps rest drawn.
const finishing = useLiveChanges(
  () => rows.value.map(({ key, step }) => [key, step.state] as const),
  (_, state) => state === 'done',
)
</script>

<template>
  <ol class="m-0! list-none p-0">
    <li
      v-for="{ key, step } in rows"
      :key="key"
      class="flex items-start gap-2.5 py-1.5"
      :data-state="step.state"
      data-testid="plan-step"
    >
      <span
        v-if="step.state === 'done'"
        class="mt-0.5 grid size-4.5 shrink-0 place-items-center rounded-full bg-success text-surface"
        :class="{ 'plan-step-finishing': finishing.has(key) }"
        aria-hidden="true"
        data-testid="plan-step-check"
      >
        <svg
          viewBox="0 0 24 24"
          width="11"
          height="11"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
        ><path
          d="m4 12 5 5L20 6"
          pathLength="1"
          @animationend="finishing.settle(key)"
          @animationcancel="finishing.settle(key)"
        /></svg>
      </span>
      <span v-else-if="step.state === 'active'" class="mt-0.5 grid size-4.5 shrink-0 place-items-center rounded-full border-2 border-accent" aria-hidden="true"><span class="subagent-pulse size-2 rounded-full bg-accent" /></span>
      <span v-else-if="step.state === 'cancelled'" class="mt-0.5 grid size-4.5 shrink-0 place-items-center rounded-full bg-variant text-subtle" aria-hidden="true"><Icon :name="X" :size="10" /></span>
      <span v-else class="mt-0.5 size-4.5 shrink-0 rounded-full border-[1.5px] border-dashed border-control" aria-hidden="true" />
      <span class="min-w-0 flex-1">
        <span
          class="block text-sm wrap-anywhere"
          :class="{ 'text-muted': step.state === 'done', 'text-subtle line-through': step.state === 'cancelled', 'font-semibold text-ink': step.state === 'active', 'text-ink': step.state === 'pending' }"
        >{{ step.text }}</span>
        <span v-if="step.state === 'active' && step.activeText && step.activeText !== step.text" class="block text-2xs text-muted">{{ step.activeText }}</span>
      </span>
      <span class="sr-only">{{ labels[step.state] }}</span>
    </li>
  </ol>
</template>

<style scoped>
/* A step that finishes while shown: its circle pops with a spring, then its check is drawn. */
.plan-step-finishing {
  animation: plan-step-pop var(--duration-base) var(--ease-spring) both;
}
.plan-step-finishing path {
  stroke-dasharray: 1;
  animation: plan-step-check var(--duration-slow) var(--ease-settle) var(--duration-instant) both;
}
@keyframes plan-step-pop {
  from {
    transform: scale(0.6);
  }
}
@keyframes plan-step-check {
  from {
    stroke-dashoffset: 1;
  }
}

@media (prefers-reduced-motion: reduce) {
  .plan-step-finishing,
  .plan-step-finishing path {
    animation: none;
  }
}
</style>
