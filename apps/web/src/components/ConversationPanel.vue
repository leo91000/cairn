<script setup lang="ts">
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import type { Chat } from '../../../../packages/contracts/chats'
import type { ActivityArtifact } from '../activity'
import type { IconName } from '../icons'
import type { SideQuestionIndicator } from '../side-questions'
import type NodeExecution from './NodeExecution.vue'
import {
  computed,
  nextTick,
  onBeforeUpdate,
  onMounted,
  ref,
  watch,
} from 'vue'
import { fileSize } from '../../../../packages/contracts/artifacts'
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
  Files,
  FolderGit2,
  ListFilter,
  PanelRight,
  Search,
  Server,
  Settings2,
  X,
} from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { iconButton } from '../ui'
import { chatPath } from '../workspace-links'
import ConversationSummary from './ConversationSummary.vue'
import Icon from './Icon.vue'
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
  run: (anchor?: HTMLElement) => void
}

const props = defineProps<{
  actions: ConversationAction[]
  summary: InstanceType<typeof ConversationSummary>['$props']
  requester?: Chat['requester']
  docked: boolean
  prompts: { key: string, label: string, time: number }[]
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

const view = ref<'home' | 'prompts' | 'actions' | 'execution' | 'context'>('home')
defineExpose({ focusSideQuestions, home: computed(() => view.value === 'home') })
const backButton = ref<HTMLButtonElement>()
const executionHost = ref<HTMLElement>()
let opener: HTMLElement | null = null

async function navigate(to: typeof view.value, event: MouseEvent) {
  opener = event.currentTarget as HTMLElement
  view.value = to
  await nextTick()
  backButton.value?.focus({ preventScroll: true })
}

async function back() {
  if (view.value === 'home') {
    emit('close')
    return
  }

  view.value = 'home'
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
  if (!relevant && view.value === 'execution')
    void back()
})
const swipe = drawerSwipe((direction) => {
  if (direction === 'right' && !props.docked)
    void back()
})
const rename = computed(() => props.actions.find(item => item.id === 'rename'))
const share = computed(() => props.actions.find(item => item.id === 'share'))
const management = computed(() => {
  const items = props.actions.filter(item => item.id !== 'share' && item.id !== 'rename')
  const conversation = ['fork', 'compact']
  return [
    { title: 'Conversation', items: items.filter(item => conversation.includes(item.id)) },
    { title: 'Environment', items: items.filter(item => !conversation.includes(item.id) && !item.danger) },
    { title: '', items: items.filter(item => item.danger) },
  ].filter(group => group.items.length)
})
const query = ref('')
const chosen = ref('')
const repository = computed(() => githubRepositoryUrl(props.origin ?? ''))
const day = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })
const clock = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const groups = computed(() => {
  const term = query.value.trim().toLocaleLowerCase()
  const matches = props.prompts.filter(prompt => !term || prompt.label.toLocaleLowerCase().includes(term) || clock.format(prompt.time).includes(term))
  return Map.groupBy(matches.reverse(), prompt => day.format(prompt.time))
})

// An incoming turn can disable the focused action while the panel stays open.
onBeforeUpdate(() => {
  const active = document.activeElement
  if (!(active instanceof HTMLButtonElement) || !active.dataset.conversationAction || !active.closest('[data-testid="conversation-panel"]'))
    return
  const next = props.actions.find(item => item.id === active.dataset.conversationAction)
  if (!next || next.disabled)
    closeButton.value?.focus()
})

onMounted(() => {
  if (props.docked)
    closeButton.value?.focus({ preventScroll: true })
})
</script>

<template>
  <div
    class="conversation-tools flex min-h-0 flex-1 flex-col text-ink"
    data-testid="conversation-panel"
    v-on="swipe"
    @keydown.esc.stop.prevent="back"
  >
    <div class="flex h-15 shrink-0 items-center justify-between pl-5 pr-2">
      <button
        v-if="view !== 'home'"
        ref="backButton"
        class="flex min-h-11 items-center gap-2 text-sm text-muted hover:text-ink"
        @click="back"
      >
        <Icon :name="ArrowLeft" :size="16" /> Conversation
      </button>
      <div v-else-if="project" class="flex min-w-0 items-center gap-2 text-sm font-semibold text-accent">
        <Icon :name="FolderGit2" :size="16" class="shrink-0 text-muted" />
        <span class="min-w-0 truncate" :title="project">{{ project }}</span>
        <a
          v-if="repository"
          :href="repository"
          target="_blank"
          rel="noopener noreferrer"
          class="flex min-h-11 shrink-0 items-center gap-1 px-2 text-sm hover:underline"
          @click="analytics.track('project_repository_opened')"
        >GitHub <Icon :name="ArrowUpRight" :size="16" /></a>
      </div>
      <strong v-else class="flex items-center gap-2.5 text-base font-semibold">
        <Icon :name="requester ? CornerDownRight : PanelRight" :class="requester ? 'text-answer' : 'text-muted'" :size="17" />{{ requester ? 'Delegated task' : 'Conversation' }}
      </strong>
      <button
        ref="closeButton"
        :class="iconButton"
        aria-label="Close conversation panel"
        @click="emit('close')"
      >
        <Icon :name="X" :size="17" />
      </button>
    </div>
    <div v-show="view === 'home'" class="flex min-h-0 flex-col overflow-y-auto overscroll-contain px-4 pb-4 phone:gap-1">
      <ConversationSummary class="shrink-0" v-bind="summary" @context="navigate('context', $event)">
        <button
          v-if="rename"
          :class="iconButton"
          :aria-label="rename.label"
          :data-conversation-action="rename.id"
          aria-haspopup="dialog"
          @click="emit('action', rename)"
        >
          <Icon :name="rename.icon" :size="17" />
        </button>
      </ConversationSummary>
      <RouterLink v-if="requester" :to="chatPath({ id: requester.chatId })" class="my-1 flex shrink-0 items-center gap-3 rounded-xl bg-inset p-3 text-sm wrap-anywhere hover:bg-hover">
        <Icon :name="CornerDownRight" class="shrink-0 text-answer" :size="17" />
        <span><span class="block text-xs text-answer">Delegated by</span>{{ requester.title || 'New conversation' }}</span>
      </RouterLink>
      <button
        v-if="share"
        class="mb-4 flex min-h-11 shrink-0 items-center justify-center gap-2 rounded-xl border border-line text-sm font-medium hover:bg-hover"
        aria-haspopup="dialog"
        :data-conversation-action="share.id"
        @click="emit('action', share)"
      >
        <Icon :name="share.icon" :size="17" />{{ share.label }}
      </button>
      <div class="border-t border-line" />
      <button class="flex min-h-14 shrink-0 items-center gap-3 rounded-xl px-2 text-sm font-medium hover:bg-hover" @click="navigate('prompts', $event)">
        <Icon :name="ListFilter" class="text-muted" :size="18" />Go to prompt
        <span class="ml-auto rounded-lg bg-inset px-2 py-1 text-xs tabular-nums text-muted">{{ prompts.length }}{{ more ? '+' : '' }}</span>
        <Icon :name="ChevronRight" class="text-muted" :size="14" />
      </button>
      <SideQuestionButton
        v-if="sideQuestions"
        ref="sideButton"
        :indicator="sideQuestions"
        @click="emit('askSide')"
        @move-focus="closeButton?.focus({ preventScroll: true })"
      />
      <SubagentBar
        v-if="agents.length"
        :agents="agents"
        :groupable="groupable"
        :active="active"
        :selected="selected"
        @open="(id, opener) => emit('openAgent', id, opener)"
      />
      <section v-if="files.length" aria-label="Artifacts" class="mt-3 shrink-0 border-t border-line pt-2">
        <button
          class="flex min-h-11 w-full items-center gap-2.5 rounded-xl px-1 text-base font-semibold hover:bg-hover"
          :aria-label="`Files: ${files.length}`"
          @click="emit('files')"
        >
          <Icon :name="Files" class="text-muted" :size="16" />Artifacts
          <span class="ml-auto text-xs font-medium text-accent">View all · {{ files.length }}</span>
          <Icon :name="ChevronRight" class="text-muted" :size="14" />
        </button>
        <button
          v-for="file in files.slice(0, 3)"
          :key="file.id"
          class="flex min-h-14 w-full items-center gap-3 rounded-xl px-1 text-left hover:bg-hover"
          :title="file.title"
          @click="emit('files', file.id)"
        >
          <span
            class="grid h-10 w-9 shrink-0 place-items-center rounded-xl"
            :class="/\.pdf$/i.test(file.name) ? 'bg-danger-surface text-danger' : /\.(?:csv|xlsx)$/i.test(file.name) ? 'bg-success/10 text-success' : 'bg-soft text-accent'"
          >
            <Icon :name="artifactIcon(file)" :size="19" />
          </span>
          <span class="min-w-0 flex-1 text-sm font-medium"><span class="block truncate">{{ file.name }}</span><span class="block text-xs text-muted">{{ fileSize(file.size) }}</span></span>
          <Icon :name="ArrowUpRight" :size="17" class="text-muted" />
        </button>
      </section>
      <button
        v-if="node"
        class="flex min-h-14 shrink-0 items-center gap-3 rounded-xl px-2 text-sm font-medium hover:bg-hover"
        aria-label="Execution node"
        :aria-description="[node.nodeName, node.status.label].filter(Boolean).join(' · ')"
        :disabled="!node.relevant"
        @click="navigate('execution', $event)"
      >
        <Icon :name="Server" class="shrink-0 text-muted" :size="18" />
        <span class="min-w-0 flex-1 text-left"><span class="block text-xs text-muted">Execution node</span><span class="block wrap-anywhere">{{ node.nodeName }}</span><span v-if="node.relevant" class="block text-xs text-muted">{{ node.status.label }}</span></span>
        <Icon
          v-if="node.relevant"
          :name="ChevronRight"
          class="shrink-0 text-muted"
          :size="14"
        />
      </button>
      <button class="flex min-h-14 shrink-0 items-center gap-3 rounded-xl px-2 text-sm font-medium hover:bg-hover" @click="navigate('actions', $event)">
        <Icon :name="Settings2" :size="18" class="text-muted" />Actions
        <Icon :name="ChevronRight" class="ml-auto text-muted" :size="14" />
      </button>
    </div>
    <div v-if="view !== 'home'" :key="view" class="panel-page flex min-h-0 flex-1 flex-col overflow-y-auto">
      <h2 class="mx-5! mt-0! mb-4! shrink-0 text-xl! font-semibold capitalize">
        {{ view }}
      </h2>
      <template v-if="view === 'prompts'">
        <label class="mx-5 mb-2 flex flex-row! shrink-0 items-center gap-2 rounded-xl border border-line bg-inset px-3 text-muted focus-within:ring-1 focus-within:ring-accent">
          <Icon :name="Search" :size="15" />
          <input
            v-model="query"
            type="search"
            aria-label="Search by prompt or time"
            placeholder="Search by prompt or time"
            class="h-10 min-w-0 flex-1 border-0! bg-transparent! px-0! text-sm text-ink outline-none! shadow-none!"
          >
        </label>
        <div data-testid="panel-prompts" class="min-h-16 flex-1 px-4 overflow-y-auto overscroll-contain">
          <section v-for="[date, promptsOnDay] in groups" :key="date">
            <div class="flex items-center gap-3 px-2 py-2 text-[11px] font-medium text-muted">
              {{ date }}
              <span class="h-px flex-1 bg-line" />
            </div>
            <button
              v-for="prompt in promptsOnDay"
              :key="prompt.key"
              class="group relative flex min-h-11 w-full items-start gap-3 rounded-xl py-3 pl-7 pr-2.5 text-left text-sm leading-5 transition-colors hover:bg-hover focus-visible:-outline-offset-2"
              :class="chosen === prompt.key && 'bg-soft text-accent'"
              :aria-current="chosen === prompt.key ? 'true' : undefined"
              @click="chosen = prompt.key; emit('jump', prompt.key)"
            >
              <span aria-hidden="true" class="absolute left-3 top-0 h-full w-px bg-line group-last:h-[22px]" />
              <span aria-hidden="true" class="absolute left-[9px] top-[19px] size-[7px] rounded-full group-hover:bg-accent" :class="chosen === prompt.key ? 'bg-accent ring-4 ring-accent/12' : 'bg-muted/50'" />
              <span class="line-clamp-3 min-w-0 flex-1 wrap-anywhere">{{ prompt.label }}</span>
              <time class="text-[11px] tabular-nums text-muted">{{ clock.format(prompt.time) }}</time>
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
        <button class="flex min-h-12 shrink-0 items-center justify-center gap-2 border-t border-line text-sm text-accent hover:bg-hover" @click="chosen = ''; emit('latest')">
          <Icon :name="ArrowDown" :size="16" />Latest messages
        </button>
      </template>
      <div v-else-if="view === 'execution'" ref="executionHost" class="min-h-0 overflow-auto overscroll-contain px-5 pb-5" />
      <div v-else-if="view === 'context' && summary.context" class="min-h-0 overflow-auto px-5 pb-5 text-sm">
        <p>{{ summary.context.label }}</p>
        <p v-for="line in summary.context.details" :key="line" class="mt-3 text-muted">
          {{ line }}
        </p>
      </div>
      <div v-else-if="view === 'actions'" data-testid="panel-actions" class="min-h-0 overflow-auto overscroll-contain px-4 pb-4">
        <section v-for="group in management" :key="group.title" class="mb-4">
          <h3 v-if="group.title" class="mb-1! px-2 text-xs! font-medium text-muted">
            {{ group.title }}
          </h3>
          <button
            v-for="item in group.items"
            :key="item.id"
            :aria-label="item.label"
            :data-conversation-action="item.id"
            :aria-description="item.hint"
            :aria-haspopup="item.dialog ? 'dialog' : undefined"
            :class="{ 'mt-3 border-t border-line text-danger': item.danger }"
            :disabled="item.disabled"
            class="flex min-h-13 w-full items-center gap-3 rounded-xl px-2 py-2 text-left text-sm hover:bg-hover disabled:opacity-60"
            @click="emit('action', item)"
          >
            <Icon :name="item.icon" :size="16" />
            <span>{{ item.label }}<span v-if="item.hint" class="block text-xs text-muted">{{ item.hint }}</span></span>
          </button>
        </section>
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
