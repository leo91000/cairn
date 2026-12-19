<script setup lang="ts">
import type { WorkingStep } from '../signal'
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { Terminal, Zap } from '../icons'
import { liveElapsed } from '../signal'
import Icon from './Icon.vue'

// « Souffle »: a breathing halo, a light sweeping across the current step, its command and the
// elapsed time to the second, announced politely; the motion stops with reduced motion. The
// title sits centred on the halo; a detail line (a command, or a lasting wait to start explained
// after a few seconds) opens under it without changing the row's height.
// « Veille »: the agent finished responding and only waits for its background tasks. A slow
// ring replaces the breath so a long wait never looks like an agent thinking for hours.
const props = defineProps<{
  step: WorkingStep
  /** The reply is being written: only the row's action stays visible. */
  quiet?: boolean
}>()
const now = ref(Date.now())
const timer = setInterval(() => now.value = Date.now(), 1000)
onBeforeUnmount(() => clearInterval(timer))

// A short wait needs no explanation: the reason only appears once the wait lasts.
const patient = ref(false)
let patience: ReturnType<typeof setTimeout> | undefined
watch(() => [props.step.patience, props.step.since], () => {
  clearTimeout(patience)
  patient.value = false
  if (props.step.patience)
    patience = setTimeout(() => patient.value = true, 4000)
}, { immediate: true })
onBeforeUnmount(() => clearTimeout(patience))
const detail = computed(() => props.step.detail || (patient.value ? props.step.patience ?? '' : ''))
// The last detail stays while its line closes.
const shownDetail = ref(detail.value)
watch(detail, (value) => {
  if (value)
    shownDetail.value = value
})

const MAX_TASKS = 3
const shownTasks = computed(() => props.step.waiting?.slice(0, MAX_TASKS) ?? [])
const hiddenTasks = computed(() => Math.max(0, (props.step.waiting?.length ?? 0) - MAX_TASKS))
</script>

<template>
  <div v-if="step.waiting" class="flex min-w-0 items-start gap-3">
    <div
      class="agent-waiting flex min-w-0 flex-1 items-start gap-3"
      role="status"
      aria-live="polite"
      :aria-label="`${step.title}: ${step.detail}. The agent resumes when it finishes.`"
    >
      <span class="veille-ring size-9 shrink-0">
        <span class="veille-core grid size-5 place-items-center rounded-full">
          <Icon :name="Terminal" :size="10" />
        </span>
      </span>
      <span class="min-w-0 flex-1 pt-0.5" aria-hidden="true">
        <span class="flex min-w-0 items-baseline gap-1.5">
          <span class="min-w-0 truncate font-heading text-[14.5px] font-semibold">{{ step.title }}</span>
          <span v-if="step.since && $slots.action" class="shrink-0 text-xs font-medium tabular-nums text-muted">· {{ liveElapsed(step.since, now) }}</span>
        </span>
        <span class="mt-1.5 flex min-w-0 flex-wrap gap-1.5">
          <span
            v-for="(task, index) in shownTasks"
            :key="index"
            class="veille-task inline-flex min-w-0 max-w-full items-center gap-1.5 rounded-full px-2 py-0.5 text-[11.5px]"
            :title="task"
          >
            <span class="veille-dot size-1.5 shrink-0 rounded-full" />
            <span class="truncate">{{ task }}</span>
          </span>
          <span v-if="hiddenTasks" class="veille-task inline-flex items-center rounded-full px-2 py-0.5 text-[11.5px]">+{{ hiddenTasks }}</span>
        </span>
        <span class="mt-1.5 block text-[11.5px] text-muted">The agent resumes when it finishes.</span>
      </span>
      <span v-if="step.since && !$slots.action" class="shrink-0 pt-0.5 text-xs font-medium tabular-nums text-muted" aria-hidden="true">{{ liveElapsed(step.since, now) }}</span>
    </div>
    <slot name="action" />
  </div>
  <div v-else class="flex min-w-0 items-center gap-3">
    <div
      class="agent-working flex min-w-0 flex-1 items-center gap-3 transition-opacity duration-200"
      :class="{ 'opacity-0': quiet }"
      role="status"
      aria-live="polite"
      :aria-hidden="quiet || undefined"
      :aria-label="[step.title, step.detail].filter(Boolean).join(': ')"
    >
      <span class="souffle-halo size-9 shrink-0">
        <span class="souffle-core grid size-5 place-items-center rounded-full bg-accent text-surface">
          <Icon :name="Zap" :size="10" />
        </span>
      </span>
      <!-- As tall as title and detail together: the title alone stays centred on the halo, and
           the detail line opens under it without changing the row's height. -->
      <span class="flex min-h-10.5 min-w-0 flex-1 flex-col justify-center" aria-hidden="true">
        <span class="flex min-w-0 items-baseline gap-1.5 leading-6">
          <span :key="step.title" class="working-title souffle-sweep min-w-0 truncate font-heading text-[14.5px] font-semibold">{{ step.title }}…</span>
          <span v-if="step.since && $slots.action" class="shrink-0 text-xs font-medium tabular-nums text-muted">· {{ liveElapsed(step.since, now) }}</span>
        </span>
        <span class="souffle-detail grid" :class="{ open: detail }">
          <span class="min-h-0 overflow-hidden">
            <span class="block truncate text-[11.5px] leading-4.5 text-muted" :class="{ 'font-mono': step.detail }">{{ shownDetail }}</span>
          </span>
        </span>
      </span>
      <span v-if="step.since && !$slots.action" class="shrink-0 text-xs font-medium tabular-nums text-muted" aria-hidden="true">{{ liveElapsed(step.since, now) }}</span>
    </div>
    <slot name="action" />
  </div>
</template>
