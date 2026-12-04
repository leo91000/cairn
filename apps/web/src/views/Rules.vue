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
  useId,
  useTemplateRef,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { getHookRule } from '../../../../packages/contracts/generated/getHookRule'
import { getHookRuleCatalog } from '../../../../packages/contracts/generated/getHookRuleCatalog'
import { listHookRules } from '../../../../packages/contracts/generated/listHookRules'
import { listHookRuleVersions } from '../../../../packages/contracts/generated/listHookRuleVersions'
import { api, state } from '../api'
import AgentAvatar from '../components/AgentAvatar.vue'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import RuleDetail from '../components/RuleDetail.vue'
import ScheduleAgent from '../components/ScheduleAgent.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import { blockTitles, describeTrigger, relativeTime } from '../hook-rules'
import { Plus, Search, Zap } from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { captureRuleDetailFocus, findRuleDetailFocus } from '../rule-detail-focus'

// Rules open beside the list on wide screens and in a sheet on phones.
const route = useRoute()
const router = useRouter()
const rules = ref<HookRuleSummary[]>([])
const catalog = ref<HookRuleCatalog | null>(null)
const shownRule = ref<HookRule | null>(null)
const loading = ref(true)
const error = ref('')
const legacyLinkError = ref('')
const catalogError = ref('')
const catalogLoading = ref(false)
const query = ref('')
const filter = ref<'all' | 'mine' | 'blocked'>('all')
const wideQuery = window.matchMedia('(width > 1180px)')
const wide = ref(wideQuery.matches)
const tab = ref<'flow' | 'history' | 'versions'>('flow')
const versions = ref<HookRuleVersion[] | null>(null)
const versionsError = ref('')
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
const listScope = computed(() => JSON.stringify([state.installationId, state.accountId, listInput.value]))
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
  schedule(false, rule.id)
  await changed(rule)
}

const chosenId = computed(() => typeof route.query.rule === 'string' ? route.query.rule : null)
const legacyMission = computed(() => typeof route.query.mission === 'string' ? route.query.mission : null)
const selectedId = computed(() => chosenId.value ?? (!legacyMission.value ? visible.value[0]?.id : undefined))
const shownId = computed(() => wide.value || chosenId.value || autoSheetId.value === selectedId.value ? selectedId.value : undefined)
// Keep the same detail while the narrow layout shows only the list.
const detailId = computed<string | undefined>(previous => shownId.value ?? (previous === selectedId.value ? previous : undefined))
// Let an open confirmation keep the top layer when a sheet would open below it.
const sheetOpen = computed<boolean>(previous => !wide.value && !!shownRule.value && shownRule.value.id === shownId.value && (!deleting.value || previous === true))
const summary = computed(() => {
  const active = scoped.value.filter(rule => !rule.blocks.length).length
  return `${active} active · ${scoped.value.length - active} stopped`
})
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
    rules.value = output.rules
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
  const { mission: _legacy, ...query } = route.query
  void router.replace({ query: { ...query, rule: rule.id } })
}

function closeSheet() {
  autoSheetId.value = null
  if (!chosenId.value)
    return

  const { rule: _rule, ...rest } = route.query
  void router.replace({ query: rest })
}

async function changed(rule: HookRule | null) {
  // Responses started before a confirmed mutation must never restore its old state.
  listRequest++
  detailRequest++
  if (!rule) {
    rules.value = rules.value.filter(entry => entry.id !== detailId.value)
    shownRule.value = null
    closeSheet()
  }
  else {
    shownRule.value = rule
    rules.value = rules.value.map(entry => entry.id === rule.id
      ? {
          ...entry,
          revision: rule.revision,
          version: rule.version,
          blocks: rule.blocks,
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
  rules.value = []
  shownRule.value = null
  error.value = ''
  loading.value = true
  void load()
}, { immediate: true, flush: 'sync' })

watch([selectedId, listScope], () => {
  tab.value = 'flow'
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

watch([detailId, tab, listScope], async ([id, section], _previous, onCleanup) => {
  versions.value = null
  versionsError.value = ''
  if (!id || section !== 'versions')
    return

  let current = true
  onCleanup(() => {
    current = false
  })
  try {
    const output = await listHookRuleVersions(api, { ruleId: id })
    if (current)
      versions.value = output.versions
  }
  catch (e) {
    if (current)
      versionsError.value = (e as Error).message
  }
})

watch([legacyMission, listScope, () => state.authenticated], async ([mission, scope, authenticated]) => {
  legacyLinkError.value = ''
  if (!authenticated || !mission || chosenId.value)
    return
  const current = () => !disposed && state.authenticated && legacyMission.value === mission && listScope.value === scope && !chosenId.value
  try {
    const rule = await api<HookRule>(`/hook-rules/migrated/${encodeURIComponent(mission)}`)
    if (current()) {
      const { mission: _legacy, ...query } = route.query
      void router.replace({ query: { ...query, rule: rule.id } })
    }
  }
  catch (e) {
    if (current())
      legacyLinkError.value = (e as Error).message
  }
}, { immediate: true })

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
  <UiAlert v-if="legacyLinkError || error">
    {{ legacyLinkError || error }}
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
      :class="wide ? 'w-111 pr-6' : 'w-full pr-0'"
      aria-label="Rule list"
    >
      <header class="flex items-start gap-2 pr-1">
        <div class="min-w-0 flex-1">
          <h1 ref="rulesHeading" tabindex="-1" class="m-0! font-heading text-[32px] leading-9 font-bold tracking-[-0.8px]">
            Rules
          </h1>
          <p class="m-0! mt-0.5! truncate text-base text-muted">
            {{ loading ? 'When this happens, do that' : summary }}
          </p>
        </div>
        <UiButton v-if="!route.query.instance" :disabled="!catalog?.agents.length" @click="schedule(true)">
          Schedule an agent
        </UiButton>
        <button
          class="grid size-11 shrink-0 place-items-center rounded-full bg-ink text-canvas hover:opacity-90"
          aria-label="New rule"
          :disabled="!catalog?.agents.length"
          @click="router.push(newRuleLocation)"
        >
          <Icon :name="Plus" :size="20" />
        </button>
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
      <label class="search-field mt-3 flex flex-row! min-h-11 items-center gap-2 rounded-full border border-line bg-surface px-4">
        <Icon :name="Search" :size="16" class="text-muted" /><input
          v-model="query"
          class="w-full! min-w-0 flex-1 outline-none"
          placeholder="Search rules"
          aria-label="Search rules"
        >
      </label>
      <div class="mt-2 flex shrink-0 gap-2 py-1.5" role="group" aria-label="Filter rules">
        <button
          v-for="option in filters"
          :key="option.value"
          class="flex h-9 shrink-0 items-center gap-1.75 rounded-full border px-3.5 text-sm font-semibold"
          :class="filter === option.value ? 'border-ink bg-ink text-canvas' : 'border-line text-ink hover:bg-hover'"
          :aria-pressed="filter === option.value"
          @click="filter = option.value"
        >
          {{ option.label }}<span :class="filter === option.value ? 'text-canvas/60' : 'text-muted'">{{ option.count }}</span>
        </button>
      </div>
      <ul ref="ruleList" class="m-0! mt-2! flex min-h-0 flex-1 list-none flex-col gap-2.5 overflow-y-auto overscroll-contain p-0! pb-6! [scrollbar-width:thin]" data-testid="rules">
        <li v-for="rule in visible" :key="rule.id">
          <article class="relative rounded-[22px] border py-3.5 pr-3.5 pl-4" :class="shownId === rule.id && wide ? 'border-accent/30 bg-soft' : rule.blocks.length ? 'border-line bg-transparent' : 'border-line bg-surface'">
            <button
              class="absolute inset-0 rounded-[22px] focus-visible:outline-2 focus-visible:outline-accent"
              :aria-label="`Open ${rule.name}`"
              :data-rule-row="rule.id"
              @click="select(rule)"
            />
            <div class="pointer-events-none">
              <div class="flex items-center gap-2">
                <span class="inline-flex min-w-0 items-center gap-1.5 rounded-full bg-hover py-0.5 pr-2.5 pl-1.5 text-xs font-semibold text-muted">
                  <span class="grid size-5 place-items-center rounded-full bg-ink text-canvas"><Icon :name="Zap" :size="11" /></span>
                  <span class="truncate">{{ describeTrigger(rule.trigger, catalog).source }} · {{ describeTrigger(rule.trigger, catalog).title }}</span>
                </span>
                <span class="flex-1" />
                <AgentAvatar :name="agentName(rule.executionAgentId)" :identity="rule.executionAgentId" :size="22" />
              </div>
              <p class="m-0! mt-2! line-clamp-2 font-heading text-base font-semibold" :class="rule.blocks.length ? 'text-muted' : 'text-ink'">
                {{ rule.name }}
              </p>
              <p class="m-0! mt-1! flex items-center gap-1.5 text-xs text-muted">
                <span class="size-1.5 rounded-full" :class="rule.blocks.length ? 'bg-coral' : 'bg-success'" />
                <span :class="rule.blocks.length ? 'font-semibold text-danger' : ''">{{ rule.blocks.length ? blockTitles[rule.blocks[0].kind] : 'Active' }}</span>
                <span>· v{{ rule.version }} · {{ creatorName(rule.creatorAccountId) }} · {{ relativeTime(rule.updatedAt) }}</span>
              </p>
              <p v-if="rule.nextRun != null" class="m-0! mt-1! text-xs text-muted">
                Next run <time :datetime="new Date(rule.nextRun).toISOString()">{{ new Date(rule.nextRun).toLocaleString() }}</time>
              </p>
            </div>
          </article>
        </li>
        <li v-if="!loading && !visible.length">
          <Empty :title="rules.length ? 'No matching rules' : 'No rules yet'" :description="rules.length ? 'Change the search or the filters.' : 'A rule answers an event without code: when a message arrives, call a tool or start an agent.'">
            <UiButton v-if="!rules.length" :disabled="!catalog?.agents.length" @click="router.push(newRuleLocation)">
              <Icon :name="Plus" :size="16" />Create a rule
            </UiButton>
          </Empty>
        </li>
      </ul>
    </section>
    <section
      v-show="wide"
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
            :catalog="catalog"
            :creator-name="creatorName(shownRule.creatorAccountId)"
            :sheet="!wide"
            @changed="changed"
            @close="closeSheet"
          />
        </div>
      </Teleport>
      <Empty v-if="!shownRule && !loading && !legacyMission" title="Your rules, in one place" description="Create a rule to answer events from your plugins." />
    </section>
  </div>
</template>
