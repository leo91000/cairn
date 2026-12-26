<script setup lang="ts">
import type { HookRule } from '../../../../packages/contracts/generated/typescript/HookRule'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleVersion } from '../../../../packages/contracts/generated/typescript/HookRuleVersion'
import type { RuleTab } from '../rule-detail-focus'
import {
  computed,
  nextTick,
  ref,
  useId,
} from 'vue'
import { useRouter } from 'vue-router'
import { deleteHookRule } from '../../../../packages/contracts/generated/deleteHookRule'
import { duplicateHookRule } from '../../../../packages/contracts/generated/duplicateHookRule'
import { liftHookRuleBudget } from '../../../../packages/contracts/generated/liftHookRuleBudget'
import { runHookRule } from '../../../../packages/contracts/generated/runHookRule'
import { setHookRuleEmergencyPause } from '../../../../packages/contracts/generated/setHookRuleEmergencyPause'
import { setHookRuleEnabled } from '../../../../packages/contracts/generated/setHookRuleEnabled'
import { analytics } from '../analytics'
import { api, notify, state } from '../api'
import { blockLifters, blockTitles } from '../hook-rules'
import {
  CirclePause,
  Copy,
  MoreHorizontal,
  Pencil,
  Play,
  ShieldAlert,
  Trash2,
  X,
} from '../icons'
import { restoreUnclaimedFocus } from '../navigation-focus'
import { relativeTime } from '../time'
import Icon from './Icon.vue'
import MenuButton from './MenuButton.vue'
import Modal from './Modal.vue'
import RuleHistory from './RuleHistory.vue'
import RuleOverlapNotice from './RuleOverlapNotice.vue'
import RuleOverview from './RuleOverview.vue'
import SavedRuleCode from './SavedRuleCode.vue'
import UiButton from './UiButton.vue'
import UiSwitch from './UiSwitch.vue'

// One rule: what blocks it and who can lift that, what it does, and what it did.
const props = defineProps<{
  rule: HookRule
  catalog: HookRuleCatalog | null
  versions: HookRuleVersion[] | null
  versionsError: string
  hasOlderVersions: boolean
  loadingVersions: boolean
  /** In a phone's sheet, with its own way out. */
  sheet?: boolean
  creatorName?: string
}>()
const emit = defineEmits<{ changed: [rule: HookRule | null], close: [], olderVersions: [] }>()
const router = useRouter()
const pauseHelp = useId()

const tab = defineModel<RuleTab>('tab', { required: true })
const expandedVersions = defineModel<number[]>('expandedVersions', { required: true })
const deleting = defineModel<boolean>('deleting', { required: true })
const tabList = ref<HTMLElement>()
const latestTriggering = ref('')
const busy = ref(false)
const error = ref('')
let duplicateId = crypto.randomUUID()

const agentName = (id: string) => props.catalog?.agents.find(agent => agent.agentId === id)?.name ?? state.agents.find(agent => agent.id === id)?.name ?? 'Unknown agent'
const creator = computed(() => props.creatorName ?? (props.rule.creatorAccountId === state.accountId ? 'you' : 'another person'))
const active = computed(() => props.rule.blocks.length === 0)
const disabled = computed(() => props.rule.blocks.some(block => block.kind === 'disabled'))
const paused = computed(() => props.rule.blocks.some(block => block.kind === 'emergencyPaused'))
// The switch already says that its creator turned it off.
const notices = computed(() => props.rule.blocks.filter(block => block.kind !== 'disabled' || !props.rule.allowed.enable))
const hasMenu = computed(() => props.rule.allowed.duplicate || props.rule.allowed.delete || (props.rule.allowed.emergencyPause && !paused.value))
const tabs: Array<{ value: RuleTab, label: string }> = [
  { value: 'overview', label: 'Overview' },
  { value: 'history', label: 'History' },
  { value: 'code', label: 'Code' },
  { value: 'versions', label: 'Versions' },
]

async function act(work: () => Promise<HookRule | null>, done: string) {
  const opener = document.activeElement as HTMLElement | null
  busy.value = true
  error.value = ''
  try {
    const next = await work()
    notify(done)
    emit('changed', next)
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    busy.value = false
    // A control that was off during the work has lost its focus.
    await nextTick()
    if (opener?.isConnected)
      restoreUnclaimedFocus(document, opener)
  }
}

function toggle() {
  return act(async () => {
    const enabled = disabled.value
    const updated = await setHookRuleEnabled(api, { ruleId: props.rule.id, enabled })
    analytics.track('rule_toggled', { enabled })
    return updated
  }, disabled.value ? 'Rule enabled' : 'Rule disabled')
}

const pause = (paused: boolean) => act(() => setHookRuleEmergencyPause(api, { ruleId: props.rule.id, paused }), paused ? 'Rule paused' : 'Rule resumed')
const lift = () => act(() => liftHookRuleBudget(api, { ruleId: props.rule.id }), 'Rule resumed')

async function runNow() {
  await act(async () => {
    const triggering = await runHookRule(api, { ruleId: props.rule.id })
    latestTriggering.value = triggering.id
    tab.value = 'history'
    return props.rule
  }, 'Schedule triggered')
}

async function duplicate() {
  await act(async () => {
    const copy = await duplicateHookRule(api, { ruleId: props.rule.id, creationId: duplicateId })
    duplicateId = crypto.randomUUID()
    void router.push({ query: { ...router.currentRoute.value.query, rule: copy.id } })
    return copy
  }, 'Duplicated: the copy is yours and starts disabled')
}

async function remove() {
  deleting.value = false
  await act(async () => {
    await deleteHookRule(api, { ruleId: props.rule.id })
    analytics.track('rule_deleted')
    return null
  }, 'Rule deleted')
}

// The button that asked is gone with the overview: focus follows to the section it opened.
async function show(next: RuleTab) {
  tab.value = next
  await nextTick()
  tabList.value?.querySelector<HTMLElement>('[aria-pressed="true"]')?.focus()
}

function toggleVersion(version: number) {
  expandedVersions.value = expandedVersions.value.includes(version)
    ? expandedVersions.value.filter(expanded => expanded !== version)
    : [...expandedVersions.value, version]
}

const sources: Record<string, string> = {
  app: 'from the apps',
  publicMcp: 'through the MCP',
  installationAgent: 'by an agent',
  duplicate: 'as a duplicate',
  template: 'from a template',
}

const pill = 'press pointer-events-auto inline-flex h-9 items-center justify-center gap-2 rounded-full border border-line bg-surface text-[13px] font-semibold text-ink shadow-card hover:bg-raised focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent disabled:opacity-50 phone:h-11'
</script>

<template>
  <article class="rule-detail @container grid grid-cols-1 content-start gap-5" :aria-label="rule.definition.name">
    <div class="pointer-events-none z-20 flex min-h-9 items-center justify-end gap-2 phone:min-h-11" :class="sheet ? { 'sticky top-0': !state.toast && !state.connectionLost } : 'sticky top-3.5 mt-3.5 -mr-5 mb-3 tablet:-mr-2'">
      <button
        v-if="rule.allowed.edit"
        type="button"
        class="px-4"
        :class="pill"
        @click="router.push(`/rules/${rule.id}/edit`)"
      >
        <Icon :name="Pencil" :size="15" />Edit
      </button>
      <button
        v-if="rule.allowed.runNow"
        type="button"
        class="px-4"
        :class="pill"
        :disabled="busy"
        @click="runNow"
      >
        <Icon :name="Play" :size="15" />Run now
      </button>
      <span v-if="hasMenu" data-rule-more class="contents">
        <MenuButton
          :label="`More for ${rule.definition.name}`"
          :trigger-class="[pill, 'w-9 phone:w-11']"
          :width="236"
          :disabled="busy"
        >
          <template #trigger>
            <Icon :name="MoreHorizontal" :size="18" />
          </template>
          <template #default="{ select }">
            <button
              v-if="rule.allowed.duplicate"
              type="button"
              role="menuitem"
              tabindex="-1"
              class="menu-item"
              @click="select(duplicate)"
            >
              <Icon :name="Copy" :size="16" />Duplicate
            </button>
            <button
              v-if="rule.allowed.emergencyPause && !paused"
              type="button"
              role="menuitem"
              tabindex="-1"
              class="menu-item"
              aria-label="Emergency pause"
              :aria-describedby="pauseHelp"
              @click="select(() => pause(true))"
            >
              <Icon :name="CirclePause" :size="16" />
              <span class="grid max-w-60 gap-0.5">
                Emergency pause
                <span :id="pauseHelp" class="text-xs font-normal whitespace-normal text-muted">Stops it and its triggerings in progress; only you can resume it.</span>
              </span>
            </button>
            <button
              v-if="rule.allowed.delete"
              type="button"
              role="menuitem"
              tabindex="-1"
              class="menu-item text-danger"
              @click="select(() => deleting = true)"
            >
              <Icon :name="Trash2" :size="16" />Delete
            </button>
          </template>
        </MenuButton>
      </span>
      <button
        v-if="sheet"
        type="button"
        class="w-11"
        :class="pill"
        aria-label="Close"
        @click="emit('close')"
      >
        <Icon :name="X" :size="18" />
      </button>
    </div>

    <header class="flex min-w-0 items-start gap-4">
      <div class="min-w-0 flex-1">
        <h2 tabindex="-1" class="text-[30px]! leading-tight! font-extrabold! tracking-[-0.035em]! wrap-anywhere outline-none phone:text-2xl!">
          {{ rule.definition.name }}
        </h2>
        <p v-if="rule.definition.description" class="mt-1 text-[15px] leading-snug text-muted wrap-anywhere phone:text-sm">
          {{ rule.definition.description }}
        </p>
        <p class="mt-2.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[13px] text-muted">
          <span class="inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-bold" :class="active ? 'bg-success-surface text-success' : rule.blocks[0].kind === 'disabled' ? 'bg-variant text-muted' : 'bg-danger-surface text-danger'">
            <span class="size-1.5 rounded-full bg-current" />{{ active ? 'Active' : blockTitles[rule.blocks[0].kind] }}
          </span>
          Version {{ rule.version }} · by {{ creator }} · {{ relativeTime(rule.updatedAt) }}
        </p>
      </div>
      <UiSwitch
        v-if="rule.allowed.enable || rule.allowed.disable"
        class="mt-1"
        :label="`Enable ${rule.definition.name}`"
        :model-value="!disabled"
        :disabled="busy"
        @update:model-value="toggle"
      />
    </header>

    <RuleOverlapNotice v-if="rule.repeatedOverlap" :overlap="rule.repeatedOverlap" repeated />
    <div
      v-for="block in notices"
      :key="block.kind"
      class="flex items-start gap-3 rounded-2xl border border-coral/30 bg-coral/6 p-3.5"
      role="status"
    >
      <Icon :name="ShieldAlert" :size="18" class="mt-0.5 shrink-0 text-coral" />
      <div class="min-w-0 flex-1">
        <p class="m-0! text-sm font-semibold">
          {{ blockTitles[block.kind] }}
        </p>
        <p class="m-0! text-sm text-muted">
          {{ block.reason }} {{ block.reason.includes('can') || block.reason.includes('Duplicate') ? '' : blockLifters[block.kind] }}
        </p>
      </div>
      <UiButton
        v-if="block.kind === 'emergencyPaused' && rule.allowed.emergencyPause"
        size="small"
        :disabled="busy"
        @click="pause(false)"
      >
        Resume
      </UiButton>
      <UiButton
        v-else-if="block.kind === 'budgetExhausted' && rule.allowed.liftBudget"
        size="small"
        :disabled="busy"
        @click="lift"
      >
        Resume
      </UiButton>
      <UiButton
        v-else-if="block.kind === 'rightsLost' && rule.allowed.edit"
        size="small"
        @click="router.push(`/rules/${rule.id}/edit`)"
      >
        Edit
      </UiButton>
    </div>

    <p
      v-for="warning in rule.warnings"
      :key="warning.message"
      class="m-0! flex items-start gap-2.5 rounded-2xl border border-warning/25 bg-warning-surface p-3.5 text-sm text-warning"
      role="note"
    >
      <Icon :name="ShieldAlert" :size="18" class="mt-px shrink-0" />{{ warning.message }}
    </p>

    <p v-if="error" class="m-0! text-sm text-danger" role="alert">
      {{ error }}
    </p>

    <div
      ref="tabList"
      data-rule-detail-tabs
      class="flex max-w-full gap-0.5 rounded-[15px] bg-variant p-1 @min-[430px]:w-fit"
      role="group"
      aria-label="Rule sections"
    >
      <button
        v-for="item in tabs"
        :key="item.value"
        type="button"
        class="flex h-8.5 items-center justify-center flex-1 rounded-xl px-1.5 text-[13px] font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent phone:h-10 @min-[430px]:px-4.5"
        :class="tab === item.value ? 'bg-surface text-ink shadow-card' : 'text-muted hover:text-ink'"
        :aria-pressed="tab === item.value"
        @click="tab = item.value"
      >
        {{ item.label }}
      </button>
    </div>
    <RuleOverview
      v-if="tab === 'overview'"
      :rule="rule"
      :catalog="catalog"
      :agent-name="agentName"
      :creator="creator"
      heading="h3"
      @open="show"
    />
    <RuleHistory
      v-else-if="tab === 'history'"
      :key="latestTriggering"
      :rule-id="rule.id"
    />
    <SavedRuleCode v-else-if="tab === 'code'" :definition="rule.definition" class="rounded-xl border border-line bg-surface p-4 text-sm" />
    <section v-else class="grid gap-2" aria-label="Versions">
      <p v-if="versionsError" role="alert" class="m-0! text-sm text-danger">
        {{ versionsError }}
      </p>
      <p v-else-if="!versions" class="m-0! text-sm text-muted">
        Loading…
      </p>
      <article v-for="version in versions ?? []" :key="version.version" class="rounded-2xl border border-line bg-raised p-3.5">
        <p class="m-0! text-sm font-semibold">
          Version {{ version.version }}<span class="font-normal text-muted"> · {{ new Date(version.savedAt).toLocaleString() }} · saved {{ sources[version.source] }}{{ version.savedByAccountId === state.accountId ? ' by you' : '' }}</span>
        </p>
        <p class="m-0! mt-1! text-xs text-muted">
          {{ version.definition.handler ? 'JavaScript' : `${version.definition.steps.length} ${version.definition.steps.length === 1 ? 'step' : 'steps'}` }}{{ version.nativeAuthority ? ' · may reach native agents' : '' }}
        </p>
        <RouterLink
          v-if="version.conversationId"
          :to="`/chats/${version.conversationId}`"
          class="mt-2 inline-block text-xs font-semibold text-accent"
        >
          Open the conversation where this version was written
        </RouterLink>
        <details class="mt-3" :open="expandedVersions.includes(version.version)">
          <summary
            class="cursor-pointer text-xs font-semibold text-muted"
            @click.prevent="toggleVersion(version.version)"
          >
            {{ expandedVersions.includes(version.version) ? 'Hide this version’s code' : 'View this version’s code' }}
          </summary>
          <div class="mt-3">
            <SavedRuleCode v-if="expandedVersions.includes(version.version)" :definition="version.definition" class="text-xs" />
          </div>
        </details>
      </article>
      <UiButton v-if="hasOlderVersions" :disabled="loadingVersions" @click="emit('olderVersions')">
        Load older versions
      </UiButton>
    </section>

    <Modal v-if="deleting" title="Delete this rule?" @close="deleting = false">
      <div class="px-6.5 py-6 phone:p-5">
        <p>“{{ rule.definition.name }}” stops at once, with its triggerings in progress. Its history goes with it.</p>
      </div>
      <footer class="flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:px-5 phone:py-4">
        <UiButton @click="deleting = false">
          Keep the rule
        </UiButton><UiButton variant="danger" @click="remove">
          Delete the rule
        </UiButton>
      </footer>
    </Modal>
  </article>
</template>
