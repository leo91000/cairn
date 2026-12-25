<script setup lang="ts">
import type { ActivityWait } from '../activity'
import type { LiveWait, WaitTone } from '../chat-wait'
import type { IconName } from '../icons'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import {
  githubWaitLinks,
  observedTarget,
  recordedTitle,
  waitCountdown,
  waitDue,
  waitGroup,
  waitMembers,
  waitOutcome,
  waitProgress,
  waitResumeView,
  waitTarget,
  wakeTime,
} from '../chat-wait'
import {
  Bot,
  ChevronDown,
  CircleCheck,
  CircleX,
  Clock,
  Hourglass,
  Layers,
  Pause,
  RefreshCw,
  TriangleAlert,
  Workflow,
} from '../icons'
import { timeLeft, waited } from '../time'
import Icon from './Icon.vue'
import WaitLinks from './WaitLinks.vue'
import WaitMembers from './WaitMembers.vue'

const props = defineProps<{
  wait: ActivityWait
  /** The conversation's pending wakeup; absent where it is unknown, as in a run's history. */
  live?: LiveWait
  readOnly?: boolean
}>()
const emit = defineEmits<{ pause: [], resume: [wakeupId: string] }>()

const now = ref(Date.now())
let clock: ReturnType<typeof setInterval> | undefined
const wakeup = computed(() => props.wait.wakeup)
const state = computed(() => waitProgress(props.wait, props.live))
const current = computed(() => state.value.current)
const observation = computed(() => state.value.observation)
const finished = computed(() => state.value.finished)
const cancelled = computed(() => state.value.cancelled)
const paused = computed(() => state.value.paused)
const pausable = computed(() => state.value.pausable)
// Pending: the conversation still waits for this wakeup, with its deadline ahead.
const pending = computed(() => state.value.pending)
watch(pending, (value) => {
  clearInterval(clock)
  now.value = Date.now()
  if (value)
    clock = setInterval(() => now.value = Date.now(), 1000)
}, { immediate: true })
onBeforeUnmount(() => clearInterval(clock))

// Cairn updates the pending wakeup, and its plugin's words, as it polls; the scheduling event
// keeps the original.
const polled = computed(() => current.value ? props.live!.wakeup! : wakeup.value)
const target = computed(() => polled.value ? waitTarget(polled.value, now.value) : null)
const icons: Record<string, IconName> = {
  timer: Hourglass,
  condition: Workflow,
  run: Bot,
  task: Bot,
  group: Layers,
}

// Its result arrived while the turn that scheduled it still runs: that turn may block it.
const environmentLost = computed(() => current.value && props.live?.resume?.state === 'environment_lost')
const accepted = computed(() => current.value && props.live?.resume?.state === 'stopping')
const resume = computed(() => {
  const live = props.live?.resume
  return (pending.value || environmentLost.value || accepted.value) && live && live.wakeupId === wakeup.value?.id
    ? waitResumeView(live, now.value, paused.value)
    : null
})

// A grouped wait lists its conditions: the final results once it ended, else Cairn's progress.
const groupMode = computed(() => {
  const mode = waitGroup(polled.value?.condition)?.mode ?? observation.value?.mode
  return mode === 'any' || mode === 'all' ? mode : null
})
const members = computed(() => groupMode.value ? waitMembers(polled.value, finished.value ? observation.value : undefined, environmentLost.value) : [])

const links = computed(() => githubWaitLinks(polled.value?.condition, polled.value?.display?.details, observation.value))
const job = computed(() => polled.value?.condition?.type === 'job_finished' || observation.value?.type === 'job_finished')
const receipt = computed(() => job.value && finished.value && !resume.value && observation.value?.jobResult ? waitOutcome(observation.value).detail : '')
const compact = computed(() => pending.value && !resume.value && (members.value.length > 0 || links.value.length > 0 || job.value))
const showDetails = ref(false)
watch(() => wakeup.value?.id, () => showDetails.value = false)
const remaining = computed(() => members.value.filter(member => !member.outcome))
const retrying = computed(() => remaining.value.find(member => member.lastError))
const problem = computed(() => members.value.find(member => member.outcome?.tone === 'error')
  ?? members.value.find(member => member.outcome?.tone === 'warning') ?? retrying.value)
const focusedMember = computed(() => {
  if (problem.value)
    return problem.value
  if (remaining.value.length === 1)
    return remaining.value[0]
  if (groupMode.value === 'any')
    return remaining.value.find(member => member.jobStatus || member.links)
  return undefined
})
const focus = computed(() => {
  if (focusedMember.value)
    return focusedMember.value.title
  if (groupMode.value === 'any')
    return 'First result'
  if (members.value.length)
    return `${remaining.value.length} remaining`
  if (job.value)
    return target.value!.short
  const condition = polled.value?.condition
  return condition?.type === 'plugin' && condition.conditionType === 'github_pr_checks' ? 'Required checks' : 'GitHub Actions'
})
const summary = computed(() => {
  const due = waitDue(polled.value!, now.value)
  const retry = retrying.value || polled.value?.lastError
  const retryLabel = due ? 'Check failed' : 'Check failed · retrying'
  const issue = [problem.value?.outcome?.title, retry && retryLabel].filter(Boolean).join(' · ')
  if (due)
    return [issue, 'Resuming soon'].filter(Boolean).join(' · ')
  const status = issue || (groupMode.value === 'any' ? 'Waiting for any' : 'In progress')
  return `${status} · deadline ${wakeTime(polled.value!.wakeAt, now.value)}`
})
const visibleLinks = computed(() => {
  if (!compact.value || showDetails.value || !members.value.length)
    return links.value
  return focusedMember.value ? focusedMember.value.links : remaining.value.find(member => member.links)?.links
})

// Why the agent waits, shown apart from the status: a long one is clamped so the card stays small.
const reason = computed(() => wakeup.value?.reason ?? props.wait.reason ?? '')
const reasonText = ref<HTMLElement>()
const expanded = ref(false)
const clamped = ref(false)
const observer = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(measure)

function measure() {
  const element = reasonText.value
  clamped.value = !!element && !expanded.value && element.scrollHeight > element.clientHeight + 1
}

watch(reasonText, (element) => {
  observer?.disconnect()
  if (element)
    observer?.observe(element)
}, { flush: 'post' })
watch(reason, () => nextTick(measure))
onBeforeUnmount(() => observer?.disconnect())

const view = computed<{
  tone: WaitTone | 'live' | 'paused'
  icon: IconName
  title: string
  detail: string
}>(() => {
  if (environmentLost.value && resume.value) {
    const outcome = observation.value ? waitOutcome(observation.value) : null
    return {
      tone: 'warning',
      icon: TriangleAlert,
      title: resume.value.title,
      detail: [target.value?.short, outcome?.title, outcome?.detail, resume.value.detail].filter(Boolean).join(' · '),
    }
  }

  if (accepted.value && resume.value) {
    return {
      tone: paused.value ? 'paused' : 'live',
      icon: paused.value ? Pause : icons[target.value!.kind]!,
      title: resume.value.title,
      detail: resume.value.detail,
    }
  }

  if (finished.value) {
    if (!wakeup.value?.condition && !observation.value) {
      return {
        tone: 'neutral',
        icon: Clock,
        title: 'Resumed as scheduled',
        detail: duration(),
      }
    }

    const outcome = waitOutcome(observation.value)
    const icon = outcome.tone === 'ok' ? CircleCheck : outcome.tone === 'error' ? CircleX : outcome.tone === 'warning' ? TriangleAlert : Clock
    return {
      tone: outcome.tone,
      icon,
      title: outcome.title,
      // Like a pending one, a finished card says why it waited, above this.
      detail: [awaited(), receipt.value ? '' : outcome.detail, resolution()].filter(Boolean).join(' · '),
    }
  }

  if (props.wait.ended === 'replaced') {
    return {
      tone: 'paused',
      icon: Hourglass,
      title: 'Replaced by a later wait call',
      detail: '',
    }
  }

  if (cancelled.value) {
    return {
      tone: 'paused',
      icon: Hourglass,
      title: 'Wait cancelled',
      detail: '',
    }
  }

  if (paused.value) {
    return {
      tone: 'paused',
      icon: Pause,
      title: target.value!.title,
      detail: '',
    }
  }

  if (resume.value) {
    return {
      tone: resume.value.canResume ? 'warning' : 'live',
      icon: resume.value.canResume ? TriangleAlert : icons[target.value!.kind]!,
      title: resume.value.title,
      detail: [target.value!.short, resume.value.detail].filter(Boolean).join(' · '),
    }
  }

  // A run's history cannot tell whether the wait still stands: it is shown as recorded.
  return {
    tone: props.live ? 'live' : 'neutral',
    icon: icons[target.value!.kind]!,
    title: props.live ? target.value!.title : recordedTitle(wakeup.value!, now.value),
    detail: '',
  }
})

/** A finished card still names what it waited for; a timer's outcome says it already. */
function awaited() {
  // A group's outcome counts its results already.
  if (groupMode.value)
    return ''
  if (!wakeup.value)
    return observedTarget(observation.value)
  return wakeup.value.condition ? target.value!.short : ''
}

/** After its result: how the conversation went on, or why it did not. */
function resolution() {
  if (!wakeup.value)
    return 'The result was already available'
  if (props.wait.resumedAt)
    return duration()
  if (props.wait.ended === 'replaced')
    return 'Replaced by a later wait call'
  if (cancelled.value)
    return 'Wait cancelled'
  if (paused.value)
    return 'Resumes when you resume the conversation'
  return 'Resuming when capacity allows'
}

function duration() {
  const start = wakeup.value?.createdAt
  return start && props.wait.resumedAt ? `Waited ${waited(props.wait.resumedAt - start)}` : ''
}

const chips = computed(() => !finished.value && !cancelled.value && !state.value.replaced ? target.value?.details.filter(Boolean) ?? [] : [])
const checked = computed(() => {
  const next = polled.value?.nextCheckAt
  // Cairn checks a plugin condition only once the turn has ended, and until the deadline.
  // A group times each of its conditions in its own list.
  if (!pending.value || !props.live?.settled || waitDue(polled.value!, now.value) || !polled.value?.condition || ['run_finished', 'group', 'job_finished'].includes(polled.value.condition.type))
    return ''
  if (polled.value.lastError)
    return ''
  return next && next > now.value ? `Next check in ${timeLeft(next - now.value)}` : 'Checking…'
})
const progress = computed(() => {
  const value = wakeup.value
  if (!value || !pending.value)
    return 0
  const total = value.wakeAt - value.createdAt
  return total > 0 ? Math.min(100, Math.max(0, ((now.value - value.createdAt) / total) * 100)) : 100
})
const tones: Record<string, string> = {
  live: 'bg-soft text-accent',
  paused: 'bg-hover text-muted',
  neutral: 'bg-hover text-muted',
  ok: 'bg-success/12 text-success',
  error: 'bg-danger-surface text-danger',
  warning: 'bg-warning-surface text-warning',
}
</script>

<template>
  <article class="chat-wait my-3 overflow-hidden rounded-card border border-line bg-surface" :aria-label="view.title">
    <div v-if="compact" class="flex items-center gap-2 px-3 py-2">
      <button
        type="button"
        class="flex min-w-0 flex-1 items-center gap-3 py-2 text-left"
        :aria-expanded="showDetails"
        @click="showDetails = !showDetails"
      >
        <span
          v-if="members.length"
          class="wait-ring grid min-h-11 min-w-11 shrink-0 place-items-center rounded-full bg-soft p-[3px] text-xs font-bold tabular-nums text-accent"
          :style="{ '--wait-ring': `${100 * (1 - remaining.length / members.length)}%` }"
          data-testid="wait-ring"
        >
          <span class="grid size-full place-items-center rounded-full bg-surface px-1">{{ members.length - remaining.length }}/{{ members.length }}</span>
        </span>
        <Icon
          v-else
          :name="Workflow"
          :size="20"
          class="text-accent"
        />
        <span class="min-w-0 flex-1">
          <span class="block text-sm font-bold text-ink" :class="showDetails ? 'wrap-anywhere' : 'truncate'">{{ focus }}</span>
          <span class="block text-xs wrap-anywhere" :class="problem || polled?.lastError ? 'text-danger' : 'text-muted'">{{ summary }}</span>
        </span>
        <Icon
          :name="ChevronDown"
          :size="16"
          class="text-muted"
          :class="{ 'rotate-180': showDetails }"
        />
      </button>
      <button
        v-if="pausable && !readOnly"
        type="button"
        class="grid size-11 shrink-0 place-items-center rounded-full bg-soft text-accent disabled:opacity-50"
        aria-label="Pause wait"
        :disabled="live?.busy"
        @click="emit('pause')"
      >
        <Icon :name="Pause" :size="17" />
      </button>
    </div>
    <div v-else class="flex items-start gap-3 px-3.5 py-3">
      <span class="relative grid size-8 shrink-0 place-items-center rounded-lg" :class="tones[view.tone]">
        <Icon :name="view.icon" :size="16" />
        <span v-if="pending" class="live-dot absolute -right-0.5 -top-0.5" />
      </span>
      <div class="min-w-0 flex-1">
        <p class="m-0! text-sm font-semibold leading-snug text-ink">
          {{ view.title }}
        </p>
        <template v-if="reason">
          <p ref="reasonText" class="m-0! mt-0.5 text-xs text-muted wrap-anywhere whitespace-pre-line" :class="{ 'line-clamp-3': !expanded }">
            {{ reason }}
          </p>
          <button
            v-if="clamped || expanded"
            type="button"
            class="mt-0.5 text-xs font-semibold text-accent hover:underline"
            :aria-expanded="expanded"
            @click="expanded = !expanded; nextTick(measure)"
          >
            {{ expanded ? 'Show less' : 'Show more' }}
          </button>
        </template>
        <p v-if="view.detail" class="m-0! mt-0.5 text-xs text-muted wrap-anywhere">
          {{ view.detail }}
        </p>
        <details v-if="receipt" class="text-xs text-muted">
          <summary class="cursor-pointer">
            Details
          </summary>
          <span class="whitespace-pre-wrap wrap-anywhere">{{ receipt }}</span>
        </details>
        <p v-if="chips.length || checked || (pending && polled?.lastError)" class="m-0! mt-2 flex flex-wrap gap-1.5 text-2xs">
          <span v-for="chip in chips" :key="chip" class="rounded-full bg-hover px-2 py-0.5 font-mono text-muted">{{ chip }}</span>
          <span v-if="pending && polled?.lastError" class="flex items-center gap-1 rounded-full bg-warning-surface px-2 py-0.5 font-semibold text-warning" :title="polled.lastError">
            <Icon :name="TriangleAlert" :size="11" />Check failed · retrying
          </span>
          <span v-else-if="checked" class="flex items-center gap-1 rounded-full bg-soft px-2 py-0.5 font-semibold text-accent">
            <Icon :name="RefreshCw" :size="11" />{{ checked }}
          </span>
        </p>
      </div>
      <div v-if="pending && wakeup && !resume" class="shrink-0 text-right">
        <p class="m-0! font-heading text-base font-bold tabular-nums leading-tight text-accent">
          {{ waitCountdown(wakeup, now) }}
        </p>
        <!-- A timer names its time in the title already. -->
        <p v-if="wakeup.condition" class="m-0! mt-0.5 text-2xs text-subtle">
          deadline {{ wakeTime(wakeup.wakeAt, now) }}
        </p>
      </div>
      <div v-else-if="paused && !finished && wakeup" class="shrink-0 text-right">
        <p class="m-0! text-sm font-semibold text-muted">
          Paused
        </p>
        <p v-if="wakeup.condition" class="m-0! mt-0.5 text-2xs text-subtle">
          deadline {{ wakeTime(wakeup.wakeAt, now) }}
        </p>
      </div>
      <p v-else-if="!finished && !live && wakeup?.condition" class="m-0! shrink-0 text-2xs text-subtle">
        Deadline {{ wakeTime(wakeup.wakeAt, now) }}
      </p>
    </div>
    <WaitLinks v-if="visibleLinks?.length" :links="visibleLinks" class="px-3.5 pb-2" />
    <div v-if="members.length && (!compact || showDetails)" class="px-3.5 pb-3">
      <WaitMembers
        :members="members"
        :inline="compact"
        :mode="groupMode!"
        :live="pending"
        :finished="finished"
        :timed-out="observation?.state === 'timed_out'"
        :folded="finished && !current"
        :now="now"
      />
    </div>
    <div v-if="compact && showDetails" class="border-t border-line px-3.5 py-2 text-xs text-muted wrap-anywhere">
      <span v-if="groupMode">{{ groupMode === 'any' ? 'Resume on first result' : 'Resume after all results' }}</span>
      <p v-if="reason" class="m-0! whitespace-pre-line">
        {{ reason }}
      </p>
      <span>{{ [...chips, checked].filter(Boolean).join(' · ') }}</span>
    </div>
    <div v-if="resume?.canResume && wakeup && !readOnly" class="-mt-1 flex justify-end px-3 pb-2.5">
      <button
        type="button"
        class="flex items-center gap-1.5 rounded-lg bg-accent px-2.5 py-1 text-xs font-semibold text-on-brand hover:opacity-90 disabled:opacity-50"
        :disabled="live?.busy"
        @click="emit('resume', wakeup.id)"
      >
        <Icon :name="RefreshCw" :size="13" />Stop it and resume
      </button>
    </div>
    <div v-if="pausable && !compact && !readOnly" class="-mt-1 flex justify-end px-3 pb-2.5">
      <button
        type="button"
        class="flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-semibold text-muted hover:bg-hover hover:text-ink disabled:opacity-50"
        :disabled="live?.busy"
        @click="emit('pause')"
      >
        <Icon :name="Pause" :size="13" />Pause wait
      </button>
    </div>
    <div v-if="pending && !compact" class="h-[3px] bg-hover" aria-hidden="true">
      <i class="block h-full rounded-r-full bg-accent transition-[width] duration-1000 ease-linear" :style="{ width: `${progress}%` }" />
    </div>
  </article>
</template>

<style>
/* The group's ring sweeps to its new share as each result arrives; a card shown at rest does not. */
@property --wait-ring {
  syntax: '<percentage>';
  inherits: false;
  initial-value: 0%;
}

.wait-ring {
  background: conic-gradient(currentColor var(--wait-ring), var(--color-line) 0);
  transition: --wait-ring var(--duration-slow) var(--ease-settle);
}

@media (prefers-reduced-motion: reduce) {
  .wait-ring {
    transition: none;
  }
}
</style>
