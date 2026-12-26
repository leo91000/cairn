<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { HookRuleOccurrence } from '../../../../packages/contracts/generated/typescript/HookRuleOccurrence'
import type { HookRuleRun } from '../../../../packages/contracts/generated/typescript/HookRuleRun'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { CalendarEntry } from '../rule-calendar'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { useRoute } from 'vue-router'
import { CalendarClock, ChevronLeft, ChevronRight } from '../icons'
import { restoreUnclaimedFocus } from '../navigation-focus'
import {
  calendarOffset,
  calendarWeek,
  ENTRY_HEIGHT,
  HOUR_HEIGHT,
  nextDay,
  startOfWeek,
} from '../rule-calendar'
import { identityColor } from '../signal'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import RuleRunMark from './RuleRunMark.vue'

// The week of the rules: what ran, with how it ended, then what is planned.
const props = defineProps<{
  chats?: Chat[]
  rules: HookRuleSummary[]
  runs: HookRuleRun[]
  upcoming: HookRuleOccurrence[]
  now: number
  loaded: boolean
  error: string
  /** The installation is too old to list its runs. */
  outdated: boolean
  /** Runs of the week that the history may have forgotten, and planned ones left out. */
  runsTruncated: boolean
  upcomingTruncated: boolean
  agentName: (id: string) => string
}>()
const emit = defineEmits<{ retry: [] }>()
const monday = defineModel<Date>('monday', { required: true })
const route = useRoute()
const scroller = ref<HTMLElement>()
const heading = ref<HTMLElement>()

const byId = computed(() => new Map(props.rules.map(rule => [rule.id, rule])))
// Give each message its own lane identity so the calendar never groups it as a repeated rule.
const messages = computed(() => new Map<string, { chat: Chat, at: number }>(props.chats?.flatMap(chat =>
  (chat.scheduledTimes ?? []).map((at, index) => [`message:${chat.id}:${index}`, { chat, at }] as const),
)))
const week = computed(() => calendarWeek(
  monday.value,
  props.runs.filter(run => byId.value.has(run.ruleId)),
  [
    ...props.upcoming.filter(run => byId.value.has(run.ruleId)),
    ...Array.from(messages.value, ([ruleId, { at }]) => ({ ruleId, at })),
  ],
))
const empty = computed(() => week.value.days.every(day => !day.entries.length && !day.often.length))
const hasOften = computed(() => week.value.days.some(day => day.often.length))
const hours = computed(() => Array.from({ length: week.value.last - week.value.first }, (_, index) => week.value.first + index))
const today = computed(() => new Date(props.now).toDateString())
const nowOffset = computed(() => calendarOffset(props.now, week.value.first, week.value.last))

const range = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'long' })
const rangeYear = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'long', year: 'numeric' })
const weekday = new Intl.DateTimeFormat('en', { weekday: 'short' })
const fullDay = new Intl.DateTimeFormat('en-GB', { weekday: 'long', day: 'numeric', month: 'long' })
const time = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit' })
const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
const offset = computed(() => new Intl.DateTimeFormat('en', { timeZoneName: 'shortOffset' }).formatToParts(monday.value).find(part => part.type === 'timeZoneName')?.value ?? '')
const title = computed(() => {
  const sunday = nextDay(monday.value, 6)
  const format = monday.value.getFullYear() === new Date(props.now).getFullYear() && sunday.getFullYear() === monday.value.getFullYear() ? range : rangeYear
  return format.formatRange(monday.value, sunday)
})

function tint(entry: CalendarEntry) {
  const color = identityColor(byId.value.get(entry.ruleId)!.executionAgentId)
  return { background: `color-mix(in srgb, ${color} 14%, var(--color-surface))` }
}

// The hours worth seeing first: now in this week, the first run in another.
function reveal() {
  const pane = scroller.value
  if (!pane)
    return

  const days = week.value.days
  const index = days.findIndex(day => day.date.toDateString() === today.value)
  const tops = days.flatMap(day => day.entries.map(entry => entry.top))
  const top = index >= 0 ? nowOffset.value ?? 0 : tops.length ? Math.min(...tops) : 0
  const column = pane.querySelector<HTMLElement>(`[data-day="${Math.max(0, index)}"]`)
  pane.scrollTop = Math.max(0, top - pane.clientHeight / 3)
  pane.scrollLeft = index > 0 && column ? column.offsetLeft - pane.clientWidth / 3 : 0
}

watch(() => monday.value.getTime(), reveal, { flush: 'post' })

function showToday() {
  const week = startOfWeek(new Date(props.now))
  // The same week again would not move the pane by itself.
  if (week.getTime() === monday.value.getTime())
    reveal()
  else
    monday.value = week
}

// The notes of a week make its header taller: what the keyboard reaches stays below it.
const header = ref<HTMLElement>()
const headerHeight = ref(112)
let observer: ResizeObserver | undefined
onMounted(() => {
  observer = new ResizeObserver(() => headerHeight.value = header.value?.offsetHeight ?? headerHeight.value)
  observer.observe(header.value!)
})
onBeforeUnmount(() => observer?.disconnect())

// The button that asked again leaves with the error.
watch(() => props.error, async (error) => {
  const retried = !error && document.activeElement?.closest('[data-runs-retry]')
  await nextTick()
  if (retried)
    restoreUnclaimedFocus(document, heading.value)
})

onMounted(reveal)
watch(() => props.loaded, async (loaded) => {
  if (!loaded || scroller.value?.contains(document.activeElement))
    return
  await nextTick()
  reveal()
})
const pill = 'press pointer-events-auto inline-flex h-10 items-center justify-center rounded-full border border-line bg-surface font-semibold text-ink shadow-lift'
</script>

<template>
  <section aria-label="Week" class="relative flex min-h-0 flex-1 flex-col">
    <div class="pointer-events-none absolute inset-x-4 top-3.5 z-20 flex items-center justify-center gap-2">
      <div :class="pill" class="min-w-0 p-1">
        <button
          type="button"
          class="grid size-8 shrink-0 place-items-center rounded-full hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent"
          aria-label="Previous week"
          @click="monday = startOfWeek(monday, -1)"
        >
          <Icon :name="ChevronLeft" :size="18" />
        </button>
        <h2
          ref="heading"
          tabindex="-1"
          class="min-w-0 truncate rounded-lg px-2 font-sans text-[15px]! font-semibold!"
          aria-live="polite"
        >
          {{ title }}
        </h2>
        <button
          type="button"
          class="grid size-8 shrink-0 place-items-center rounded-full hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent"
          aria-label="Next week"
          @click="monday = startOfWeek(monday, 1)"
        >
          <Icon :name="ChevronRight" :size="18" />
        </button>
      </div>
      <button
        type="button"
        class="px-4 text-[13px] hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent @min-[640px]/page:absolute @min-[640px]/page:right-0"
        :class="pill"
        @click="showToday"
      >
        Today
      </button>
    </div>

    <div
      ref="scroller"
      class="min-h-0 flex-1 overflow-auto overscroll-contain px-4 pb-28 [scrollbar-width:thin] [scroll-padding:var(--week-header)_1rem_6rem_4rem]"
      :style="{ '--week-header': `${headerHeight + 8}px` }"
      data-rule-calendar
    >
      <div class="calendar relative min-w-180">
        <div ref="header" class="sticky top-0 z-10 bg-canvas pt-17 pb-2.5">
          <div class="columns text-[13px] text-muted" aria-hidden="true">
            <span class="hour-column text-2xs" :title="zone">{{ offset }}</span>
            <span
              v-for="{ date } in week.days"
              :key="date.getTime()"
              class="flex items-center justify-center gap-1.5"
              :class="{ 'font-semibold text-ink': date.toDateString() === today }"
            >
              {{ weekday.format(date) }}
              <span :class="{ 'rounded-lg bg-primary px-1.75 py-0.5 text-on-primary': date.toDateString() === today }">{{ date.getDate() }}</span>
            </span>
          </div>
          <p v-if="runsTruncated" role="note" class="message text-xs text-muted">
            Some runs of this week may be missing: Cairn keeps the 200 latest of each rule.
          </p>
          <p v-if="upcomingTruncated" role="note" class="message text-xs text-muted">
            More runs are planned this week: only the next 200 of each rule are shown.
          </p>
          <p v-if="error" role="alert" class="message text-[13px] text-danger">
            The runs could not be loaded. {{ error }}
            <button
              type="button"
              data-runs-retry
              class="ml-1 font-semibold underline focus-visible:outline-2 focus-visible:outline-accent"
              @click="emit('retry')"
            >
              Try again
            </button>
          </p>
          <p v-else-if="outdated" role="note" class="message text-[13px] text-muted">
            This installation needs an update to show its runs. Only the next run of each rule is here.
          </p>
          <p v-else-if="empty && !runsTruncated" role="status" class="message text-[13px] text-muted">
            {{ loaded ? 'No run to show and nothing planned this week. An event that led to no action leaves no run.' : 'Loading the week…' }}
          </p>
        </div>

        <div v-if="hasOften" class="columns pb-3">
          <span aria-hidden="true" class="hour-column pt-2 text-2xs text-muted">Often</span>
          <ul
            v-for="day in week.days"
            :key="day.date.getTime()"
            :aria-label="`${fullDay.format(day.date)}, all day`"
            class="grid min-w-0 grid-cols-1 content-start gap-0.75 px-0.75"
          >
            <li v-for="entry in day.often" :key="entry.key">
              <RouterLink
                :to="{ query: { ...route.query, rule: entry.ruleId } }"
                class="entry"
                :data-rule-entry="entry.ruleId"
                :style="tint(entry)"
                :title="byId.get(entry.ruleId)!.name"
              >
                <AgentAvatar :name="agentName(byId.get(entry.ruleId)!.executionAgentId)" :identity="byId.get(entry.ruleId)!.executionAgentId" :size="18" />
                <span class="min-w-0 flex-1 truncate">{{ byId.get(entry.ruleId)!.name }}</span>
                <span class="shrink-0 text-2xs text-muted">×{{ entry.count }}</span>
                <RuleRunMark :state="entry.state" :among="entry" />
              </RouterLink>
            </li>
          </ul>
        </div>

        <div class="columns relative" :style="{ height: `${week.height}px` }">
          <div aria-hidden="true" class="hour-column text-[13px] text-muted tabular-nums">
            <span
              v-for="hour in hours.filter(hour => hour % 2 === 0)"
              :key="hour"
              class="absolute right-2 -translate-y-1/2"
              :style="{ top: `${(hour - week.first) * HOUR_HEIGHT}px` }"
            >{{ hour }}:00</span>
          </div>
          <div aria-hidden="true" class="pointer-events-none absolute inset-y-0 right-0 left-14">
            <span
              v-for="hour in hours.filter(hour => hour % 2 === 0)"
              :key="hour"
              class="absolute inset-x-0 h-px bg-line/70"
              :style="{ top: `${(hour - week.first) * HOUR_HEIGHT}px` }"
            />
          </div>
          <div
            v-for="(day, index) in week.days"
            :key="day.date.getTime()"
            :data-day="index"
            class="relative min-w-0 border-r border-line first-of-type:border-l"
            :class="{ 'bg-soft/55': day.date.toDateString() === today }"
          >
            <ul :aria-label="fullDay.format(day.date)">
              <li
                v-for="entry in day.entries"
                :key="entry.key"
                class="absolute inset-x-0.75"
                :style="{ top: `${entry.top}px`, height: `${ENTRY_HEIGHT}px` }"
              >
                <RouterLink
                  v-if="messages.has(entry.ruleId)"
                  class="entry bg-soft text-accent!"
                  :to="`/chats/${encodeURIComponent(messages.get(entry.ruleId)!.chat.id)}`"
                  :title="`${messages.get(entry.ruleId)!.chat.title}, ${time.format(entry.at)}`"
                >
                  <Icon :name="CalendarClock" :size="16" />
                  <span class="sr-only">{{ messages.get(entry.ruleId)!.chat.paused ? 'Paused message' : 'Scheduled message' }}</span>
                  <span class="min-w-0 flex-1 truncate">{{ messages.get(entry.ruleId)!.chat.title || 'Message' }}</span>
                  <time class="shrink-0 text-2xs tabular-nums">{{ time.format(entry.at) }}</time>
                </RouterLink>
                <RouterLink
                  v-else
                  :to="{ query: { ...route.query, rule: entry.ruleId } }"
                  class="entry"
                  :data-rule-entry="entry.ruleId"
                  :class="{ 'text-muted!': ['done', 'stopped', 'skipped'].includes(entry.state) }"
                  :style="tint(entry)"
                  :title="`${byId.get(entry.ruleId)!.name}, ${time.format(entry.at)}`"
                >
                  <AgentAvatar :name="agentName(byId.get(entry.ruleId)!.executionAgentId)" :identity="byId.get(entry.ruleId)!.executionAgentId" :size="18" />
                  <span class="min-w-0 flex-1 truncate">{{ byId.get(entry.ruleId)!.name }}</span>
                  <time :datetime="new Date(entry.at).toISOString()" :class="entry.shifted ? 'shrink-0 text-2xs text-muted tabular-nums' : 'sr-only'">{{ time.format(entry.at) }}</time>
                  <span v-if="entry.count > 1" class="shrink-0 text-2xs text-muted">×{{ entry.count }}</span>
                  <RuleRunMark :state="entry.state" :among="entry" />
                </RouterLink>
              </li>
            </ul>
            <span
              v-if="day.date.toDateString() === today && nowOffset != null"
              aria-hidden="true"
              class="pointer-events-none absolute inset-x-0 h-0.5 bg-danger before:absolute before:-top-0.75 before:-left-1 before:size-2 before:rounded-full before:bg-danger"
              :style="{ top: `${nowOffset}px` }"
            />
          </div>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.columns { display: grid; grid-template-columns: 56px repeat(7, minmax(0, 1fr)); }
/* The hours stay beside the days when a narrow pane scrolls sideways. */
.hour-column {
  position: sticky;
  left: -1rem;
  z-index: 5;
  background: var(--color-canvas);
  padding-right: 8px;
  text-align: right;
}
.message {
  position: sticky;
  left: 0;
  width: calc(100cqw - 2rem);
  max-width: 100%;
  margin-top: 0.5rem;
  text-align: center;
}
.entry {
  display: flex;
  height: 34px;
  min-width: 0;
  align-items: center;
  gap: 6px;
  border-radius: 11px;
  padding: 0 8px;
  color: var(--color-ink);
  font-size: 12.5px;
  font-weight: 600;
}
.entry:hover { box-shadow: var(--shadow-card), inset 0 0 0 1px var(--color-line); }
.entry:focus-visible { outline: 2px solid var(--color-accent); outline-offset: 1px; }
</style>
