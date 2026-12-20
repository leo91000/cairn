<script setup lang="ts">
import type { TaskOutcome } from '../../../../packages/contracts/contracts'
import { computed, ref, useId } from 'vue'
import {
  ChevronDown,
  CircleAlert,
  FileText,
  Info,
} from '../icons'
import { firstMark, useLiveMoments } from '../live-moments'
import Icon from './Icon.vue'
import Markdown from './Markdown.vue'
import MotionCollapse from './MotionCollapse.vue'

// Only work that needs attention reports an outcome here; completion is implicit.
// Reformat the reported time without remounting an expanded evidence panel.
const props = defineProps<{ outcome: TaskOutcome, agent: string, timeContext: string }>()

const expanded = ref(false)
// The evidence renders inside its collapse, which only updates for what it reads: reading the time
// context here reformats the reported time when the zone or locale changes.
const reported = computed(() => {
  void props.timeContext
  const time = new Date(props.outcome.reportedAt)
  return {
    iso: time.toISOString(),
    full: time.toLocaleString(),
    short: time.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
  }
})
const evidenceId = useId()
// A card that appears while the conversation is open marks its warning once; one it opens with is
// already there, and a card moving next to the message that reported it does not mark it again.
const outcomeKey = `${props.outcome.messageId}:${props.outcome.reportedAt}`
const firstAppearance = firstMark(outcomeKey) && useLiveMoments()()
const appearing = ref(firstAppearance)
</script>

<template>
  <section class="chat-outcome mt-4 min-w-0 rounded-card border border-warning/30 bg-warning-surface p-4 text-xs" aria-label="Task outcome" :data-settled-row="firstAppearance ? undefined : ''">
    <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
      <span class="inline-flex items-center gap-1.5 font-medium text-warning">
        <span
          class="inline-flex"
          :class="{ 'outcome-mark': appearing }"
          @animationend.self="appearing = false"
          @animationcancel.self="appearing = false"
        ><Icon :name="CircleAlert" :size="14" /></span>{{ outcome.status === 'blocked' ? 'Blocked' : 'Needs your input' }}
      </span>
      <span class="text-subtle" aria-hidden="true">·</span>
      <button
        class="inline-flex min-h-8 items-center gap-1.5 rounded-sm text-muted hover:text-ink phone:min-h-11"
        :aria-expanded="expanded"
        :aria-controls="evidenceId"
        @click="expanded = !expanded"
      >
        {{ expanded ? 'Hide' : 'View' }} {{ outcome.evidence.length ? 'evidence' : 'details' }}
        <Icon
          :name="ChevronDown"
          :size="13"
          class="transition-transform duration-(--duration-base) ease-(--ease-settle) motion-reduce:transition-none"
          :class="expanded ? 'rotate-180' : ''"
        />
      </button>
    </div>
    <div class="outcome-content mt-2 text-ink">
      <Markdown :content="outcome.reason" />
    </div>
    <slot />
    <MotionCollapse toggled>
      <div
        v-if="expanded"
        :id="evidenceId"
        class="mt-3 max-w-prose border-l-2 border-warning/40 pl-4"
      >
        <ul v-if="outcome.evidence.length" class="divide-y divide-line/70">
          <li v-for="(entry, index) in outcome.evidence" :key="index" class="flex min-w-0 items-start gap-3 py-3 first:pt-0">
            <Icon :name="FileText" :size="15" class="mt-0.5 shrink-0 text-subtle" />
            <div class="outcome-content min-w-0 flex-1 text-ink">
              <Markdown :content="entry" compact-links />
            </div>
          </li>
        </ul>
        <p class="mt-3 flex flex-wrap items-center gap-1.5 text-3xs text-muted">
          <Icon :name="Info" :size="12" />Reported by {{ agent }}
          <time :datetime="reported.iso" :title="reported.full">at {{ reported.short }}</time>
        </p>
      </div>
    </MotionCollapse>
  </section>
</template>

<style scoped>
.outcome-content :deep(.markdown) {
  font-size: 12px;
  line-height: 1.7;
}
.outcome-content :deep(.markdown > :last-child) {
  margin-bottom: 0;
}
/* The warning settles with a spring, from smaller and slightly turned. */
.outcome-mark {
  animation: outcome-mark var(--duration-slow) var(--ease-spring) both;
}
@keyframes outcome-mark {
  from {
    opacity: 0;
    transform: scale(0.6) rotate(-14deg);
  }
}
@media (prefers-reduced-motion: reduce) {
  .outcome-mark {
    animation: none;
  }
}
</style>
