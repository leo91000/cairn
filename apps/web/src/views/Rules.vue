<script setup lang="ts">
import type { HookRule } from '../../../../packages/contracts/generated/typescript/HookRule'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { HookRuleVersion } from '../../../../packages/contracts/generated/typescript/HookRuleVersion'
import type { RuleDetailFocus } from '../rule-detail-focus'
import {
  computed,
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
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import RuleAgenda from '../components/RuleAgenda.vue'
import RuleDetail from '../components/RuleDetail.vue'
import ScheduleAgent from '../components/ScheduleAgent.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import { CalendarClock, Plus, Search } from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { pageSession, rulePreview } from '../page-previews'
import { captureRuleDetailFocus, findRuleDetailFocus } from '../rule-detail-focus'

// Rules open beside the list on wide screens and in a sheet on phones.
const route = useRoute()
const router = useRouter()
const rules = ref<HookRuleSummary[]>([])
const catalog = ref<HookRuleCatalog | null>(null)
// Preserve literal JSON keys in saved snapshots and version history.
const shownRule = shallowRef<HookRule | null>(null)
const loading = ref(true)
const error = ref('')
const listConfirmed = ref(false)
const catalogError = ref('')
const catalogLoading = ref(false)
const query = ref('')
const filter = ref<'all' | 'mine' | 'blocked'>('all')
const wideQuery = window.matchMedia('(width > 1180px)')
const wide = ref(wideQuery.matches)
const tab = ref<'code' | 'history' | 'versions'>('code')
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
const autoSheetId = ref<string | null>(null)
let sheetFocus: RuleDetailFocus | undefined
let sheetRuleId: string | undefined
let detailScrollTop = 0
let timer: ReturnType<typeof setInterval>
let disposed = false
let listRequest = 0
let detailRequest = 0

const listInput = computed(() => ({
  ...(typeof route.query.agent === 'string' ? { agentId: route.query.agent } : {}),
  ...(typeof route.query.instance === 'string' ? { instanceId: route.query.instance } : {}),
}))
const listScope = computed(() => JSON.stringify([pageSession.value, listInput.value]))
const scoped = computed(() => rules.value)
const filters = computed(() => [
  { value: 'all' as const, label: 'All', count: scoped.value.length },
  { value: 'mine' as const, label: 'Mine', count: scoped.value.filter(rule => rule.creatorAccountId === state.accountId).length },
  { value: 'blocked' as const, label: 'Stopped', count: scoped.value.filter(rule => rule.blocks.length).length },
])
const visible = computed(() => scoped.value.filter(rule =>
  (filter.value === 'all' || (filter.value === 'mine' ? rule.creatorAccountId === state.accountId : rule.blocks.length > 0))
  && `${rule.name} ${rule.description}`.toLowerCase().includes(query.value.trim().toLowerCase())))
const creatorNames = ref<Record<string, string>>({})
const creatorName = (account: string) => account === state.accountId ? 'you' : creatorNames.value[account] ?? 'another person'
const newRuleLocation = computed(() => ({ path: '/rules/new', query: { ...(typeof route.query.agent === 'string' ? { agent: route.query.agent } : {}), ...(typeof route.query.instance === 'string' ? { instance: route.query.instance } : {}) } }))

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

const chosenId = computed(() => typeof route.query.rule === 'string' ? route.query.rule : null)
// Clock rules open on the full agenda. Keep automatic detail for event-only lists.
const hasAgenda = computed(() => scoped.value.some(rule => rule.trigger.type === 'clock'))
const overview = computed(() => hasAgenda.value && !chosenId.value)
const selectedId = computed(() => chosenId.value ?? (hasAgenda.value ? undefined : visible.value[0]?.id))
const shownId = computed(() => wide.value || chosenId.value || autoSheetId.value === selectedId.value ? selectedId.value : undefined)
// Keep the same detail while the narrow layout shows only the list.
const detailId = computed<string | undefined>(previous => shownId.value ?? (previous === selectedId.value ? previous : undefined))
// Let an open confirmation keep the top layer when a sheet would open below it.
const sheetOpen = computed<boolean>(previous => !wide.value && !!shownRule.value && shownRule.value.id === shownId.value && (!deleting.value || previous === true))
const agentName = (id: string) => state.agents.find(agent => agent.id === id)?.name ?? catalog.value?.agents.find(agent => agent.agentId === id)?.name ?? 'Agent'
const detailScroller = () => wide.value ? inlineDetail.value : sheetDetail.value?.parentElement

async function onWide() {
  const next = wideQuery.matches
  if (next === wide.value)
    return

  const ruleId = shownRule.value?.id
  const focus = captureRuleDetailFocus(detail.value, document.activeElement, ruleId)
  const previousScroller = detailScroller()
  if (previousScroller?.getClientRects().length)
    detailScrollTop = previousScroller.scrollTop
  sheetFocus = next ? undefined : focus
  if (!next && !sheetFocus && deleting.value) {
    const opener = detail.value?.querySelector('[data-rule-delete]') ?? null
    sheetFocus = captureRuleDetailFocus(detail.value, opener, ruleId)
  }

  autoSheetId.value = !next && !chosenId.value ? sheetFocus?.ruleId ?? null : null
  wide.value = next

  await nextTick()
  if (wide.value !== next || shownRule.value?.id !== ruleId)
    return

  const scroller = detailScroller()
  if (scroller)
    scroller.scrollTop = detailScrollTop
  focusAndReveal(findRuleDetailFocus(detail.value, focus, ruleId))
}

function initialSheetFocus() {
  const focus = sheetFocus
  sheetFocus = undefined
  sheetRuleId = shownRule.value?.id
  return findRuleDetailFocus(detail.value, focus, sheetRuleId)
}

function sheetReturnFocus() {
  // The resize handler moves focus back into the inline detail when it reappears.
  if (wide.value || disposed)
    return false as const

  const rows = ruleList.value
  const opener = sheetRuleId && rows?.querySelector<HTMLButtonElement>(`[data-rule-row="${CSS.escape(sheetRuleId)}"]`)
  return opener || rows?.querySelector<HTMLButtonElement>('[data-rule-row]') || rulesHeading.value || undefined
}

async function load() {
  const request = ++listRequest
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
    if (current())
      loading.value = false
  }
}

async function loadShown() {
  const request = ++detailRequest
  const scope = listScope.value
  const id = detailId.value
  const current = () => !disposed && request === detailRequest && scope === listScope.value && detailId.value === id
  if (!id) {
    shownRule.value = null
    return
  }

  try {
    const rule = await getHookRule(api, { ruleId: id })
    if (current())
      shownRule.value = rule
  }
  catch (e) {
    if (current())
      error.value = (e as Error).message
  }
}

function select(rule: HookRuleSummary) {
  void router.replace({ query: { ...route.query, rule: rule.id } })
}

function closeSheet() {
  autoSheetId.value = null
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
    rules.value = rules.value.filter(entry => entry.id !== detailId.value)
    shownRule.value = null
    closeSheet()
  }
  else {
    if (detailId.value === rule.id)
      shownRule.value = rule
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

watch([selectedId, listScope], () => {
  tab.value = 'code'
  expandedVersions.value = []
  deleting.value = false
  autoSheetId.value = null
  detailScrollTop = 0
  sheetFocus = undefined
}, { immediate: true })

watch([detailId, listScope], () => {
  shownRule.value = null
  void loadShown()
}, { immediate: true })

watch([detailId, tab, listScope], ([id, section], _previous, onCleanup) => {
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
  const id = detailId.value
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
  wideQuery.addEventListener('change', onWide)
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
  timer = setInterval(() => {
    if (!document.hidden) {
      void load()
      if (shownId.value)
        void loadShown()
    }
  }, 10000)
})
onBeforeUnmount(() => {
  disposed = true
  clearInterval(timer)
  wideQuery.removeEventListener('change', onWide)
})
</script>

<template>
  <ScheduleAgent
    v-if="route.query.schedule === '1' && catalog?.agents.length"
    :catalog="catalog"
    :preferred-agent="typeof route.query.agent === 'string' ? route.query.agent : undefined"
    @close="schedule(false)"
    @created="scheduled"
  />
  <UiAlert v-if="error">
    {{ error }}
  </UiAlert>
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
  <div class="rules flex min-h-0 flex-1">
    <section
      class="flex min-h-0 shrink-0 flex-col"
      :class="wide && !overview ? 'w-111 pr-6' : 'w-full'"
      aria-label="Rule list"
    >
      <header class="@container flex flex-wrap items-center gap-2">
        <h1 ref="rulesHeading" tabindex="-1" class="m-0! mr-auto! font-heading text-[32px] leading-10 font-bold tracking-[-0.8px]">
          Rules
        </h1>
        <div class="order-1 flex items-center gap-1.5">
          <button
            v-if="!route.query.instance"
            class="flex h-11 items-center gap-2 rounded-xl bg-accent px-3 font-semibold text-on-brand disabled:opacity-50"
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
        </div>
        <label class="search-field order-last flex w-full flex-row! min-h-11 items-center gap-2 rounded-xl @[650px]:order-none @[650px]:w-64 border border-line bg-surface px-4">
          <Icon :name="Search" :size="16" class="text-muted" /><input
            v-model="query"
            class="w-full! min-w-0 flex-1 outline-none"
            placeholder="Search rules"
            aria-label="Search rules"
          >
        </label>
      </header>
      <div v-if="catalogError" class="mt-3 rounded-xl bg-coral/8 p-3 text-sm" role="alert">
        <p class="m-0!">
          The rule catalog could not be loaded. {{ catalogError }}
        </p>
        <button
          type="button"
          class="mt-2 font-semibold text-accent"
          :disabled="catalogLoading"
          @click="loadCatalog"
        >
          Retry loading the catalog
        </button>
      </div>
      <div v-if="route.query.agent || route.query.instance" class="mt-3 flex flex-wrap items-center gap-2 rounded-xl bg-accent/8 px-3 py-2 text-xs" role="status">
        <span v-if="typeof route.query.agent === 'string'">Agent: {{ agentName(route.query.agent) }}</span>
        <span v-if="typeof route.query.instance === 'string'">Plugin: {{ catalog?.hooks.find(entry => entry.trigger.type === 'plugin' && entry.trigger.instanceId === route.query.instance)?.instanceName ?? 'selected instance' }}</span>
        <button type="button" class="ml-auto font-semibold text-accent" @click="clearScope">
          Show all rules
        </button>
      </div>
      <div class="mt-3 flex shrink-0 gap-5 border-b border-line" role="group" aria-label="Filter rules">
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
          v-if="visible.length"
          :key="listScope + filter + query"
          :rules="visible"
          :catalog="catalog"
          :selected="wide ? shownId : undefined"
          :overview="overview"
          :busy="!listConfirmed || toggling"
          @select="select"
          @toggle="toggle"
        />
        <template v-else-if="!loading">
          <Empty :title="rules.length ? 'No matching rules' : 'No rules yet'" :description="rules.length ? 'Change the search or the filters.' : 'Write a JavaScript rule to call a tool or start an agent when an event arrives.'">
            <UiButton v-if="!rules.length" :disabled="!catalog?.agents.length" @click="router.push(newRuleLocation)">
              <Icon :name="Plus" :size="16" />Create a rule
            </UiButton>
          </Empty>
        </template>
      </div>
    </section>
    <section
      v-show="wide && !overview"
      ref="inlineDetail"
      class="min-h-0 min-w-0 flex-1 overflow-y-auto border-l border-line pl-6 [scrollbar-width:thin]"
      aria-label="Selected rule"
    >
      <Teleport :to="sheetTarget" :disabled="wide">
        <div v-if="shownRule" ref="detail" :class="wide ? 'max-w-200' : 'px-5 pt-5 pb-6'">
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
            :sheet="!wide || hasAgenda"
            @older-versions="loadVersions"
            @changed="changed"
            @close="closeSheet"
          />
        </div>
      </Teleport>
      <Empty v-if="!shownRule && !loading" title="Your rules, in one place" description="Create a rule to answer events from your plugins." />
    </section>
  </div>
</template>
