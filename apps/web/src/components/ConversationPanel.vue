<script setup lang="ts">
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import type { Chat } from '../../../../packages/contracts/chats'
import type { ActivityArtifact } from '../activity'
import type { IconName } from '../icons'
import type { SideQuestionIndicator } from '../side-questions'
import type NodeExecution from './NodeExecution.vue'
import {
  computed,
  onBeforeUpdate,
  onMounted,
  ref,
} from 'vue'
import { fileSize } from '../../../../packages/contracts/artifacts'
import { analytics } from '../analytics'
import { drawerSwipe } from '../conversation-drawers'
import { artifactIcon } from '../deliverables'
import {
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
import { projectEditorUrl } from '../project-editor'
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
  load: []
  jump: [key: string]
}>()
const closeButton = ref<HTMLButtonElement>()
const sideButton = ref<InstanceType<typeof SideQuestionButton>>()

function focusSideQuestions() {
  const target = sideButton.value?.button ?? closeButton.value
  focusAndReveal(target)
}

defineExpose({ focusSideQuestions })
const swipe = drawerSwipe((direction) => {
  if (direction === 'right' && !props.docked)
    emit('close')
})
const rename = computed(() => props.actions.find(item => item.id === 'rename'))
const shortcuts: Record<string, string> = { share: 'Share', fullscreen: 'Fullscreen' }
const quick = computed(() => props.actions.filter(item => shortcuts[item.id]))
const management = computed(() => props.actions.filter(item => !shortcuts[item.id] && item.id !== 'rename'))
const expanded = ref(false)
const query = ref('')
const chosen = ref('')
const editor = computed(() => projectEditorUrl(props.origin ?? ''))
const day = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })
const clock = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const groups = computed(() => {
  const term = query.value.trim().toLocaleLowerCase()
  const matches = props.prompts.filter(prompt => !term || prompt.label.toLocaleLowerCase().includes(term))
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
    @keydown.esc.stop.prevent="emit('close')"
  >
    <div class="flex h-15 shrink-0 items-center justify-between pl-5 pr-2">
      <div v-if="project" class="flex min-w-0 items-center gap-2 text-sm font-semibold text-accent">
        <Icon :name="FolderGit2" :size="16" class="shrink-0 text-muted" />
        <span class="min-w-0 truncate" :title="project">{{ project }}</span>
        <a
          v-if="editor"
          :href="editor"
          target="_blank"
          rel="noopener noreferrer"
          title="Open GitHub repository in VS Code for the Web"
          class="grid size-9 shrink-0 place-items-center rounded-full hover:bg-hover"
          aria-label="VS Code Web"
          @click="analytics.track('project_editor_opened')"
        ><Icon :name="ArrowUpRight" :size="16" /></a>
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
    <div class="flex min-h-0 flex-col overflow-y-auto overscroll-contain px-4 pb-4 phone:gap-1">
      <ConversationSummary class="shrink-0" v-bind="summary">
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
      <div v-if="quick.length" class="mb-3 flex shrink-0 gap-2 border-b border-line pb-4">
        <button
          v-for="item in quick"
          :key="item.id"
          :aria-label="item.label"
          :data-conversation-action="item.id"
          :aria-haspopup="item.dialog ? 'dialog' : undefined"
          class="flex min-h-11 min-w-0 flex-1 items-center justify-center gap-2 rounded-2xl border border-line bg-surface/50 text-sm font-medium hover:bg-hover"
          @click="emit('action', item)"
        >
          <Icon :name="item.icon" :size="17" />{{ shortcuts[item.id] }}
        </button>
      </div>
      <button
        class="flex min-h-14 shrink-0 items-center gap-2.5 rounded-xl px-1 text-base font-medium hover:bg-hover"
        :aria-expanded="expanded"
        @click="expanded = !expanded"
      >
        <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-soft text-accent"><Icon :name="ListFilter" :size="18" /></span>Go to prompt
        <span class="ml-auto text-xs tabular-nums text-muted">{{ prompts.length }}{{ more ? '+' : '' }}</span>
        <Icon
          :name="ChevronRight"
          class="text-muted motion-safe:transition-transform"
          :class="{ 'rotate-90': expanded }"
          :size="14"
        />
      </button>
      <Transition enter-active-class="motion-safe:transition motion-safe:duration-200" enter-from-class="opacity-0 -translate-y-1">
        <div v-if="expanded" class="flex min-h-32 flex-col" data-testid="panel-prompts">
          <label v-if="prompts.length > 5 || more || query" class="mx-1 mb-2 flex flex-row! shrink-0 items-center gap-2 rounded-xl border border-line bg-inset px-3 text-muted focus-within:ring-1 focus-within:ring-accent">
            <Icon :name="Search" :size="15" />
            <input
              v-model="query"
              type="search"
              aria-label="Filter prompts"
              placeholder="Filter prompts"
              class="h-10 min-w-0 flex-1 border-0! bg-transparent! px-0! text-sm text-ink outline-none! shadow-none!"
            >
          </label>
          <div class="min-h-12 overflow-y-auto overscroll-contain">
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
                <span class="text-[11px] tabular-nums text-muted">{{ clock.format(prompt.time) }}</span>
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
        </div>
      </Transition>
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
      <div class="mt-auto shrink-0 pt-3" />
      <button
        v-if="node"
        class="flex min-h-14 shrink-0 items-center gap-2.5 rounded-xl px-1 text-base font-medium hover:bg-hover"
        aria-label="Execution node"
        :aria-description="[node.nodeName, node.status.label].filter(Boolean).join(' · ')"
        :disabled="!node.relevant"
        :aria-haspopup="node.relevant ? 'dialog' : undefined"
        @click="node.show($event.currentTarget as HTMLElement)"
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
      <details class="group mt-2 shrink-0 border-t border-line pt-1">
        <summary class="flex min-h-11 cursor-pointer list-none items-center gap-2.5 rounded-xl px-2 text-sm font-medium hover:bg-hover">
          <Icon :name="Settings2" :size="16" class="text-muted" />Manage conversation
          <Icon :name="ChevronRight" class="ml-auto text-muted group-open:rotate-90" :size="14" />
        </summary>
        <button
          v-for="item in management"
          :key="item.id"
          :aria-label="item.label"
          :data-conversation-action="item.id"
          :aria-description="item.hint"
          :aria-haspopup="item.dialog ? 'dialog' : undefined"
          :class="{ 'text-danger': item.danger }"
          :disabled="item.disabled"
          class="flex min-h-11 w-full items-center gap-2.5 rounded-xl px-2 py-2 text-left text-sm hover:bg-hover disabled:opacity-60"
          @click="emit('action', item)"
        >
          <Icon :name="item.icon" :size="16" />
          <span>{{ item.label }}<span v-if="item.hint" class="block text-xs text-muted">{{ item.hint }}</span></span>
        </button>
      </details>
    </div>
  </div>
</template>

<style scoped>
.conversation-tools {
  background: linear-gradient(160deg, color-mix(in srgb, var(--color-accent) 10%, transparent), transparent 35%);
}
</style>
