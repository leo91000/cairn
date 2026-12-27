<script setup lang="ts">
import type { HookRule } from '../../../../packages/contracts/generated/typescript/HookRule'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { IconName } from '../icons'
import type { FlowStep } from '../rule-flow'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { state } from '../api'
import { catalogHook, describeTrigger, statusTitles } from '../hook-rules'
import {
  Bookmark,
  CalendarClock,
  Code,
  Hourglass,
  MessageCircle,
  Repeat,
  Split,
  Wrench,
  Zap,
} from '../icons'
import { focusAndReveal, restoreUnclaimedFocus } from '../navigation-focus'
import { scheduleSentence } from '../rule-agenda'
import { dailyRuns, nextDay, runState } from '../rule-calendar'
import { flowSteps } from '../rule-flow'
import { useRuleRuns } from '../rule-runs'
import { scheduleTimeFormatter } from '../schedule-time'
import { duration, relativeTime } from '../time'
import { workspaceFilKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import PluginMark from './PluginMark.vue'
import RuleRunMark from './RuleRunMark.vue'
import RuleTrial from './RuleTrial.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

// A rule told in one page: what happens, what it did lately, and which version runs.
const props = defineProps<{
  rule: HookRule
  catalog: HookRuleCatalog | null
  agentName: (id: string) => string
  creator: string
  heading: 'h2' | 'h3'
}>()
const emit = defineEmits<{ open: [tab: 'history' | 'code' | 'versions'] }>()

const DAYS = 30
const shell = inject(workspaceFilKey, undefined)
const now = computed(() => shell?.now.value ?? Date.now())
const today = computed(() => new Date(now.value).setHours(0, 0, 0, 0))
const {
  runs,
  error,
  outdated,
  load,
} = useRuleRuns(() => ({
  from: nextDay(new Date(today.value), 1 - DAYS).getTime(),
  to: nextDay(new Date(today.value)).getTime(),
  ruleId: props.rule.id,
}))
let timer: ReturnType<typeof setInterval>
onMounted(() => {
  timer = setInterval(() => {
    if (!document.hidden)
      void load()
  }, 10000)
})
onBeforeUnmount(() => clearInterval(timer))

// Its history and remembered values are its creator's, whom the owner stands in for.
const triable = computed(() => props.rule.allowed.edit || state.installationRole === 'owner')
const trigger = computed(() => describeTrigger(props.rule.definition.trigger, props.catalog))
const clock = computed(() => props.rule.definition.trigger.type === 'clock' ? props.rule.definition.trigger : undefined)
const hook = computed(() => catalogHook(props.catalog, props.rule.definition.trigger))

// An hour repeated by a clock change needs its offset.
const once = computed(() => clock.value && !clock.value.cron && clock.value.at != null ? `${scheduleTimeFormatter(clock.value.timezone, 'medium')(clock.value.at)} (${clock.value.timezone})` : '')

const LIMIT = 40
const steps = computed(() => flowSteps(props.rule.definition, { agent: props.agentName, catalog: props.catalog }))
const icons: Record<FlowStep['kind'], IconName> = {
  condition: Split,
  each: Repeat,
  agent: MessageCircle,
  tool: Wrench,
  conversation: MessageCircle,
  value: Bookmark,
  wait: Hourglass,
  code: Code,
}

const days = computed(() => dailyRuns(runs.value?.runs ?? [], now.value, DAYS))
const most = computed(() => Math.max(1, ...days.value.map(day => day.total)))
// A launch skipped while a conversation still worked is told apart: it did nothing.
const launched = computed(() => (runs.value?.runs ?? []).filter(run => !run.skipped))
const summary = computed(() => {
  const all = launched.value
  const done = all.filter(run => run.status === 'completed' && run.finishedAt != null)
  return {
    total: all.length,
    skipped: (runs.value?.runs.length ?? 0) - all.length,
    failed: all.filter(run => run.status === 'failed').length,
    average: done.length ? duration(done.reduce((sum, run) => sum + run.finishedAt! - run.createdAt, 0) / done.length) : '',
  }
})
const summaryText = computed(() => [
  `${summary.value.total} ${summary.value.total === 1 ? 'run' : 'runs'}`,
  summary.value.failed ? `${summary.value.failed} failed` : '',
  summary.value.skipped ? `${summary.value.skipped} skipped` : '',
].filter(Boolean).join(', '))
const summaryDetail = computed(() => `${summary.value.failed ? `, ${summary.value.failed} failed` : ''}${summary.value.average ? ` · ${summary.value.average} on average` : ''}${summary.value.skipped ? ` · ${summary.value.skipped} skipped` : ''}`)
const recent = computed(() => launched.value.slice(-4).reverse())
const nextRunText = computed(() => props.rule.nextRun == null ? '' : new Date(props.rule.nextRun).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }))

const more = ref(false)
const shownSteps = computed(() => more.value ? steps.value : steps.value.slice(0, LIMIT))
const flow = ref<HTMLElement>()
const lately = ref<HTMLElement>()

// These two buttons leave once they did their work: the reader goes on from what they brought.
async function showMore() {
  more.value = true
  await nextTick()
  focusAndReveal(flow.value?.querySelectorAll<HTMLElement>('.card')[LIMIT + 1])
}

watch(error, async (next) => {
  const retried = !next && document.activeElement?.closest('[data-runs-retry]')
  await nextTick()
  if (retried)
    restoreUnclaimedFocus(document, lately.value?.querySelector<HTMLElement>('#rule-lately'))
})
</script>

<template>
  <div class="grid grid-cols-1 gap-x-12 gap-y-9 @min-[820px]:grid-cols-[minmax(0,1fr)_19rem]">
    <section aria-labelledby="rule-flow" class="min-w-0">
      <component :is="heading" id="rule-flow" class="mb-3 text-lg! font-bold!">
        What happens
      </component>
      <ol ref="flow" class="flow grid grid-cols-1">
        <li class="card">
          <PluginMark
            v-if="hook?.pluginId"
            :plugin="hook.pluginId"
            :brand="hook.brand"
            :size="38"
          />
          <span v-else class="mark bg-variant text-ink"><Icon :name="clock ? CalendarClock : Zap" :size="19" /></span>
          <div class="min-w-0">
            <p class="label">
              When
            </p>
            <p class="title">
              {{ clock ? clock.cron ? scheduleSentence(clock) : 'Once' : trigger.title }}
            </p>
            <p v-if="once" class="detail">
              {{ once }}
            </p>
            <p v-else-if="nextRunText" class="detail">
              Next run <time aria-label="Next run" :datetime="new Date(rule.nextRun!).toISOString()">{{ nextRunText }}</time>
            </p>
            <p v-else-if="!clock" class="detail">
              {{ trigger.source }}
            </p>
          </div>
        </li>
        <li
          v-for="step in shownSteps"
          :key="step.key"
          tabindex="-1"
          class="card focus-visible:outline-2 focus-visible:outline-accent"
          :class="{ 'has-branch': step.branch }"
          :style="{ marginLeft: `${Math.min(step.depth, 3) * 22 + Math.max(0, step.depth - 3) * 10}px` }"
        >
          <span v-if="step.branch" class="branch">{{ step.branch }}</span>
          <AgentAvatar
            v-if="step.agentId"
            :name="agentName(step.agentId)"
            :identity="step.agentId"
            :size="38"
          />
          <span v-else class="mark" :class="step.kind === 'condition' ? 'bg-warning-surface text-warning' : 'bg-variant text-ink'"><Icon :name="icons[step.kind]" :size="19" /></span>
          <div class="min-w-0">
            <p class="label">
              {{ step.label }}
            </p>
            <p class="title">
              {{ step.title }}
            </p>
            <p v-if="step.detail" class="detail line-clamp-3">
              {{ step.detail }}
            </p>
            <button
              v-if="step.kind === 'code'"
              type="button"
              class="mt-1 text-[13px] font-semibold text-accent hover:underline phone:min-h-11"
              @click="emit('open', 'code')"
            >
              Read the code
            </button>
          </div>
        </li>
      </ol>
      <UiButton v-if="steps.length > LIMIT && !more" class="mt-4" @click="showMore">
        Show {{ steps.length - LIMIT }} more steps
      </UiButton>
      <p class="mt-4 flex min-w-0 items-center gap-2 text-[13px] text-muted">
        <AgentAvatar :name="agentName(rule.definition.executionAgentId)" :identity="rule.definition.executionAgentId" :size="20" />
        <span class="min-w-0 truncate">With the rights of <span class="font-semibold text-ink">{{ agentName(rule.definition.executionAgentId) }}</span></span>
      </p>
    </section>

    <div class="grid min-w-0 grid-cols-1 content-start gap-9">
      <RuleTrial
        v-if="triable"
        :definition="rule.definition"
        :rule-id="rule.id"
        :catalog="catalog"
        :agent-name="agentName"
        :heading="heading"
      />
      <section
        v-if="!outdated"
        ref="lately"
        aria-labelledby="rule-lately"
        class="min-w-0"
      >
        <div class="mb-3 flex items-center gap-1">
          <component
            :is="heading"
            id="rule-lately"
            tabindex="-1"
            class="text-lg! font-bold!"
          >
            Last {{ DAYS }} days
          </component>
          <UiHelp :about="`Last ${DAYS} days`" :text="`${summary.skipped ? 'A launch is skipped while a conversation of the rule still works. ' : ''}An event that led to no action leaves no run here.`" />
        </div>
        <div v-if="error" class="grid justify-items-start gap-2 text-[13px] text-muted" role="alert">
          The runs could not be loaded. {{ error }}
          <UiButton size="small" data-runs-retry @click="load">
            Try again
          </UiButton>
        </div>
        <template v-if="runs">
          <div role="img" class="flex h-16 items-end gap-1" :aria-label="`${summaryText} in the last ${DAYS} days`">
            <span
              v-for="day in days"
              :key="day.date.getTime()"
              class="flex min-w-0 flex-1 flex-col overflow-hidden rounded-sm"
              :title="`${day.date.toLocaleDateString('en-GB', { day: 'numeric', month: 'long' })}: ${day.total} ${day.total === 1 ? 'run' : 'runs'}${day.failed ? `, ${day.failed} failed` : ''}`"
              :style="{ height: day.total ? `${Math.max(10, day.total / most * 100)}%` : '3px' }"
            >
              <span v-if="day.failed" class="min-h-1 bg-danger" :style="{ flexGrow: day.failed }" />
              <span v-if="day.total > day.failed" class="min-h-0.5 bg-accent/85" :style="{ flexGrow: day.total - day.failed }" />
              <span v-if="!day.total" class="h-full bg-control" />
            </span>
          </div>
          <p class="mt-2.5 text-[13px] text-muted">
            <span class="font-semibold text-ink">{{ summary.total }} {{ summary.total === 1 ? 'run' : 'runs' }}</span>{{ summaryDetail }}
          </p>
          <p v-if="runs.runsTruncated.length" class="mt-1 text-xs text-muted">
            Some may be missing: Cairn keeps the 200 latest runs of a rule.
          </p>
          <ul v-if="recent.length" class="mt-3 divide-y divide-line border-y border-line">
            <li v-for="run in recent" :key="run.id" class="flex min-h-10 items-center gap-2.5 text-[13px]">
              <RuleRunMark :state="runState(run)" :size="17" />
              <span aria-hidden="true" class="min-w-0 flex-1 truncate font-semibold text-ink">{{ statusTitles[run.status] }}</span>
              <span v-if="run.finishedAt" class="shrink-0 text-muted">{{ duration(run.finishedAt - run.createdAt) }}</span>
              <time :datetime="new Date(run.createdAt).toISOString()" class="w-20 shrink-0 text-right text-muted">{{ relativeTime(run.createdAt, now) }}</time>
            </li>
          </ul>
          <button
            v-if="recent.length"
            type="button"
            class="mt-2.5 text-[13px] font-semibold text-accent hover:underline phone:min-h-11"
            @click="emit('open', 'history')"
          >
            See the full history
          </button>
        </template>
        <p v-else-if="!error" role="status" class="text-[13px] text-muted">
          Loading the runs…
        </p>
      </section>

      <section aria-labelledby="rule-version" class="min-w-0">
        <component :is="heading" id="rule-version" class="mb-1.5 text-lg! font-bold!">
          Versions
        </component>
        <p class="text-[13px] text-muted">
          Version {{ rule.version }}, by {{ creator }}, {{ relativeTime(rule.updatedAt, now) }}.
          <button type="button" class="font-semibold text-accent hover:underline phone:min-h-11" @click="emit('open', 'versions')">
            See them all
          </button>
        </p>
      </section>
    </div>
  </div>
</template>

<style scoped>
.flow { gap: 24px; }
.card {
  position: relative;
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 14px;
  border: 1px solid var(--color-line);
  border-radius: 20px;
  background: var(--color-surface);
  padding: 14px 16px;
}
/* The thread that leads from one step to the next. */
.card + .card::before {
  content: '';
  position: absolute;
  left: 34px;
  bottom: calc(100% + 1px);
  width: 2px;
  height: 24px;
  background: var(--color-control);
}
.branch {
  position: absolute;
  left: 46px;
  bottom: calc(100% + 3px);
  color: var(--color-muted);
  font-size: 12.5px;
}
.mark {
  display: grid;
  width: 38px;
  height: 38px;
  flex-shrink: 0;
  place-items: center;
  border-radius: 12px;
}
.label, .detail { color: var(--color-muted); font-size: 13px; line-height: 1.45; }
.title { color: var(--color-ink); font-size: 15px; font-weight: 600; line-height: 1.4; overflow-wrap: anywhere; }
.detail { overflow-wrap: anywhere; }
</style>
