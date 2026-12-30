<script setup lang="ts">
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import type { Chat } from '../../../../packages/contracts/chats'
import type { ActivityArtifact } from '../activity'
import type { AgentPlan } from '../agent-plan'
import type { IconName } from '../icons'
import type { SideQuestionIndicator } from '../side-questions'
import type NodeExecution from './NodeExecution.vue'
import {
  computed,
  nextTick,
  onBeforeUpdate,
  onMounted,
  onUpdated,
  ref,
  watch,
} from 'vue'
import { fileSize } from '../../../../packages/contracts/artifacts'
import { planProgress } from '../agent-plan'
import { analytics } from '../analytics'
import { drawerSwipe } from '../conversation-drawers'
import { artifactIcon } from '../deliverables'
import { githubRepositoryUrl } from '../github-repository'
import {
  ArrowDown,
  ArrowLeft,
  ArrowUpRight,
  ChevronRight,
  CornerDownRight,
  FolderGit2,
  Search,
  Server,
  X,
} from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { reviewPreview } from '../sent-review'
import { iconButton } from '../ui'
import { chatPath } from '../workspace-links'
import ConversationSummary from './ConversationSummary.vue'
import Icon from './Icon.vue'
import PanelRow from './PanelRow.vue'
import PlanSteps from './PlanSteps.vue'
import SideQuestionButton from './SideQuestionButton.vue'
import SubagentBar from './SubagentBar.vue'

export interface ConversationAction {
  id: string
  label: string
  /** A second, muted line: why an action is unavailable, or the current state. */
  hint?: string
  icon: IconName
  disabled?: boolean
  danger?: boolean
  /** Opens a dialog, which the phone sheet's buttons announce. */
  dialog?: boolean
  /** The short name it takes as one of the tiles at the top; the others are listed below. */
  tile?: string
  /** It acts at once and leaves the panel open. */
  stays?: boolean
  /** One that stays resolves to false when the server refused it. */
  run: (anchor?: HTMLElement) => unknown
}

const props = defineProps<{
  actions: ConversationAction[]
  summary: InstanceType<typeof ConversationSummary>['$props']
  requester?: Chat['requester']
  docked: boolean
  prompts: { key: string, label: string, time: number }[]
  plan?: AgentPlan
  files: Deliverable[]
  node?: InstanceType<typeof NodeExecution>
  sideQuestions: SideQuestionIndicator | null
  agents: ActivityArtifact[]
  groupable: boolean
  active: boolean
  selected?: string | null
  project?: string | null
  origin?: string
  more: boolean
  loading: boolean
  error?: string
}>()
const emit = defineEmits<{
  action: [item: ConversationAction]
  askSide: []
  openAgent: [id: string, opener: HTMLElement]
  close: []
  files: [id?: string]
  latest: []
  load: []
  jump: [key: string]
}>()
const closeButton = ref<HTMLButtonElement>()
const sideButton = ref<InstanceType<typeof SideQuestionButton>>()

function focusSideQuestions() {
  const target = sideButton.value?.button ?? closeButton.value
  focusAndReveal(target)
}

type Tab = 'overview' | 'files' | 'messages'

const tab = ref<Tab>('overview')
// The node and the context detail open over the tabs, with a way back.
const page = ref<'execution' | 'context'>()
defineExpose({ focusSideQuestions, home: computed(() => !page.value && tab.value === 'overview') })
const backButton = ref<HTMLButtonElement>()
const executionHost = ref<HTMLElement>()
let opener: HTMLElement | null = null

async function navigate(to: typeof page.value, event: MouseEvent) {
  opener = event.currentTarget as HTMLElement
  page.value = to
  await nextTick()
  backButton.value?.focus({ preventScroll: true })
}

async function back() {
  if (!page.value) {
    emit('close')
    return
  }

  page.value = undefined
  await nextTick()
  if (!focusAndReveal(opener))
    closeButton.value?.focus()
}

watch([executionHost, () => props.node], ([host, node], _, cleanup) => {
  if (!host || !node)
    return
  node.embed(host)
  cleanup(() => node.embed(undefined))
})
watch(() => props.node?.relevant, (relevant) => {
  if (!relevant && page.value === 'execution')
    void back()
})
const swipe = drawerSwipe((direction) => {
  if (direction === 'right' && !props.docked)
    void back()
})
const rename = computed(() => props.actions.find(item => item.id === 'rename'))
const tiles = computed(() => props.actions.filter(item => item.tile))
const rows = computed(() => props.actions.filter(item => !item.tile && item.id !== 'rename'))
const progress = computed(() => props.plan ? planProgress(props.plan.steps) : undefined)
const tabs = computed(() => [
  { value: 'overview' as const, label: 'Overview' },
  { value: 'files' as const, label: 'Files', count: props.files.length || undefined },
  { value: 'messages' as const, label: 'Messages' },
])
const query = ref('')
const chosen = ref('')
const repository = computed(() => githubRepositoryUrl(props.origin ?? ''))
const day = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })
const clock = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const groups = computed(() => {
  const term = query.value.trim().toLocaleLowerCase()
  const matches = props.prompts.filter(prompt => !term || prompt.label.toLocaleLowerCase().includes(term) || reviewPreview(prompt.label).toLocaleLowerCase().includes(term) || clock.format(prompt.time).includes(term))
  return Map.groupBy(matches.reverse(), prompt => day.format(prompt.time))
})

const root = ref<HTMLElement>()
let pressed: string | undefined
// An incoming turn can disable the focused action while the panel stays open.
onBeforeUpdate(() => {
  const active = document.activeElement
  if (!(active instanceof HTMLButtonElement) || !active.dataset.conversationAction || !active.closest('[data-testid="conversation-panel"]'))
    return
  const next = props.actions.find(item => item.id === active.dataset.conversationAction)
  if (!next || next.disabled) {
    // An action that stays, such as Pause, is only disabled while it is carried out.
    pressed = next?.stays ? next.id : undefined
    closeButton.value?.focus()
  }
})
onUpdated(() => {
  if (!pressed || props.actions.find(item => item.id === pressed)?.disabled)
    return

  if (document.activeElement === closeButton.value)
    root.value?.querySelector<HTMLElement>(`[data-conversation-action="${pressed}"]`)?.focus()
  pressed = undefined
})

onMounted(() => {
  if (props.docked)
    closeButton.value?.focus({ preventScroll: true })
})
</script>

<template>
  <div
    ref="root"
    class="conversation-tools flex min-h-0 flex-1 flex-col text-ink"
    data-testid="conversation-panel"
    v-on="swipe"
    @keydown.esc.stop.prevent="back"
  >
    <header class="shrink-0 px-4 pt-4 pb-3.5">
      <div v-if="page" class="flex items-center justify-between">
        <button
          ref="backButton"
          class="-ml-1 flex min-h-11 items-center gap-2 rounded-lg px-1 text-sm text-muted hover:text-ink"
          @click="back"
        >
          <Icon :name="ArrowLeft" :size="16" /> Conversation
        </button>
        <button
          ref="closeButton"
          :class="iconButton"
          aria-label="Close conversation panel"
          @click="emit('close')"
        >
          <Icon :name="X" :size="17" />
        </button>
      </div>
      <template v-else>
        <ConversationSummary v-bind="summary">
          <button
            v-if="rename"
            :class="iconButton"
            :aria-label="rename.label"
            :data-conversation-action="rename.id"
            aria-haspopup="dialog"
            @click="emit('action', rename)"
          >
            <Icon :name="rename.icon" :size="16" />
          </button>
          <button
            ref="closeButton"
            :class="iconButton"
            aria-label="Close conversation panel"
            @click="emit('close')"
          >
            <Icon :name="X" :size="17" />
          </button>
        </ConversationSummary>
        <div class="mt-3.5 flex gap-0.5 rounded-[13px] bg-variant p-1" role="group" aria-label="Panel sections">
          <button
            v-for="option in tabs"
            :key="option.value"
            type="button"
            class="flex min-h-9 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[10px] px-2 text-[13px] font-semibold transition-colors phone:min-h-11"
            :class="tab === option.value ? 'bg-surface text-ink shadow-card' : 'text-muted hover:text-ink'"
            :aria-label="option.count ? `${option.label}: ${option.count}` : option.label"
            :aria-pressed="tab === option.value"
            @click="tab = option.value"
          >
            {{ option.label }}
            <span v-if="option.count" class="font-medium tabular-nums text-muted">{{ option.count }}</span>
          </button>
        </div>
      </template>
    </header>
    <div v-show="!page && tab === 'overview'" class="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto overscroll-contain px-4 pb-4">
      <div v-if="tiles.length" class="grid shrink-0 auto-cols-fr grid-flow-col gap-1.5">
        <button
          v-for="item in tiles"
          :key="item.id"
          class="press flex min-h-15 min-w-0 flex-col items-center justify-center gap-1.5 rounded-[14px] bg-canvas px-1 py-2 text-xs font-semibold hover:bg-hover disabled:opacity-60"
          :class="{ 'text-danger': item.danger }"
          :aria-label="item.label"
          :aria-description="item.hint"
          :title="item.hint || item.label"
          :aria-haspopup="item.dialog ? 'dialog' : undefined"
          :data-conversation-action="item.id"
          :disabled="item.disabled"
          @click="emit('action', item)"
        >
          <Icon :name="item.icon" :size="17" />
          <span class="max-w-full truncate">{{ item.tile }}</span>
        </button>
      </div>
      <RouterLink v-if="requester" :to="chatPath({ id: requester.chatId })" class="flex shrink-0 items-center gap-3 rounded-[14px] bg-inset p-3 text-sm wrap-anywhere hover:bg-hover">
        <Icon :name="CornerDownRight" class="shrink-0 text-answer" :size="17" />
        <span><span class="block text-xs text-answer">Delegated by</span>{{ requester.title || 'New conversation' }}</span>
      </RouterLink>
      <section v-if="plan && progress" class="shrink-0" aria-label="Plan">
        <header class="mb-1 flex items-baseline justify-between gap-3">
          <h3 class="m-0! text-sm! font-bold!">
            Plan
          </h3>
          <span class="text-xs tabular-nums text-muted">{{ progress.done }} of {{ progress.total }}</span>
        </header>
        <PlanSteps :steps="plan.steps" />
      </section>
      <SubagentBar
        v-if="agents.length"
        :agents="agents"
        :groupable="groupable"
        :active="active"
        :selected="selected"
        @open="(id, opener) => emit('openAgent', id, opener)"
      />
      <button
        v-if="summary.context"
        class="-mx-1.5 block shrink-0 rounded-xl px-1.5 py-1.5 text-left hover:bg-hover"
        data-testid="context-usage"
        @click="navigate('context', $event)"
      >
        <span class="flex items-baseline justify-between gap-3">
          <span class="font-heading text-sm font-bold">Context</span><span class="text-xs tabular-nums text-muted">{{ summary.context.short }}</span>
        </span>
        <span v-if="summary.context.percent !== null" class="mt-2.5 block h-1.5 overflow-hidden rounded-full bg-variant" aria-hidden="true">
          <span class="block h-full rounded-full" :class="summary.context.percent >= 85 ? 'bg-coral' : 'bg-accent'" :style="{ width: `${summary.context.percent}%` }" />
        </span>
      </button>
      <section v-if="node || project" class="shrink-0" aria-label="Runs on">
        <h3 class="mt-0! mb-1! text-sm! font-bold!">
          Runs on
        </h3>
        <PanelRow
          v-if="node"
          :icon="Server"
          :label="node.nodeName"
          :hint="node.relevant ? node.status.label : undefined"
          :trailing="node.relevant ? ChevronRight : undefined"
          :disabled="!node.relevant"
          aria-label="Execution machine"
          :aria-description="[node.nodeName, node.status.label].filter(Boolean).join(' · ')"
          @click="navigate('execution', $event)"
        />
        <PanelRow
          v-if="project"
          :icon="FolderGit2"
          :label="project"
          :hint="repository ? 'Project on GitHub' : 'Project'"
          :href="repository || undefined"
          :plain="!repository"
          :trailing="repository ? ArrowUpRight : undefined"
          :aria-label="repository ? `Open ${project} on GitHub` : undefined"
          @click="repository && analytics.track('project_repository_opened')"
        />
      </section>
      <section class="shrink-0" aria-label="More">
        <h3 class="mt-0! mb-1! text-sm! font-bold!">
          More
        </h3>
        <SideQuestionButton
          v-if="sideQuestions"
          ref="sideButton"
          :indicator="sideQuestions"
          @click="emit('askSide')"
          @move-focus="closeButton?.focus({ preventScroll: true })"
        />
        <div data-testid="panel-actions">
          <PanelRow
            v-for="item in rows"
            :key="item.id"
            :icon="item.icon"
            :label="item.label"
            :hint="item.hint"
            :danger="item.danger"
            :disabled="item.disabled"
            :aria-label="item.label"
            :aria-description="item.hint"
            :aria-haspopup="item.dialog ? 'dialog' : undefined"
            :data-conversation-action="item.id"
            @click="emit('action', item)"
          />
        </div>
      </section>
    </div>
    <section v-if="!page && tab === 'files'" class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-4" aria-label="Artifacts">
      <PanelRow
        v-for="file in files"
        :key="file.id"
        :icon="artifactIcon(file)"
        :label="file.name"
        :hint="`${fileSize(file.size)} · ${clock.format(file.createdAt)}`"
        :mark="/\.pdf$/i.test(file.name) ? 'bg-danger-surface text-danger' : /\.(?:csv|xlsx)$/i.test(file.name) ? 'bg-success/10 text-success' : 'bg-soft text-accent'"
        :trailing="ArrowUpRight"
        :title="file.title"
        @click="emit('files', file.id)"
      >
        <span class="block truncate">{{ file.name }}</span>
      </PanelRow>
      <button
        v-if="files.length"
        type="button"
        class="mt-2 min-h-11 w-full rounded-xl text-sm font-semibold text-accent hover:bg-hover"
        @click="emit('files')"
      >
        Open the gallery
      </button>
      <p v-else class="px-4 py-10 text-center text-sm text-muted">
        Files your agent delivers appear here.
      </p>
    </section>
    <template v-if="!page && tab === 'messages'">
      <label class="mx-4 mb-2 flex flex-row! shrink-0 items-center gap-2 rounded-[13px] border border-line bg-inset px-3 text-muted focus-within:ring-1 focus-within:ring-accent">
        <Icon :name="Search" :size="15" />
        <input
          v-model="query"
          type="search"
          aria-label="Search by prompt or time"
          :placeholder="prompts.length ? `Search your ${prompts.length}${more ? '+' : ''} ${prompts.length === 1 && !more ? 'message' : 'messages'}` : 'Search your messages'"
          class="h-10 min-w-0 flex-1 border-0! bg-transparent! px-0! text-sm text-ink outline-none! shadow-none!"
        >
      </label>
      <div data-testid="panel-prompts" class="min-h-16 flex-1 overflow-y-auto overscroll-contain px-4">
        <section
          v-for="[date, promptsOnDay] in groups"
          :key="date"
          :aria-label="date"
          class="mb-3"
        >
          <p class="mx-0! mt-2! mb-1! text-xs font-semibold text-muted">
            {{ date }}
          </p>
          <button
            v-for="prompt in promptsOnDay"
            :key="prompt.key"
            class="group relative -mx-1 flex min-h-11 w-[calc(100%+8px)] flex-col gap-1 rounded-xl py-2.5 pr-2.5 pl-6 text-left text-sm leading-5 transition-colors hover:bg-hover focus-visible:-outline-offset-2"
            :class="chosen === prompt.key && 'bg-soft'"
            :aria-current="chosen === prompt.key ? 'true' : undefined"
            @click="chosen = prompt.key; emit('jump', prompt.key)"
          >
            <span aria-hidden="true" class="absolute top-[17px] left-2.5 size-1.5 rounded-full group-hover:bg-accent" :class="chosen === prompt.key ? 'bg-accent' : 'bg-control'" />
            <span class="line-clamp-3 min-w-0 wrap-anywhere">{{ reviewPreview(prompt.label) }}</span>
            <time class="text-xs tabular-nums text-muted">{{ clock.format(prompt.time) }}</time>
          </button>
        </section>
        <p v-if="!groups.size" class="px-2 py-4 text-sm text-muted">
          {{ query ? 'No matching prompts loaded.' : 'No prompts loaded.' }}
        </p>
        <button
          v-if="more"
          class="min-h-11 w-full text-sm font-medium text-accent"
          :disabled="loading"
          @click="emit('load')"
        >
          {{ loading ? 'Loading…' : error ? 'Retry loading older prompts' : 'Load older prompts' }}
        </button>
      </div>
      <button class="flex min-h-12 shrink-0 items-center justify-center gap-2 border-t border-line text-sm font-medium text-accent hover:bg-hover" @click="chosen = ''; emit('latest')">
        <Icon :name="ArrowDown" :size="16" />Latest messages
      </button>
    </template>
    <div v-if="page" :key="page" class="panel-page flex min-h-0 flex-1 flex-col overflow-y-auto">
      <h2 class="mx-4! mt-0! mb-4! shrink-0 text-xl! font-bold! capitalize">
        {{ page }}
      </h2>
      <div v-if="page === 'execution'" ref="executionHost" class="min-h-0 overflow-auto overscroll-contain px-4 pb-5" />
      <div v-else-if="summary.context" class="min-h-0 overflow-auto px-4 pb-5 text-sm">
        <p>{{ summary.context.label }}</p>
        <p v-for="line in summary.context.details" :key="line" class="mt-3 text-muted">
          {{ line }}
        </p>
      </div>
    </div>
  </div>
</template>

<style scoped>
@media (prefers-reduced-motion: no-preference) {
  .panel-page {
    animation: enter 150ms ease-out;
  }
  @keyframes enter {
    from { opacity: 0; transform: translateX(12px); }
  }
}
</style>
