<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import { computed, ref, watch } from 'vue'
import { blockTitles, canToggleRule, describeTrigger } from '../hook-rules'
import {
  ChevronLeft,
  ChevronRight,
  CircleAlert,
  CirclePause,
  Clock,
  Globe,
  Repeat,
  Zap,
} from '../icons'
import { agendaWeek, recurrence, ruleAgenda } from '../rule-agenda'
import Icon from './Icon.vue'
import UiSwitch from './UiSwitch.vue'

const props = defineProps<{
  chats?: Chat[]
  rules: HookRuleSummary[]
  catalog: HookRuleCatalog | null
  busy: boolean
}>()
defineEmits<{ select: [rule: HookRuleSummary], toggle: [rule: HookRuleSummary] }>()

const agenda = computed(() => ruleAgenda(props.rules))
const groups = computed(() => [
  { title: 'No next run', rules: agenda.value.undated, icon: Clock },
  { title: 'On event', rules: agenda.value.events, icon: Zap },
  { title: 'Stopped', rules: agenda.value.stopped, icon: CirclePause },
].filter(group => group.rules.length))

const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const month = new Intl.DateTimeFormat('en', { month: 'long', year: 'numeric' })
const weekday = new Intl.DateTimeFormat('en', { weekday: 'short' })
const dayLabel = new Intl.DateTimeFormat('en', { dateStyle: 'full' })

interface Slot {
  key: string
  rule?: HookRuleSummary
  chat?: Chat
  date: Date
}

const upcoming = computed(() => {
  const slots: Slot[] = agenda.value.upcoming.map(({ rule, date }) => ({ rule, date, key: rule.id }))
  for (const chat of props.chats ?? []) {
    chat.scheduledTimes?.forEach((at, index) => slots.push({ chat, date: new Date(at), key: `chat-${chat.id}-${index}` }))
  }

  return slots.sort((a, b) => a.date.getTime() - b.date.getTime())
})
const dates = computed(() => new Set(upcoming.value.map(item => item.date.toDateString())))
const weekStart = ref<Date>()
const selectedDay = ref<string>()
const week = computed(() => agendaWeek(weekStart.value ?? upcoming.value[0]?.date ?? new Date()))
const visible = computed(() => {
  if (selectedDay.value)
    return upcoming.value.filter(item => item.date.toDateString() === selectedDay.value)
  if (weekStart.value) {
    const days = new Set(week.value.map(day => day.toDateString()))
    return upcoming.value.filter(item => days.has(item.date.toDateString()))
  }

  return upcoming.value
})

function resetDates() {
  weekStart.value = undefined
  selectedDay.value = undefined
}

function moveWeek(offset: number) {
  weekStart.value = agendaWeek(week.value[0], offset)[0]
  selectedDay.value = undefined
}

watch(dates, (value) => {
  if (!value.size || (selectedDay.value && !value.has(selectedDay.value)))
    resetDates()
})

function triggerLabel(rule: HookRuleSummary) {
  const { source, title } = describeTrigger(rule.trigger, props.catalog)
  return `${source} · ${title}`
}
</script>

<template>
  <div class="agenda">
    <section v-if="upcoming.length" class="min-w-0" aria-label="Upcoming">
      <div class="rounded-[20px] bg-soft p-3 text-accent">
        <div class="flex items-center pl-2">
          <span class="flex-1 text-lg font-bold" aria-live="polite">{{ month.formatRange(week[0], week[6]) }}</span>
          <button v-if="weekStart || selectedDay" class="min-h-11 px-2 text-sm font-semibold underline" @click="resetDates">
            All dates
          </button>
          <button
            v-for="direction in [-1, 1]"
            :key="direction"
            class="grid size-11 shrink-0 place-items-center rounded-full hover:bg-surface"
            :aria-label="direction < 0 ? 'Previous week' : 'Next week'"
            @click="moveWeek(direction)"
          >
            <Icon :name="direction < 0 ? ChevronLeft : ChevronRight" />
          </button>
        </div>
        <div class="grid grid-cols-7 gap-1">
          <button
            v-for="day in week"
            :key="day.toDateString()"
            class="day"
            :aria-label="dayLabel.format(day)"
            :disabled="!dates.has(day.toDateString())"
            :aria-pressed="selectedDay === day.toDateString()"
            @click="selectedDay = selectedDay === day.toDateString() ? undefined : day.toDateString()"
          >
            <span class="text-xs">{{ weekday.format(day) }}</span>
            <b class="text-xl tabular-nums">{{ day.getDate() }}</b>
          </button>
        </div>
      </div>
      <h2 class="heading mt-5!">
        Upcoming <span>{{ visible.length }}</span>
        <small class="ml-auto flex items-center gap-1.5 text-sm font-medium text-muted"><Icon :name="Globe" :size="14" />{{ zone }}</small>
      </h2>
      <p v-if="!visible.length" class="p-3 text-muted" role="status">
        No next runs this week.
      </p>
      <div v-for="{ rule, chat, date, key } in visible" :key="key" class="slot flex items-center gap-3">
        <div class="w-10 shrink-0 text-center">
          <span class="block text-xs text-muted">{{ weekday.format(date) }}</span>
          <b class="text-xl">{{ date.getDate() }}</b>
          <span class="block text-xs text-muted">{{ date.toLocaleString('en', { month: 'short' }) }}</span>
        </div>
        <div class="axis" />
        <RouterLink
          v-if="chat"
          class="entry my-1.5 min-w-0 flex-1 rounded-[16px] border border-line bg-surface"
          :to="`/chats/${encodeURIComponent(chat.slug || chat.id)}`"
        >
          <span class="min-w-0 flex-1">
            <b>{{ chat.title || chat.agentName }}</b>
            <span class="meta"><Icon :name="Clock" :size="15" />{{ chat.paused ? 'Paused message' : 'Scheduled message' }}</span>
          </span>
          <time :datetime="date.toISOString()" class="font-bold text-accent tabular-nums">{{ time.format(date) }}</time>
        </RouterLink>
        <button
          v-else-if="rule"
          class="entry my-1.5 min-w-0 flex-1 rounded-[16px] border border-line bg-surface"
          :data-responsive-nav="`rule-${rule.id}`"
          :aria-label="`Open ${rule.name}`"
          :data-rule-row="rule.id"
          :aria-describedby="rule.repeatedOverlap ? `overlap-${rule.id} when-${rule.id}` : `when-${rule.id}`"
          @click="$emit('select', rule)"
        >
          <span class="min-w-0 flex-1">
            <b>{{ rule.name }}</b>
            <span v-if="rule.repeatedOverlap" :id="`overlap-${rule.id}`" class="block text-xs font-semibold text-danger">Repeated overlaps</span>
            <span v-if="rule.trigger.type === 'clock'" :id="`when-${rule.id}`" class="meta">
              <Icon :name="rule.trigger.cron ? Repeat : Clock" :size="15" />
              {{ recurrence(rule.trigger.cron) }}
              <span v-if="rule.trigger.cron && rule.trigger.timezone !== zone">({{ rule.trigger.timezone }})</span>
              <span class="sr-only">{{ dayLabel.format(date) }} {{ time.format(date) }} {{ zone }}</span>
            </span>
          </span>
          <time :datetime="date.toISOString()" class="font-bold text-accent tabular-nums">{{ time.format(date) }}</time>
        </button>
      </div>
    </section>
    <div v-if="groups.length" class="min-w-0 space-y-6">
      <section v-for="group in groups" :key="group.title" :aria-label="group.title">
        <h2 class="heading">
          {{ group.title }} <span>{{ group.rules.length }}</span>
        </h2>
        <div class="divide-y divide-line overflow-hidden rounded-[19px] border border-line bg-surface">
          <div v-for="rule in group.rules" :key="rule.id" class="flex items-center pr-3">
            <button
              class="entry min-w-0 flex-1"
              :aria-label="`Open ${rule.name}`"
              :aria-describedby="rule.repeatedOverlap ? `overlap-${rule.id} state-${rule.id}` : `state-${rule.id}`"
              :data-rule-row="rule.id"
              :data-responsive-nav="`rule-${rule.id}`"
              @click="$emit('select', rule)"
            >
              <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-accent/10 text-accent">
                <Icon :name="rule.blocks.length && rule.blocks[0].kind !== 'disabled' ? CircleAlert : group.icon" />
              </span>
              <span class="min-w-0">
                <b>{{ rule.name }}</b>
                <span v-if="rule.repeatedOverlap" :id="`overlap-${rule.id}`" class="block text-xs font-semibold text-danger">Repeated overlaps</span>
                <span :id="`state-${rule.id}`" class="meta">
                  <span v-if="rule.blocks.length" :class="{ 'font-semibold text-danger': rule.blocks[0].kind !== 'disabled' }">{{ blockTitles[rule.blocks[0].kind] }}</span>
                  <template v-else>
                    <span>Active</span> · {{ rule.trigger.type === 'clock' ? recurrence(rule.trigger.cron) : triggerLabel(rule) }}
                  </template>
                </span>
              </span>
            </button>
            <UiSwitch
              v-if="canToggleRule(rule)"
              :label="`Enable ${rule.name}`"
              :model-value="!rule.blocks.length"
              :disabled="busy"
              @update:model-value="$emit('toggle', rule)"
            />
            <Icon v-else :name="ChevronRight" class="pointer-events-none text-muted" />
          </div>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.agenda { display: grid; gap: 24px; align-items: start; grid-template-columns: minmax(0, 1fr); }
.day { display: grid; justify-items: center; gap: 3px; border-radius: 13px; padding: 8px 0; background: var(--color-surface); }
.day::after { content: ''; width: 5px; height: 5px; border-radius: 50%; background: currentColor; }
.day:disabled { background: transparent; opacity: 1; }
.day:disabled::after { visibility: hidden; }
.day[aria-pressed=true] { background: var(--color-accent); color: var(--color-on-brand); }
.heading { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 0 0 10px; font-size: 17px; font-weight: 700; }
.heading > span { padding: 2px 6px; border-radius: 7px; color: var(--color-muted); background: var(--color-hover); font-size: 12px; }
.axis { width: 1px; align-self: stretch; background: var(--color-line); display: grid; place-content: center; }
.axis::after { content: ''; width: 8px; height: 8px; border-radius: 50%; background: var(--color-accent); outline: 4px solid var(--color-canvas); }
.entry { display: flex; align-items: center; gap: 12px; padding: 14px; text-align: left; overflow-wrap: anywhere; }
.entry b { display: block; font-size: 15px; font-weight: 650; }
.entry:hover { background: var(--color-hover); }
.entry:focus-visible { outline: 2px solid var(--color-accent); outline-offset: -2px; }
.meta { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; color: var(--color-muted); font-size: 13px; margin-top: 4px; }
@media (width < 400px) {
  .slot { gap: 8px; }
  .entry { padding: 12px 9px; gap: 8px; }
}
</style>
