<script setup lang="ts">
import type { IconName } from '../icons'
import type { Activity, FilItem } from '../signal'
import { computed, inject, useId } from 'vue'
import { chatListKnown } from '../chat-list'
import { waitUntil } from '../chat-wait'
import {
  Circle,
  CircleAlert,
  CircleCheck,
  CirclePause,
  Clock,
} from '../icons'
import { shortAge, upcomingTime } from '../time'
import { workspaceFilKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

// The conversations of one agent or one project: what is under way or waits for someone, then the latest ones.
const props = defineProps<{
  activity: Activity
  name: string
  /** What to say while nothing is under way. */
  quiet: string
  /** What tells one conversation from another here: its project, or its agent. */
  place: (item: FilItem) => string | null
}>()
const emit = defineEmits<{ all: [] }>()
const shell = inject(workspaceFilKey)!
const id = useId()
const SHOWN = 6
const recent = computed(() => props.activity.recent.slice(0, SHOWN))

const moment = (at: number) => upcomingTime(at, shell.now.value)

const tones: Partial<Record<FilItem['kind'], string>> = {
  question: 'text-answer',
  failed: 'text-danger',
  reconnect: 'text-warning',
  review: 'text-warning',
}
const detail = (item: FilItem) => [item.subtitle, props.place(item)].filter(Boolean).join(' · ')

function wait(item: FilItem) {
  return item.wakeAt === undefined
    ? shortAge(item.at, shell.now.value)
    : waitUntil({ ...item, wakeAt: item.wakeAt }, shell.now.value, moment)
}

function mark(item: FilItem): { icon: IconName, tone: string, label: string } {
  if (item.outcome === 'blocked')
    return { icon: CircleAlert, tone: 'text-warning', label: 'Blocked' }
  if (item.kind === 'paused')
    return { icon: CirclePause, tone: 'text-muted', label: 'Paused' }
  if (item.finished)
    return { icon: CircleCheck, tone: 'text-success', label: 'Finished' }
  return item.kind === 'unread'
    ? { icon: Clock, tone: 'text-muted', label: item.subtitle }
    : { icon: Circle, tone: 'text-muted', label: item.untouched ? 'Not started' : 'Stopped' }
}
</script>

<template>
  <div class="grid min-w-0 grid-cols-1 content-start gap-8">
    <section :aria-labelledby="`${id}-now`">
      <h2 :id="`${id}-now`" class="mb-2.5 text-base! font-bold!">
        Now
      </h2>
      <ul v-if="activity.now.length" class="grid grid-cols-1 gap-2">
        <li v-for="item in activity.now" :key="item.key">
          <RouterLink
            :to="item.to"
            class="group flex min-w-0 items-center gap-3 rounded-[18px] border border-line bg-surface px-4 py-3.5 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:gap-2.5 phone:px-3.5"
          >
            <AgentAvatar
              :name="item.agent"
              :identity="item.agentKey"
              :size="36"
              :working="item.kind === 'running'"
            />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-sm font-semibold text-ink">{{ item.title }}</span>
              <span class="block truncate text-xs" :class="tones[item.kind] ?? 'text-muted'">{{ detail(item) }}</span>
            </span>
            <span class="shrink-0 text-xs text-muted tabular-nums">{{ wait(item) }}</span>
            <span aria-hidden="true" class="shrink-0 rounded-[10px] bg-variant px-3 py-1.5 text-[13px] font-semibold text-ink group-hover:bg-hover phone:hidden">{{ item.kind === 'question' ? 'Answer' : 'Open' }}</span>
          </RouterLink>
        </li>
      </ul>
      <p v-else class="rounded-[18px] border border-dashed border-control px-4 py-4 text-sm text-muted">
        {{ chatListKnown ? quiet : 'Reading its conversations…' }}
      </p>
    </section>

    <section v-if="recent.length" :aria-labelledby="`${id}-recent`">
      <div class="flex items-center gap-3">
        <h2 :id="`${id}-recent`" class="flex-1 text-base! font-bold!">
          Recent work
        </h2>
        <button
          v-if="activity.total > recent.length + activity.now.length"
          type="button"
          class="min-h-9 rounded-lg px-2.5 text-[13px] font-semibold text-muted hover:bg-hover hover:text-ink phone:min-h-11"
          @click="emit('all')"
        >
          Find in the Fil<span class="sr-only"> the conversations of {{ name }}</span>
        </button>
      </div>
      <ul class="divide-y divide-line">
        <li v-for="item in recent" :key="item.key">
          <RouterLink :to="item.to" class="-mx-2.5 flex min-h-14 min-w-0 items-center gap-3 rounded-xl px-2.5 py-2.5 hover:bg-hover focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent">
            <Icon :name="mark(item).icon" :size="18" :class="mark(item).tone" />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-sm font-semibold text-ink">{{ item.title }}</span>
              <span class="block truncate text-xs text-muted">{{ [mark(item).label, place(item)].filter(Boolean).join(' · ') }}<template v-if="item.unread"> · <span class="font-semibold text-accent">Not read yet</span></template></span>
            </span>
            <span class="shrink-0 text-xs text-muted tabular-nums">{{ shortAge(item.at, shell.now.value) }}</span>
          </RouterLink>
        </li>
      </ul>
    </section>
  </div>
</template>
