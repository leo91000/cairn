<script setup lang="ts">
import type { HookRule } from '../../../../packages/contracts/generated/typescript/HookRule'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { HookRuleVersion } from '../../../../packages/contracts/generated/typescript/HookRuleVersion'
import type { RuleDetailFocus, RuleTab } from '../rule-detail-focus'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  useId,
  useTemplateRef,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { getHookRule } from '../../../../packages/contracts/generated/getHookRule'
import { getHookRuleCatalog } from '../../../../packages/contracts/generated/getHookRuleCatalog'
import { listHookRules } from '../../../../packages/contracts/generated/listHookRules'
import { listHookRuleVersions } from '../../../../packages/contracts/generated/listHookRuleVersions'
import { setHookRuleEnabled } from '../../../../packages/contracts/generated/setHookRuleEnabled'
import { analytics } from '../analytics'
import { api, notify, state } from '../api'
import { chatList } from '../chat-list'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import RuleAgenda from '../components/RuleAgenda.vue'
import RuleCalendar from '../components/RuleCalendar.vue'
import RuleDescribe from '../components/RuleDescribe.vue'
import RuleDetail from '../components/RuleDetail.vue'
import RulesColumn from '../components/RulesColumn.vue'
import RulesNotices from '../components/RulesNotices.vue'
import ScheduleAgent from '../components/ScheduleAgent.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import { CalendarClock, Plus, Search } from '../icons'
import { focusAndReveal, restoreUnclaimedFocus } from '../navigation-focus'
import { pageSession, rulePreview } from '../page-previews'
import { nextDay, startOfWeek } from '../rule-calendar'
import { captureRuleDetailFocus, findRuleDetailFocus } from '../rule-detail-focus'
import { useRuleRuns } from '../rule-runs'
import { phoneLayoutKey } from '../settings-paths'

// Wide windows list the rules beside the page, which shows their week or the chosen one.
// Phones show the list alone and open a rule in a sheet.
const route = useRoute()
const router = useRouter()
const rules = ref<HookRuleSummary[]>([])
const catalog = ref<HookRuleCatalog | null>(null)
// Preserve literal JSON keys in saved snapshots and version history.
const shownRule = shallowRef<HookRule | null>(null)
const loading = ref(true)
const error = ref('')
const shownError = ref('')
const listConfirmed = ref(false)
const catalogError = ref('')
const catalogLoading = ref(false)
const query = ref('')
const filter = ref<'all' | 'mine' | 'blocked'>('all')
// The shell and this page change layout together, so that focus finds its place in both.
const phone = inject(phoneLayoutKey, ref(false))
const wide = ref(!phone.value)
const tab = ref<RuleTab>('overview')
const versions = shallowRef<HookRuleVersion[] | null>(null)
const versionsError = ref('')
const versionCursor = ref<string | null>(null)
const loadingVersions = ref(false)
let versionRequest = 0
const expandedVersions = ref<number[]>([])
const deleting = ref(false)
const ruleList = useTemplateRef<HTMLElement>('ruleList')
const rulesHeading = useTemplateRef<HTMLHeadingElement>('rulesHeading')
const inlineDetail = useTemplateRef<HTMLElement>('inlineDetail')
const sheetDetail = useTemplateRef<HTMLElement>('sheetDetail')
const detail = useTemplateRef<HTMLElement>('detail')
const sheetDetailId = useId()
const sheetTarget = `#${CSS.escape(sheetDetailId)}`
let sheetFocus: RuleDetailFocus | undefined
let sheetRuleId: string | undefined
let leftRuleId: string | undefined
let detailScrollTop = 0
let timer: ReturnType<typeof setInterval>
let disposed = false
let listRequest = 0
let detailRequest = 0
let pendingList: number | undefined
let pendingDetail: number | undefined

const listInput = computed(() => ({
  ...(typeof route.query.agent === 'string' ? { agentId: route.query.agent } : {}),
  ...(typeof route.query.instance === 'string' ? { instanceId: route.query.instance } : {}),
}))
const datedChats = computed(() => filter.value === 'all' && (wide.value || !query.value) && !listInput.value.instanceId
  ? chatList.value.filter(chat => chat.scheduledTimes?.length && (!listInput.value.agentId || chat.agentId === listInput.value.agentId))
  : [])
const listScope = computed(() => JSON.stringify([pageSession.value, listInput.value]))
const filters = computed(() => [
  { value: 'all' as const, label: 'All', count: rules.value.length },
  { value: 'mine' as const, label: 'Mine', count: rules.value.filter(rule => rule.creatorAccountId === state.accountId).length },
  { value: 'blocked' as const, label: 'Stopped', count: rules.value.filter(rule => rule.blocks.length).length },
])
const visible = computed(() => rules.value.filter(rule =>
  (filter.value === 'all' || (filter.value === 'mine' ? rule.creatorAccountId === state.accountId : rule.blocks.length > 0))
  && `${rule.name} ${rule.description}`.toLowerCase().includes(query.value.trim().toLowerCase())))
const creatorNames = ref<Record<string, string>>({})
const creatorName = (account: string) => account === state.accountId ? 'you' : creatorNames.value[account] ?? 'another person'
const newRuleLocation = computed(() => ({ path: '/rules/new', query: { ...(typeof route.query.agent === 'string' ? { agent: route.query.agent } : {}), ...(typeof route.query.instance === 'string' ? { instance: route.query.instance } : {}) } }))

const agentName = (id: string) => state.agents.find(agent => agent.id === id)?.name ?? catalog.value?.agents.find(agent => agent.agentId === id)?.name ?? 'Agent'

const notices = computed(() => ({
  catalogError: catalogError.value,
  catalogLoading: catalogLoading.value,
  agent: typeof route.query.agent === 'string' ? agentName(route.query.agent) : undefined,
  plugin: typeof route.query.instance === 'string'
    ? catalog.value?.hooks.find(entry => entry.trigger.type === 'plugin' && entry.trigger.instanceId === route.query.instance)?.instanceName ?? 'selected instance'
    : undefined,
}))
const noRules = 'Write a JavaScript rule to call a tool or start an agent when an event arrives.'

function clearScope() {
  const { agent: _agent, instance: _instance, ...query } = route.query
  void router.replace({ query })
}

function schedule(open: boolean, ruleId?: string) {
  const { schedule: _schedule, ...query } = route.query
  void router.replace({ query: { ...query, ...(open ? { schedule: '1' } : {}), ...(ruleId ? { rule: ruleId } : {}) } })
}

async function scheduled(rule: HookRule) {
  analytics.track('rule_created', { is_schedule: true, from_template: false })
  schedule(false, rule.id)
  await changed(rule)
}

const chosenId = computed(() => typeof route.query.rule === 'string' ? route.query.rule : undefined)
// Let an open confirmation keep the top layer when a sheet would open below it.
const sheetOpen = computed<boolean>(previous => !wide.value && !!shownRule.value && shownRule.value.id === chosenId.value && (!deleting.value || previous === true))
const detailScroller = () => wide.value ? inlineDetail.value : sheetDetail.value?.parentElement

async function onWide() {
  const next = !phone.value
  if (next === wide.value)
    return

  const ruleId = shownRule.value?.id
  const focus = captureRuleDetailFocus(detail.value, document.activeElement, ruleId)
  const previousScroller = detailScroller()
  if (previousScroller?.getClientRects().length)
    detailScrollTop = previousScroller.scrollTop
  sheetFocus = next ? undefined : focus
  if (!next && !sheetFocus && deleting.value) {
    const opener = detail.value?.querySelector('[data-rule-more] button') ?? null
    sheetFocus = captureRuleDetailFocus(detail.value, opener, ruleId)
  }

  wide.value = next

  await nextTick()
  if (wide.value !== next || shownRule.value?.id !== ruleId)
    return

  const scroller = detailScroller()
  if (scroller)
    scroller.scrollTop = detailScrollTop
  focusAndReveal(findRuleDetailFocus(detail.value, focus, ruleId))
}

// Before the shell redraws: the focused control is still where the reader left it.
watch(phone, onWide, { flush: 'sync' })

function initialSheetFocus() {
  const focus = sheetFocus
  sheetFocus = undefined
  sheetRuleId = shownRule.value?.id
  return findRuleDetailFocus(detail.value, focus, sheetRuleId)
}

function sheetReturnFocus() {
  // The resize handler moves focus back into the page when it reappears.
  if (wide.value || disposed)
    return false as const

  const rows = ruleList.value
  const opener = sheetRuleId && rows?.querySelector<HTMLButtonElement>(`[data-rule-row="${CSS.escape(sheetRuleId)}"]`)
  return opener || rows?.querySelector<HTMLButtonElement>('[data-rule-row]') || rulesHeading.value || undefined
}

async function load() {
  const request = ++listRequest
  pendingList = request
  const scope = listScope.value
  const current = () => !disposed && request === listRequest && scope === listScope.value
  try {
    const output = await listHookRules(api, listInput.value)
    if (!current())
      return
    rulePreview.save(output.rules, scope)
    rules.value = output.rules
    listConfirmed.value = true
    error.value = ''
  }
  catch (e) {
    if (current())
      error.value = (e as Error).message
  }
  finally {
    if (current()) {
      pendingList = undefined
      loading.value = false
    }
  }
}

async function loadShown() {
  const request = ++detailRequest
  const scope = listScope.value
  const id = chosenId.value
  const current = () => !disposed && request === detailRequest && scope === listScope.value && chosenId.value === id
  if (!id) {
    shownRule.value = null
    return
  }

  pendingDetail = request
  try {
    const rule = await getHookRule(api, { ruleId: id })
    if (!current())
      return
    shownRule.value = rule
    shownError.value = ''
  }
  catch (e) {
    if (current())
      shownError.value = (e as Error).message
  }
  finally {
    if (current())
      pendingDetail = undefined
  }
}

const mine = computed({
  get: () => filter.value === 'mine',
  set: (own) => {
    filter.value = own ? 'mine' : 'all'
  },
})

// The calendar follows the choice of whose rules, not the words that look one up in the list.
const calendarRules = computed(() => mine.value ? rules.value.filter(rule => rule.creatorAccountId === state.accountId) : rules.value)
const calendarIds = computed(() => new Set(calendarRules.value.map(rule => rule.id)))
const concerns = (ids: string[] = []) => ids.some(id => calendarIds.value.has(id))
const now = ref(Date.now())
const thisWeek = computed(() => startOfWeek(new Date(now.value)).getTime())
const monday = ref(new Date(thisWeek.value))
const currentWeek = computed(() => monday.value.getTime() === thisWeek.value)

// Each week is read alone, so that what the answer misses is missing from that week.
function weekFrom(from: Date) {
  return wide.value && rules.value.length
    ? { from: from.getTime(), to: nextDay(from, 7).getTime() }
    : undefined
}

const recent = useRuleRuns(() => weekFrom(new Date(thisWeek.value)))
const other = useRuleRuns(() => currentWeek.value ? undefined : weekFrom(monday.value))
const week = computed(() => currentWeek.value ? recent : other)
const weekRuns = computed(() => week.value.runs.value)
// Without the runs, the list still knows when each rule runs next.
const upcoming = computed(() => weekRuns.value?.upcoming
  ?? rules.value.filter(rule => !rule.blocks.length && rule.nextRun != null).map(rule => ({ ruleId: rule.id, at: rule.nextRun! })))
const weekCount = computed(() => {
  const output = recent.runs.value
  if (!output)
    return undefined
  const count = output.runs.filter(run => !run.skipped && calendarIds.value.has(run.ruleId)).length
  return `${count}${concerns(output.runsTruncated) ? '+' : ''} ${count === 1 ? 'run' : 'runs'}`
})
const failed = computed(() => new Set(recent.runs.value?.latest.filter(run => run.status === 'failed').map(run => run.ruleId)))

function loadRuns() {
  void recent.load()
  if (!currentWeek.value)
    void other.load()
}

// A page left open over a Sunday night moves on with the week it was showing.
watch(thisWeek, (next, previous) => {
  if (monday.value.getTime() === previous)
    monday.value = new Date(next)
})

function select(rule: HookRuleSummary) {
  void router.replace({ query: { ...route.query, rule: rule.id } })
}

function closeSheet() {
  if (!chosenId.value)
    return

  const { rule: _rule, ...rest } = route.query
  void router.replace({ query: rest })
}

const toggling = ref(false)

async function toggle(rule: HookRuleSummary) {
  if (!listConfirmed.value || toggling.value)
    return
  const scope = listScope.value
  const enabled = !!rule.blocks.length
  toggling.value = true
  try {
    const saved = await setHookRuleEnabled(api, { ruleId: rule.id, enabled })
    analytics.track('rule_toggled', { enabled })
    if (!disposed && scope === listScope.value) {
      await changed(saved)
      notify(enabled ? 'Rule enabled' : 'Rule disabled')
    }
  }
  catch (e) {
    if (!disposed && scope === listScope.value)
      notify((e as Error).message)
  }
  finally {
    toggling.value = false
  }
}

async function changed(rule: HookRule | null) {
  rulePreview.clear()
  // Responses started before a confirmed mutation must never restore its old state.
  listRequest++
  detailRequest++
  if (!rule) {
    rules.value = rules.value.filter(entry => entry.id !== chosenId.value)
    shownRule.value = null
    closeSheet()
  }
  else {
    if (chosenId.value === rule.id) {
      shownRule.value = rule
      shownError.value = ''
    }

    rules.value = rules.value.map(entry => entry.id === rule.id
      ? {
          ...entry,
          revision: rule.revision,
          version: rule.version,
          blocks: rule.blocks,
          repeatedOverlap: rule.repeatedOverlap,
          allowed: rule.allowed,
          updatedAt: rule.updatedAt,
          nextRun: rule.nextRun,
        }
      : entry)
  }

  loadRuns()
  await load()
}

watch(listScope, () => {
  listRequest++
  detailRequest++
  // Cached permissions and enabled states can have changed in another tab.
  listConfirmed.value = false
  const preview = rulePreview.read(listScope.value)
  rules.value = preview ?? []
  shownRule.value = null
  error.value = ''
  loading.value = !preview
  if (state.authenticated && !state.signingOut)
    void load()
}, { immediate: true, flush: 'sync' })

watch([chosenId, listScope], () => {
  tab.value = 'overview'
  expandedVersions.value = []
  deleting.value = false
  detailScrollTop = 0
  sheetFocus = undefined
  shownRule.value = null
  shownError.value = ''
  void loadShown()
}, { immediate: true })

// The entry that opened a rule is gone with the calendar, and the rule with it on the way back.
watch(chosenId, async (id, previous) => {
  if (!wide.value)
    return
  leftRuleId = id ? undefined : previous
  await nextTick()
  if (chosenId.value !== id || !wide.value)
    return
  inlineDetail.value?.scrollTo({ top: 0 })
  if (!id)
    restoreUnclaimedFocus(document, document.querySelector<HTMLElement>(`[data-rule-calendar] [data-rule-entry="${CSS.escape(leftRuleId ?? '')}"]`) ?? rulesHeading.value)
})
watch(shownRule, async (rule, previous) => {
  if (!rule || previous?.id === rule.id || !wide.value)
    return
  await nextTick()
  restoreUnclaimedFocus(document, detail.value?.querySelector<HTMLElement>('h2'))
})

watch([chosenId, tab, listScope], ([id, section], _previous, onCleanup) => {
  versions.value = null
  versionCursor.value = null
  versionsError.value = ''
  loadingVersions.value = false
  if (!id || section !== 'versions')
    return

  onCleanup(() => {
    versionRequest++
  })
  void loadVersions()
})

async function loadVersions() {
  const id = chosenId.value
  if (!id || loadingVersions.value)
    return

  const request = ++versionRequest
  loadingVersions.value = true
  versionsError.value = ''
  try {
    const output = await listHookRuleVersions(api, { ruleId: id, cursor: versionCursor.value })
    if (request !== versionRequest)
      return
    versions.value = [...(versions.value ?? []), ...output.versions]
    versionCursor.value = output.nextCursor ?? null
  }
  catch (e) {
    if (request === versionRequest)
      versionsError.value = (e as Error).message
  }
  finally {
    if (request === versionRequest)
      loadingVersions.value = false
  }
}

async function loadCatalog() {
  catalogLoading.value = true
  catalogError.value = ''
  try {
    const value = await getHookRuleCatalog(api, {})
    if (!disposed)
      catalog.value = value
  }
  catch (e) {
    if (!disposed)
      catalogError.value = (e as Error).message || 'The rule catalog could not be loaded.'
  }
  finally {
    if (!disposed)
      catalogLoading.value = false
  }
}

onMounted(() => {
  const accountScope = `${state.installationId}:${state.accountId}`
  if (state.installationRole === 'owner') {
    void fetch(`/api/installations/${encodeURIComponent(state.installationId)}/sharing`, { headers: { 'X-CSRF-Token': state.csrf } })
      .then(async response => response.ok ? response.json() : null)
      .then((sharing) => {
        if (!disposed && state.installationRole === 'owner' && accountScope === `${state.installationId}:${state.accountId}` && sharing)
          creatorNames.value = Object.fromEntries((sharing.members ?? []).map((member: { id: string, email: string }) => [member.id, member.email]))
      })
      .catch(() => {})
  }

  void loadCatalog()
  let turn = 0
  timer = setInterval(() => {
    if (document.hidden)
      return
    now.value = Date.now()
    if (pendingList !== listRequest)
      void load()
    if (chosenId.value && pendingDetail !== detailRequest)
      void loadShown()
    // The runs weigh more than the list, and change less often.
    if (++turn % 3 === 0)
      loadRuns()
  }, 10000)
})
onBeforeUnmount(() => {
  disposed = true
  clearInterval(timer)
})

const listAction = 'grid size-8.5 place-items-center rounded-[11px] text-muted hover:bg-table-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50'
</script>

<template>
  <ScheduleAgent
    v-if="route.query.schedule === '1' && catalog?.agents.length"
    :catalog="catalog"
    :preferred-agent="typeof route.query.agent === 'string' ? route.query.agent : undefined"
    @close="schedule(false)"
    @created="scheduled"
  />
  <Modal
    :open="sheetOpen"
    :title="shownRule?.definition.name ?? 'Selected rule'"
    :initial-focus="initialSheetFocus"
    :return-focus="sheetReturnFocus"
    sheet
    headless
    @close="closeSheet"
  >
    <div :id="sheetDetailId" ref="sheetDetail" />
  </Modal>
  <template v-if="wide">
    <Teleport defer to="#rules-list-actions">
      <button
        v-if="!route.query.instance"
        type="button"
        :class="listAction"
        aria-label="Schedule an agent"
        title="Schedule an agent"
        :disabled="!catalog?.agents.length"
        @click="schedule(true)"
      >
        <Icon :name="CalendarClock" :size="18" />
      </button>
      <button
        type="button"
        :class="listAction"
        aria-label="New rule"
        title="New rule"
        :disabled="!catalog?.agents.length"
        @click="router.push(newRuleLocation)"
      >
        <Icon :name="Plus" :size="19" />
      </button>
    </Teleport>
    <Teleport defer to="#rules-list">
      <RulesColumn
        v-model:query="query"
        v-model:mine="mine"
        :rules="rules"
        :catalog="catalog"
        :selected="chosenId"
        :week-runs="weekCount"
        :chats="datedChats"
        :elsewhere="!currentWeek"
        :failed="failed"
        :loading="loading"
        :unavailable="!!error"
        :agent-name="agentName"
        @week="monday = new Date(thisWeek)"
      >
        <RulesNotices v-bind="notices" @retry="loadCatalog" @clear="clearScope" />
      </RulesColumn>
    </Teleport>
  </template>

  <div class="rules @container/page relative flex min-h-0 flex-1 flex-col">
    <template v-if="wide">
      <h1 ref="rulesHeading" tabindex="-1" class="sr-only">
        Rules
      </h1>
      <UiAlert v-if="error || shownError" class="mx-4 mt-4">
        {{ shownError || error }}
      </UiAlert>
      <template v-if="!chosenId">
        <div v-if="!rules.length && !datedChats.length && !loading" class="grid min-h-0 flex-1 place-items-center overflow-y-auto px-6 pt-6 pb-24">
          <Empty v-if="!error" title="No rules yet" :description="noRules">
            <UiButton :disabled="!catalog?.agents.length" @click="router.push(newRuleLocation)">
              <Icon :name="Plus" :size="16" />Create a rule
            </UiButton>
          </Empty>
        </div>
        <RuleCalendar
          v-else
          v-model:monday="monday"
          :rules="calendarRules"
          :chats="datedChats"
          :runs="weekRuns?.runs ?? []"
          :upcoming="upcoming"
          :now="now"
          :loaded="!!weekRuns || (!loading && !rules.length)"
          :error="week.error.value"
          :outdated="week.outdated.value"
          :runs-truncated="concerns(weekRuns?.runsTruncated)"
          :upcoming-truncated="concerns(weekRuns?.upcomingTruncated)"
          :agent-name="agentName"
          @retry="loadRuns"
        />
        <div class="pointer-events-none absolute inset-x-4 bottom-4.5 z-20">
          <RuleDescribe
            class="pointer-events-auto"
            place="week"
            label="Describe a rule"
            placeholder="Describe a rule: “every Friday at five, write the release notes”"
            :prompt="words => `Create a rule: ${words}`"
          />
        </div>
      </template>
      <p v-else-if="!shownRule && !shownError" role="status" class="px-12 pt-20 text-sm text-muted tablet:px-6">
        Loading the rule…
      </p>
    </template>

    <section v-else class="flex min-h-0 flex-1 flex-col" aria-label="Rule list">
      <UiAlert v-if="error || shownError">
        {{ shownError || error }}
      </UiAlert>
      <header class="flex flex-wrap items-center gap-2">
        <h1 ref="rulesHeading" tabindex="-1" class="mr-auto! font-heading text-[32px] leading-10 font-bold tracking-[-0.8px] outline-none">
          Rules
        </h1>
        <button
          v-if="!route.query.instance"
          class="flex h-11 items-center gap-2 rounded-xl bg-primary px-3 font-semibold text-on-primary disabled:opacity-50"
          aria-label="Schedule an agent"
          :disabled="!catalog?.agents.length"
          @click="schedule(true)"
        >
          <Icon :name="CalendarClock" :size="17" /> Schedule
        </button>
        <button
          class="grid size-11 shrink-0 place-items-center rounded-xl border border-line bg-surface hover:bg-hover disabled:opacity-50"
          aria-label="New rule"
          title="New rule"
          :disabled="!catalog?.agents.length"
          @click="router.push(newRuleLocation)"
        >
          <Icon :name="Plus" :size="20" />
        </button>
        <label class="flex! min-h-11 w-full flex-row! items-center gap-2 rounded-xl border border-line bg-surface px-4 focus-within:border-focus-ring">
          <Icon :name="Search" :size="16" class="text-muted" /><input
            v-model="query"
            type="search"
            class="min-w-0 flex-1 border-0! bg-transparent! p-0! text-[16px]! shadow-none! outline-none!"
            placeholder="Find a rule"
            aria-label="Find a rule"
            data-responsive-nav="rules-search"
          >
        </label>
      </header>
      <div class="mt-3 empty:hidden">
        <RulesNotices v-bind="notices" @retry="loadCatalog" @clear="clearScope" />
      </div>
      <div class="flex shrink-0 gap-5 border-b border-line" role="group" aria-label="Filter rules">
        <button
          v-for="option in filters"
          :key="option.value"
          class="flex min-h-11 items-center gap-2 border-b-2 font-semibold"
          :class="filter === option.value ? 'border-accent text-accent' : 'border-transparent text-muted hover:text-ink'"
          :aria-pressed="filter === option.value"
          @click="filter = option.value"
        >
          {{ option.label }}<span class="rounded-md bg-hover px-1.5 py-0.5 text-xs">{{ option.count }}</span>
        </button>
      </div>
      <div ref="ruleList" class="min-h-0 flex-1 overflow-y-auto overscroll-contain pt-5 pb-6 [scrollbar-width:thin]" data-testid="rules">
        <RuleAgenda
          v-if="visible.length || datedChats.length"
          :key="listScope + filter + query"
          :chats="datedChats"
          :rules="visible"
          :catalog="catalog"
          :busy="!listConfirmed || toggling"
          @select="select"
          @toggle="toggle"
        />
        <Empty v-else-if="!loading && !error" :title="rules.length ? 'No matching rules' : 'No rules yet'" :description="rules.length ? 'Change the search or the filters.' : noRules">
          <UiButton v-if="!rules.length" :disabled="!catalog?.agents.length" @click="router.push(newRuleLocation)">
            <Icon :name="Plus" :size="16" />Create a rule
          </UiButton>
        </Empty>
      </div>
    </section>

    <!-- The same detail moves between the page and the sheet, with its section, its scroll and its focus. -->
    <section
      v-show="wide && shownRule"
      ref="inlineDetail"
      class="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain px-12 pb-12 [scrollbar-width:thin] [scroll-padding-top:4.5rem] tablet:px-6"
      aria-label="Selected rule"
    >
      <Teleport :to="sheetTarget" :disabled="wide">
        <div v-if="shownRule" ref="detail" :class="wide ? 'mx-auto max-w-280' : 'px-5 pt-5 pb-6'">
          <RuleDetail
            :key="shownRule.id"
            v-model:tab="tab"
            v-model:expanded-versions="expandedVersions"
            v-model:deleting="deleting"
            :rule="shownRule"
            :versions="versions"
            :versions-error="versionsError"
            :has-older-versions="!!versionCursor"
            :loading-versions="loadingVersions"
            :catalog="catalog"
            :creator-name="creatorName(shownRule.creatorAccountId)"
            :sheet="!wide"
            @older-versions="loadVersions"
            @changed="changed"
            @close="closeSheet"
          />
        </div>
      </Teleport>
    </section>
  </div>
</template>
