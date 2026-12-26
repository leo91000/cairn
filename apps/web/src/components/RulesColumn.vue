<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import { computed } from 'vue'
import { useRoute } from 'vue-router'
import { state } from '../api'
import { blockTitles, describeTrigger } from '../hook-rules'
import {
  CalendarClock,
  CalendarRange,
  CircleX,
  Search,
  TriangleAlert,
} from '../icons'
import { useListSearch } from '../list-search'
import { plainLinkActivation } from '../navigation-focus'
import { scheduleSentence } from '../rule-agenda'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

// The list beside a rule: the week, then what each rule waits for.
const props = defineProps<{
  chats?: Chat[]
  rules: HookRuleSummary[]
  catalog: HookRuleCatalog | null
  selected?: string
  /** Runs of this week, once known. */
  weekRuns?: string
  /** The calendar shows another week. */
  elsewhere: boolean
  /** Rules whose latest run failed. */
  failed: Set<string>
  loading: boolean
  /** The list could not be read. */
  unavailable: boolean
  agentName: (id: string) => string
}>()
const emit = defineEmits<{ week: [] }>()
const query = defineModel<string>('query', { required: true })
const mine = defineModel<boolean>('mine', { required: true })
const route = useRoute()
const {
  search,
  list,
  move,
  clear,
} = useListSearch(query)

const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
const messages = computed(() => (props.chats ?? [])
  .flatMap(chat => (chat.scheduledTimes ?? []).map(at => ({ chat, at })))
  .sort((a, b) => a.at - b.at))

const own = computed(() => props.rules.filter(rule => rule.creatorAccountId === state.accountId))
// The choice only means something when someone else also has rules here.
const shared = computed(() => mine.value || own.value.length !== props.rules.length)
const shown = computed(() => {
  const words = query.value.trim().toLowerCase()
  return (mine.value ? own.value : props.rules)
    .filter(rule => !words || `${rule.name} ${rule.description}`.toLowerCase().includes(words))
    .sort((a, b) => a.name.localeCompare(b.name))
})
const groups = computed(() => [
  { title: 'On', rules: shown.value.filter(rule => !rule.blocks.length) },
  { title: 'Stopped', rules: shown.value.filter(rule => rule.blocks.length) },
].filter(group => group.rules.length))

const calendar = computed(() => {
  const { rule: _rule, ...rest } = route.query
  return { query: rest }
})

function when(rule: HookRuleSummary) {
  if (rule.trigger.type === 'clock')
    return scheduleSentence(rule.trigger)
  const { source, title } = describeTrigger(rule.trigger, props.catalog)
  return `${source} · ${title}`
}

const row = 'flex scroll-mt-13 items-center gap-3 rounded-[14px] px-2.5 transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent'
</script>

<template>
  <section
    ref="list"
    aria-label="Rule list"
    data-testid="rules"
    class="grid min-h-0 flex-1 grid-cols-1 content-start overflow-y-auto px-3 pt-1 pb-4 [scrollbar-width:thin]"
    @keydown.down="move($event, 1)"
    @keydown.up="move($event, -1)"
  >
    <label class="sticky top-0 z-10 mb-2 flex! h-10 flex-row! items-center gap-2.5! rounded-[13px] border border-line bg-canvas px-3 text-subtle focus-within:border-focus-ring">
      <Icon :name="Search" :size="16" class="shrink-0" />
      <input
        ref="search"
        v-model="query"
        type="search"
        class="min-w-0 flex-1 border-0! bg-transparent! p-0! text-[13px]! shadow-none! outline-none!"
        placeholder="Find a rule"
        aria-label="Find a rule"
        data-responsive-nav="rules-search"
        @keydown.esc="clear"
      >
      <kbd v-if="!query" aria-hidden="true" class="keycap">/</kbd>
    </label>
    <slot />
    <RouterLink
      :to="calendar"
      class="min-h-13 text-sm"
      :class="[row, selected || elsewhere ? 'hover:bg-table-hover' : 'bg-surface shadow-card']"
      :aria-current="selected || elsewhere ? undefined : 'page'"
      @click.capture="plainLinkActivation($event) && emit('week')"
    >
      <span class="grid size-9 shrink-0 place-items-center rounded-[11px] bg-variant text-ink"><Icon :name="CalendarRange" :size="18" /></span>
      <span class="min-w-0 flex-1 truncate font-semibold text-ink">This week</span>
      <span v-if="weekRuns" class="shrink-0 text-[13px] text-muted">{{ weekRuns }}</span>
    </RouterLink>

    <div
      v-if="shared"
      class="mt-3 flex gap-1 px-2.5 text-[13px]"
      role="group"
      aria-label="Whose rules"
    >
      <button
        v-for="option in [{ mine: false, label: 'All', count: rules.length }, { mine: true, label: 'Mine', count: own.length }]"
        :key="option.label"
        type="button"
        class="rounded-lg px-2 py-1 font-semibold focus-visible:outline-2 focus-visible:outline-accent"
        :class="mine === option.mine ? 'bg-variant text-ink' : 'text-muted hover:text-ink'"
        :aria-pressed="mine === option.mine"
        @click="mine = option.mine"
      >
        {{ option.label }} <span class="font-medium text-muted">{{ option.count }}</span>
      </button>
    </div>

    <template v-if="messages.length && !query">
      <h2 class="mt-4 mb-1 px-2.5 font-sans text-[13px]! font-semibold! text-muted">
        Scheduled messages
      </h2>
      <RouterLink
        v-for="({ chat, at }, index) in messages"
        :key="`${chat.id}-${index}`"
        :to="`/chats/${encodeURIComponent(chat.id)}`"
        :class="row"
        class="min-h-14 py-2 hover:bg-table-hover"
      >
        <span class="grid size-9 shrink-0 place-items-center rounded-[11px] bg-soft text-accent"><Icon :name="CalendarClock" :size="18" /></span>
        <span class="min-w-0 flex-1">
          <span class="block truncate text-sm font-semibold">{{ chat.title || chat.agentName }}</span>
          <span class="block truncate text-[13px] text-muted">{{ chat.paused ? 'Paused · ' : '' }}{{ date.format(at) }}</span>
        </span>
      </RouterLink>
    </template>
    <p v-if="!shown.length && (!messages.length || query)" role="status" class="px-2.5 py-4 text-[13px] text-muted">
      {{ loading ? 'Loading the rules…' : unavailable && !rules.length ? 'The rules could not be loaded.' : query ? `No rule matches “${query.trim()}”.` : mine ? 'You have no rules yet.' : 'No rules yet' }}
    </p>
    <template v-for="group in groups" :key="group.title">
      <h2 :id="`rules-${group.title}`" class="mt-4 mb-1 px-2.5 font-sans text-[13px]! font-semibold! text-muted">
        {{ group.title }} <span class="ml-1 font-medium">{{ group.rules.length }}</span>
      </h2>
      <ul :aria-labelledby="`rules-${group.title}`" class="grid grid-cols-1 gap-px">
        <li v-for="rule in group.rules" :key="rule.id">
          <RouterLink
            :to="{ query: { ...route.query, rule: rule.id } }"
            class="min-h-14 py-2"
            :class="[row, selected === rule.id ? 'bg-surface shadow-card' : 'hover:bg-table-hover']"
            :aria-current="selected === rule.id ? 'page' : undefined"
            :aria-label="rule.name"
            :aria-describedby="`rule-${rule.id}`"
            :data-rule-row="rule.id"
            :data-responsive-nav="`rule-${rule.id}`"
          >
            <AgentAvatar
              :name="agentName(rule.executionAgentId)"
              :identity="rule.executionAgentId"
              :size="36"
              :class="{ 'opacity-60': rule.blocks.length }"
            />
            <span class="min-w-0 flex-1 leading-snug">
              <span class="block truncate text-sm font-semibold" :class="rule.blocks.length ? 'text-muted' : 'text-ink'">{{ rule.name }}</span>
              <span :id="`rule-${rule.id}`" class="block text-[13px] text-muted">
                <span v-if="rule.repeatedOverlap" class="block truncate font-semibold text-danger">Repeated overlaps</span>
                <span v-if="rule.blocks.length" class="block truncate" :class="{ 'font-semibold text-danger': rule.blocks[0].kind !== 'disabled' }">{{ blockTitles[rule.blocks[0].kind] }}</span>
                <span v-else class="block truncate">{{ when(rule) }}</span>
                <span v-if="failed.has(rule.id)" class="sr-only">Its latest run failed.</span>
              </span>
            </span>
            <Icon
              v-if="failed.has(rule.id)"
              :name="CircleX"
              :size="18"
              class="shrink-0 text-danger"
            />
            <Icon
              v-else-if="rule.repeatedOverlap"
              :name="TriangleAlert"
              :size="18"
              class="shrink-0 text-danger"
            />
          </RouterLink>
        </li>
      </ul>
    </template>
  </section>
</template>
