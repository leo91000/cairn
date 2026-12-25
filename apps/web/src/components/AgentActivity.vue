<script setup lang="ts">
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { SectionId } from '../agent-access'
import type { IconName } from '../icons'
import type { FilItem } from '../signal'
import {
  computed,
  inject,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  useId,
} from 'vue'
import { useRouter } from 'vue-router'
import { getHookRuleCatalog } from '../../../../packages/contracts/generated/getHookRuleCatalog'
import { listHookRules } from '../../../../packages/contracts/generated/listHookRules'
import { setHookRuleEnabled } from '../../../../packages/contracts/generated/setHookRuleEnabled'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import { chatListKnown } from '../chat-list'
import { waitUntil } from '../chat-wait'
import { filFilter, filSearchFocused, filSearchOpen } from '../fil-view'
import { blockTitles, canToggleRule, describeTrigger } from '../hook-rules'
import {
  Circle,
  CircleAlert,
  CircleCheck,
  CirclePause,
  Clock,
} from '../icons'
import { rulePreview } from '../page-previews'
import { recurrence } from '../rule-agenda'
import { agentActivity, shortAge } from '../signal'
import { workspaceFilKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'
import UiSwitch from './UiSwitch.vue'

// What one agent is doing, what it did, the rules that start it and what it works with.
const props = defineProps<{
  agentId: string
  name: string
  glance: {
    section: SectionId
    icon: IconName
    iconClass?: string
    text: string
    label: string
  }[]
}>()
const emit = defineEmits<{ open: [section: SectionId] }>()
const shell = inject(workspaceFilKey)!
const router = useRouter()
const id = useId()
const activity = computed(() => agentActivity(shell.fil.value, props.agentId))
const SHOWN = 6
const recent = computed(() => activity.value.recent.slice(0, SHOWN))

const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const day = new Intl.DateTimeFormat('en', { weekday: 'short' })
const date = new Intl.DateTimeFormat('en', { day: 'numeric', month: 'short' })

function moment(at: number) {
  const target = new Date(at)
  if (target.toDateString() === new Date(shell.now.value).toDateString())
    return time.format(target)
  return `${at - shell.now.value < 6 * 86_400_000 ? day.format(target) : date.format(target)} ${time.format(target)}`
}

const tones: Partial<Record<FilItem['kind'], string>> = {
  question: 'text-answer',
  failed: 'text-danger',
  reconnect: 'text-warning',
  review: 'text-warning',
}
const detail = (item: FilItem) => [item.subtitle, item.project].filter(Boolean).join(' · ')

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

/** The Fil already lists every conversation: it opens filtered on this agent. */
async function showAll() {
  const before = [filFilter.value, filSearchOpen.value] as const
  filFilter.value = props.name
  filSearchOpen.value = true
  filSearchFocused.value = true
  // Unsaved changes can keep the person here: the Fil stays as it was.
  if (await router.push('/')) {
    [filFilter.value, filSearchOpen.value] = before
    filSearchFocused.value = false
  }
}

const rules = shallowRef<HookRuleSummary[]>([])
const catalog = shallowRef<HookRuleCatalog | null>(null)
const rulesError = ref('')
const rulesLoaded = ref(false)
let disposed = false
onBeforeUnmount(() => disposed = true)

async function loadRules() {
  rulesError.value = ''
  rulesLoaded.value = false
  try {
    const { rules: found } = await listHookRules(api, { agentId: props.agentId })
    // Only a plugin names its own events.
    const names = found.some(rule => rule.trigger.type === 'plugin') ? await getHookRuleCatalog(api, {}).catch(() => null) : null
    if (disposed)
      return
    catalog.value = names
    // The rules on screen keep their place when one is switched off, so it can be switched back.
    const places = new Map(rules.value.map((rule, index) => [rule.id, index]))
    rules.value = found.toSorted((a, b) => (places.get(a.id) ?? places.size) - (places.get(b.id) ?? places.size)
      || Number(!!a.blocks.length) - Number(!!b.blocks.length) || a.name.localeCompare(b.name))
  }
  catch (error) {
    if (!disposed)
      rulesError.value = (error as Error).message || 'Rules could not be loaded.'
  }
  finally {
    rulesLoaded.value = true
  }
}

onMounted(loadRules)

function ruleState(rule: HookRuleSummary) {
  if (rule.blocks.length)
    return blockTitles[rule.blocks[0]!.kind]
  if (rule.trigger.type !== 'clock')
    return describeTrigger(rule.trigger, catalog.value).title
  return [recurrence(rule.trigger.cron), rule.nextRun ? `next ${moment(rule.nextRun)}` : ''].filter(Boolean).join(' · ')
}

const toggling = ref<string>()

async function toggle(rule: HookRuleSummary) {
  if (toggling.value)
    return

  const enabled = !!rule.blocks.length
  toggling.value = rule.id
  try {
    await setHookRuleEnabled(api, { ruleId: rule.id, enabled })
    analytics.track('rule_toggled', { enabled })
    rulePreview.clear()
    await loadRules()
    notify(enabled ? 'Rule enabled' : 'Rule disabled')
  }
  catch (error) {
    notify((error as Error).message)
  }
  finally {
    toggling.value = undefined
  }
}
</script>

<template>
  <div class="grid min-w-0 grid-cols-[minmax(0,1fr)_288px] gap-x-11 gap-y-8 @max-[760px]:grid-cols-1">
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
          {{ chatListKnown ? `Nothing in progress. Give ${name} a task below.` : 'Reading its conversations…' }}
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
            @click="showAll"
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
                <span class="block truncate text-xs text-muted">{{ [mark(item).label, item.project].filter(Boolean).join(' · ') }}<template v-if="item.unread"> · <span class="font-semibold text-accent">Not read yet</span></template></span>
              </span>
              <span class="shrink-0 text-xs text-muted tabular-nums">{{ shortAge(item.at, shell.now.value) }}</span>
            </RouterLink>
          </li>
        </ul>
      </section>
    </div>

    <div class="grid min-w-0 grid-cols-1 content-start gap-8">
      <section :aria-labelledby="`${id}-rules`">
        <div class="flex items-center gap-3">
          <h2 :id="`${id}-rules`" class="flex-1 text-base! font-bold!">
            Rules it follows
          </h2>
          <RouterLink
            v-if="rules.length"
            :to="{ path: '/rules', query: { agent: agentId } }"
            class="inline-flex min-h-9 items-center rounded-lg px-2.5 text-[13px] font-semibold text-muted hover:bg-hover hover:text-ink phone:min-h-11"
          >
            All<span class="sr-only"> rules of {{ name }}</span>
          </RouterLink>
        </div>
        <UiAlert v-if="rulesError" class="my-2">
          {{ rulesError }}
          <button type="button" class="font-semibold underline" @click="loadRules">
            Try again
          </button>
        </UiAlert>
        <ul v-else-if="rules.length" class="divide-y divide-line">
          <li v-for="rule in rules.slice(0, SHOWN)" :key="rule.id" class="flex min-h-14 items-center gap-3 py-2">
            <RouterLink :to="{ path: '/rules', query: { rule: rule.id } }" class="min-w-0 flex-1 rounded-lg hover:text-accent">
              <span class="block truncate text-[13px] font-semibold">{{ rule.name }}</span>
              <span class="block truncate text-xs text-muted">{{ ruleState(rule) }}</span>
            </RouterLink>
            <UiSwitch
              v-if="canToggleRule(rule)"
              :label="`Enable ${rule.name}`"
              :model-value="!rule.blocks.length"
              :disabled="!!toggling"
              @update:model-value="toggle(rule)"
            />
          </li>
        </ul>
        <p v-else-if="rulesLoaded" class="mt-1 text-[13px] leading-relaxed text-muted">
          Nothing starts it on its own.
          <RouterLink :to="{ path: '/rules/new', query: { agent: agentId } }" class="font-semibold text-accent hover:underline">
            Add a rule
          </RouterLink>
        </p>
      </section>

      <section :aria-labelledby="`${id}-glance`">
        <h2 :id="`${id}-glance`" class="mb-1 text-base! font-bold!">
          At a glance
        </h2>
        <ul class="-mx-2.5 grid grid-cols-1">
          <li v-for="item in glance" :key="item.section">
            <button
              type="button"
              class="flex min-h-9 w-full min-w-0 items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-hover focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent phone:min-h-11"
              @click="emit('open', item.section)"
            >
              <Icon
                :name="item.icon"
                :size="16"
                class="shrink-0"
                :class="item.iconClass ?? 'text-muted'"
              />
              <span class="sr-only">{{ item.label }}: </span><span class="min-w-0 truncate" :title="item.text">{{ item.text }}</span>
            </button>
          </li>
        </ul>
      </section>
    </div>
  </div>
</template>
