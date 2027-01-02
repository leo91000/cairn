<script setup lang="ts">
import type { IconName } from '../icons'
import type { FilItem } from '../signal'

import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { canStartChatAs, state } from '../api'
import { chatList } from '../chat-list'
import { matchedText, paletteRunsHighlightedCommand, paletteStartsTask } from '../command-palette-keys'
import { guardChatInput } from '../guard-chat-input'
import {
  ArrowUp,
  BookOpen,
  Box,
  CalendarClock,
  FolderGit2,
  Inbox,
  Keyboard,
  Moon,
  Plug,
  Plus,
  Puzzle,
  Robot,
  Search,
  Settings,
  X,
  Zap,
} from '../icons'
import {
  filConversationBack,
  focusAndReveal,
  focusIsUnclaimed,
  focusResponsiveControl,
  menuTrigger,
  responsiveNavKey,
} from '../navigation-focus'
import { modifier } from '../shortcuts'
import { skillPath, skillTitle } from '../skills'
import { setThemePreference, themePreference } from '../theme'
import { shortAge } from '../time'
import { chatPath } from '../workspace-links'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

const props = defineProps<{
  unread: FilItem[]
  /** The agent of the message already being prepared, which receives the words given as a task. */
  agentId?: string
  /** The message being prepared is on its way: new work waits until it has left. */
  sending?: boolean
}>()
const emit = defineEmits<{
  close: []
  shortcuts: []
  organize: [query: string]
  navigate: [to: string, keyboard: boolean, opener: HTMLElement | null]
  create: [text: string, keyboard: boolean, opener: HTMLElement | null]
  createForAgent: [agentId: string, keyboard: boolean, opener: HTMLElement | null]
}>()
const dialog = ref<HTMLDialogElement>()
const input = ref<HTMLInputElement>()
const list = ref<HTMLElement>()
const query = ref('')
const active = ref(0)

type Command = {
  id: string
  group: string
  label: string
  hint?: string
  icon?: IconName
  avatar?: { name: string, key: string, working?: boolean }
  keys?: string[]
  keywords?: string
  /** Its age, shown at the end of the row. */
  at?: number
} & ({ to: string } | { create: string } | { createForAgent: string } | { run: () => void })

const starting = computed(() => props.agentId)
const startingName = computed(() => starting.value === MAIN_AGENT_ID ? 'the main agent' : state.agents.find(agent => agent.id === starting.value)?.name ?? 'your agent')

const actions = computed<Command[]>(() => {
  const items: Command[] = [
    {
      id: 'new',
      group: 'Do',
      label: 'New conversation',
      icon: Plus,
      keys: ['C'],
      create: '',
    },
    {
      id: 'fil',
      group: 'Go to',
      label: 'Go to the Fil',
      hint: 'What needs you, what is at work, what finished',
      icon: Inbox,
      keys: ['G', 'F'],
      to: '/',
    },
    {
      id: 'agents',
      group: 'Go to',
      label: 'Go to Agents',
      hint: 'Who works here, and what they may use',
      icon: Robot,
      keys: ['G', 'A'],
      to: '/agents',
    },
    {
      id: 'rules',
      group: 'Go to',
      label: 'Go to Rules',
      hint: 'Work that starts by itself',
      icon: Zap,
      keys: ['G', 'R'],
      to: '/rules',
    },
    {
      id: 'space',
      group: 'Go to',
      label: 'Go to Space',
      hint: state.installationRole === 'owner' ? 'Projects, connections, machines and skills' : 'Projects and skills',
      icon: Box,
      keys: ['G', 'P'],
      to: '/projects',
    },
    {
      id: 'settings',
      group: 'Go to',
      label: 'Go to Settings',
      hint: 'Account, installation, security',
      icon: Settings,
      keys: ['G', 'S'],
      keywords: 'atelier notifications appearance password',
      to: '/settings',
    },
    {
      id: 'schedule-agent',
      group: 'Do',
      label: 'Schedule an agent',
      hint: 'A task at a time you choose',
      icon: CalendarClock,
      keywords: 'task schedule',
      to: '/rules?schedule=1',
    },
    {
      id: 'theme',
      group: 'Do',
      label: themePreference.value === 'dark' ? 'Switch to the light theme' : 'Switch to the dark theme',
      hint: 'Setting · Appearance',
      icon: Moon,
      keywords: 'appearance dark light theme',
      run: () => setThemePreference(themePreference.value === 'dark' ? 'light' : 'dark'),
    },
    {
      id: 'connections',
      group: 'Go to',
      label: 'Connections',
      hint: 'Accounts, plugins and MCP servers',
      icon: Plug,
      keywords: 'codex claude opencode antigravity gemini google acp mistral vibe kiro grok xai accounts plugins mcp servers',
      to: '/connections',
    },
    {
      id: 'plugins',
      group: 'Go to',
      label: 'Plugins',
      hint: 'Services added to Cairn',
      icon: Puzzle,
      keywords: '1password secrets discord github bots packages',
      to: '/plugins',
    },
    {
      id: 'keys',
      group: 'Do',
      label: 'Keyboard shortcuts',
      icon: Keyboard,
      keys: ['?'],
      run: () => emit('shortcuts'),
    },
  ]
  return state.installationRole === 'member'
    ? items.filter(item => !['connections', 'plugins'].includes(item.id))
    : items
})

const recentChats = computed(() => chatList.value.toSorted((a, b) => b.updatedAt - a.updatedAt))

function conversationCommands(limit = Number.POSITIVE_INFINITY) {
  const items: Command[] = []
  const needs = new Set(props.unread.map(item => item.key))
  for (const chat of recentChats.value) {
    if (needs.has(`chat:${chat.id}`))
      continue
    items.push({
      id: `chat-${chat.id}`,
      group: 'Conversations',
      label: chat.title || 'New conversation',
      hint: [chat.status === 'running' && 'At work', chat.agentName, chat.projectName].filter(Boolean).join(' · '),
      avatar: { name: chat.agentName, key: chat.agentId, working: chat.status === 'running' },
      at: chat.updatedAt,
      to: chatPath(chat),
    })
    if (items.length === limit)
      break
  }

  return items
}

// Only build the full search index once the user enters a query.
const commands = computed<Command[]>(() => {
  const items = [...actions.value]
  for (const item of props.unread) {
    items.push({
      id: `need-${item.key}`,
      group: 'To read',
      label: item.title,
      hint: item.preview || item.subtitle,
      avatar: { name: item.agent, key: item.agentKey },
      to: item.to,
    })
  }

  for (const chat of conversationCommands())
    items.push(chat)

  // Members start conversations only with the agents they may use.
  for (const agent of state.agents.filter(agent => canStartChatAs(agent.id))) {
    items.push({
      id: `agent-${agent.id}`,
      group: 'Agents',
      label: `New conversation with ${agent.name}`,
      hint: agent.description,
      avatar: { name: agent.name, key: agent.id },
      createForAgent: agent.id,
    })
  }

  for (const project of state.projects) {
    items.push({
      id: `project-${project.id}`,
      group: 'Projects',
      label: project.name,
      hint: 'Project',
      icon: FolderGit2,
      to: `/projects/${project.id}`,
    })
  }

  for (const skill of state.skills) {
    items.push({
      id: `skill-${skill.scope}-${skill.name}`,
      group: 'Skills',
      label: skillTitle(skill),
      hint: skill.description,
      icon: BookOpen,
      to: skillPath(skill),
    })
  }

  return items
})

function score(command: Command, text: string, matchWord: boolean) {
  const label = command.label.toLowerCase()
  if (label.startsWith(text))
    return 100
  if (matchWord && label.split(/\s+/).some(word => word.replace(/\W/g, '').startsWith(text)))
    return 80
  if (label.includes(text))
    return 60
  if ((command.hint ?? '').toLowerCase().includes(text))
    return 40
  return (command.keywords ?? '').toLowerCase().includes(text) ? 20 : 0
}

// The words typed can also be work: the agent the composer would choose receives them, if any is usable.
const task = computed<Command | null>(() => {
  const text = query.value.trim()
  return text && starting.value
    ? {
        id: 'ask',
        group: 'Give as a task',
        label: `Give “${text}” to ${startingName.value}`,
        icon: ArrowUp,
        create: text,
      }
    : null
})

const results = computed(() => {
  const text = query.value.trim().toLowerCase()
  if (!text)
    return [...actions.value.slice(0, 6), ...conversationCommands(5)]

  // A sanitized word cannot contain a space or punctuation. Keep only the
  // first screen of each score, preserving the original order of ties.
  const matchWord = !/\W/.test(text)
  const buckets: Command[][] = [[], [], [], [], []]
  for (const command of commands.value) {
    const value = score(command, text, matchWord)
    if (!value)
      continue
    const bucket = buckets[(100 - value) / 20]!
    if (bucket.length < 14)
      bucket.push(command)
    if (buckets[0]!.length === 14)
      break
  }

  // Each group keeps its best result's place, so the arrows follow the rows on screen.
  const groups = new Map<string, Command[]>()
  for (const command of buckets.flat().slice(0, 14))
    groups.set(command.group, [...groups.get(command.group) ?? [], command])
  const ranked = [...groups.values()].flat()

  return task.value ? [...ranked, task.value] : ranked
})

// Live work can move results between groups while a pointer is pressed. Keep
// its target in place until the click has been delivered.
const pressedResults = shallowRef<Command[]>()
const displayedResults = computed(() => pressedResults.value ?? results.value)
let pressedOption: Element | undefined
let pressedPointerId: number | undefined

function holdResults(event: PointerEvent) {
  const option = event.target instanceof Element ? event.target.closest('[role="option"]') : null
  if (event.button !== 0 || !event.isPrimary || !option)
    return

  pressedResults.value = displayedResults.value
  pressedOption = option
  pressedPointerId = event.pointerId
}

function releaseResults() {
  pressedResults.value = undefined
  pressedOption = undefined
  pressedPointerId = undefined
}

function finishPointer(event: PointerEvent) {
  if (event.pointerId !== pressedPointerId)
    return

  const releasedElement = document.elementFromPoint(event.clientX, event.clientY)
  // Touch compatibility clicks may arrive after pointerup's next timer task.
  // Keep an intended selection stable until click; a release away cancels it.
  if (!releasedElement || !pressedOption?.contains(releasedElement))
    releaseResults()
}

const grouped = computed(() => {
  const groups: Array<{ name: string, items: Array<{ command: Command, index: number }> }> = []
  displayedResults.value.forEach((command, index) => {
    const group = groups.find(item => item.name === command.group) ?? groups[groups.push({ name: command.group, items: [] }) - 1]
    group.items.push({ command, index })
  })
  return groups
})
watch(query, () => active.value = 0)
watch(displayedResults, (items) => {
  if (active.value >= items.length)
    active.value = 0
})
watch(active, async () => {
  await nextTick()
  list.value?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' })
})
const activeBeforePalette = document.activeElement
const previous = (menuTrigger(activeBeforePalette) ?? activeBeforePalette) as HTMLElement | null
// An opener can be remounted while the palette is open.
const openerKey = responsiveNavKey(activeBeforePalette)
const filOpener = !!previous?.closest('.fil')
let handOffFocus = false
onBeforeUnmount(() => {
  window.removeEventListener('pointerup', finishPointer)
  window.removeEventListener('click', releaseResults)
  window.removeEventListener('contextmenu', releaseResults)
  window.removeEventListener('pointercancel', releaseResults)
  window.removeEventListener('blur', releaseResults)
  // Closing a native modal restores its opener. During a keyboard handoff,
  // removing the dialog gives the destination ownership of focus.
  if (!handOffFocus) {
    dialog.value?.close()
    if (!focusAndReveal(previous) && openerKey) {
      const restoreOpener = () => {
        if (document.activeElement !== previous && !focusIsUnclaimed(document))
          return true

        return focusResponsiveControl(document, openerKey)
          || (filOpener && focusAndReveal(document.querySelector<HTMLElement>(filConversationBack)))
      }

      void nextTick(() => {
        // The media-query change can mount the counterpart after this Vue update.
        if (!restoreOpener()) {
          requestAnimationFrame(() => {
            void nextTick(restoreOpener)
          })
        }
      })
    }
  }
})
onMounted(() => {
  window.addEventListener('pointerup', finishPointer)
  window.addEventListener('click', releaseResults)
  window.addEventListener('contextmenu', releaseResults)
  window.addEventListener('pointercancel', releaseResults)
  window.addEventListener('blur', releaseResults)
  dialog.value?.showModal()
  input.value?.focus()
})

const held = ref(false)
// Words refused once stay until the person uses them, even when the sent message opens its conversation.
const kept = ref(false)
defineExpose({ kept })
watch(() => props.sending, () => held.value = false)

function run(command: Command, keyboard = false) {
  if (props.sending && ('create' in command || 'createForAgent' in command)) {
    held.value = true
    kept.value = true
    return
  }

  kept.value = false
  handOffFocus = ('create' in command || 'createForAgent' in command) || (keyboard && !('run' in command))
  emit('close')
  if ('to' in command)
    emit('navigate', command.to, keyboard, previous)
  else if ('create' in command)
    emit('create', command.create, keyboard, previous)
  else if ('createForAgent' in command)
    emit('createForAgent', command.createForAgent, keyboard, previous)
  else
    command.run()
}

function keydown(event: KeyboardEvent) {
  const total = displayedResults.value.length
  const down = event.key === 'ArrowDown' || (event.ctrlKey && event.key === 'n')
  const up = event.key === 'ArrowUp' || (event.ctrlKey && event.key === 'p')
  if (down || up) {
    event.preventDefault()
    if (total)
      active.value = (active.value + (down ? 1 : -1) + total) % total
  }
  else if (paletteStartsTask(event)) {
    event.preventDefault()
    if (task.value)
      run(task.value, true)
  }
  else if (paletteRunsHighlightedCommand(event)) {
    event.preventDefault()
    const command = displayedResults.value[active.value]
    if (command)
      run(command, true)
  }
}

function cancel() {
  if (query.value)
    query.value = ''
  else
    emit('close')
}
</script>

<template>
  <Teleport to="body">
    <dialog
      ref="dialog"
      class="command-palette group/palette m-0 mx-auto mt-[12vh] flex max-h-[min(620px,80dvh)] w-[calc(100%_-_24px)] max-w-[680px] flex-col overflow-hidden rounded-3xl border border-line bg-surface p-0 text-ink shadow-pop open:flex phone:mt-[max(12px,env(safe-area-inset-top))]"
      aria-label="Search and commands"
      data-command-palette
      @cancel.prevent="cancel"
      @click="event => { if (event.target === dialog) emit('close') }"
      @keydown="keydown"
    >
      <label class="flex h-15.5 shrink-0 flex-row! items-center gap-3 border-b border-line px-5">
        <Icon :name="Search" :size="20" class="text-muted" />
        <input
          ref="input"
          v-model="query"
          class="min-h-0! min-w-0 flex-1 border-0! bg-transparent! p-0! text-[17px] text-ink shadow-none! outline-none"
          placeholder="Search conversations or type a command…"
          aria-label="Search"
          role="combobox"
          aria-expanded="true"
          aria-controls="command-results"
          :aria-activedescendant="displayedResults.length ? `command-${active}` : undefined"
          @paste.capture="guardChatInput"
          @input.capture="guardChatInput"
        >
        <kbd class="keycap phone:hidden">Esc</kbd>
        <button
          type="button"
          class="hidden size-8 place-items-center rounded-full hover:bg-hover phone:grid"
          aria-label="Close search"
          @click="emit('close')"
        >
          <Icon :name="X" :size="16" />
        </button>
      </label>
      <p v-if="held" role="status" class="m-0! shrink-0 border-b border-line bg-soft px-5 py-2.5 text-[13px]">
        Your message is still being sent. Try again in a moment.
      </p>
      <div
        id="command-results"
        ref="list"
        class="min-h-0 flex-1 overflow-y-auto p-2 [scrollbar-width:thin]"
        role="listbox"
        @pointerdown="holdResults"
      >
        <template v-for="group in grouped" :key="group.name">
          <p class="px-2.5 pb-1.5 pt-3 text-xs font-semibold text-muted">
            {{ group.name }}
          </p>
          <button
            v-for="{ command, index } in group.items"
            :id="`command-${index}`"
            :key="command.id"
            type="button"
            role="option"
            :aria-selected="active === index"
            :data-active="active === index"
            class="flex min-h-13 w-full items-center gap-3 rounded-2xl px-2.5 py-2 text-left transition-colors duration-100 focus-visible:inset-focus-ring"
            :class="active === index ? 'bg-canvas group-has-[input:focus]/palette:inset-focus-ring' : ''"
            @mousemove="active = index"
            @click="run(command, $event.detail === 0)"
          >
            <AgentAvatar
              v-if="command.avatar"
              :name="command.avatar.name"
              :identity="command.avatar.key"
              :working="command.avatar.working"
              :size="32"
            />
            <span v-else class="grid size-8 shrink-0 place-items-center rounded-[10px]" :class="command === task ? 'bg-brand text-on-brand' : 'bg-hover text-ink'"><Icon v-if="command.icon" :name="command.icon" :size="16" /></span>
            <span class="min-w-0 flex-1">
              <span class="block truncate text-sm font-semibold text-ink"><template v-for="(part, place) in matchedText(command.label, command === task ? '' : query)" :key="place"><mark v-if="part.match" class="bg-transparent font-bold text-accent">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></span>
              <span v-if="command.hint" class="mt-0.5 block truncate text-xs text-muted">{{ command.hint }}</span>
            </span>
            <span v-if="command.keys" class="flex shrink-0 gap-1 phone:hidden"><kbd v-for="key in command.keys" :key="key" class="keycap">{{ key }}</kbd></span>
            <span v-else-if="command === task" aria-hidden="true" class="flex shrink-0 gap-1 phone:hidden"><kbd class="keycap">{{ modifier }}</kbd><kbd class="keycap">↵</kbd></span>
            <kbd v-else-if="active === index" aria-hidden="true" class="keycap shrink-0 phone:hidden">↵</kbd>
            <span v-else-if="command.at" aria-hidden="true" class="shrink-0 text-xs tabular-nums text-muted">{{ shortAge(command.at) }}</span>
          </button>
        </template>
      </div>
      <button
        type="button"
        class="flex shrink-0 items-center gap-2 border-t border-line px-5 py-3 text-left text-sm font-semibold text-accent hover:bg-soft"
        @click="emit('organize', query)"
      >
        <Icon :name="Search" :size="16" />Search messages and plans · Organize groups
      </button>
      <footer class="flex shrink-0 items-center gap-5 border-t border-line bg-canvas px-5 py-2.5 text-xs text-muted phone:hidden">
        <span class="flex items-center gap-1.5"><kbd class="keycap">↑</kbd><kbd class="keycap">↓</kbd> Move</span>
        <span class="flex items-center gap-1.5"><kbd class="keycap">{{ modifier }}</kbd><kbd class="keycap">↵</kbd> Give as a task</span>
        <span class="ml-auto flex items-center gap-1.5"><kbd class="keycap">{{ modifier }}</kbd><kbd class="keycap">K</kbd> Anywhere</span>
      </footer>
    </dialog>
  </Teleport>
</template>

<style scoped>
/* A solid tint avoids blurring the entire workspace on each results resize. */
.command-palette::backdrop { background: light-dark(#16151d61, #000000ad); }
.command-palette[open] { animation: palette-in 0.24s var(--ease-spring); }
@keyframes palette-in { from { transform: translateY(-8px) scale(0.97); } }
@media (prefers-reduced-motion: reduce) { .command-palette[open] { animation: none; } }
</style>
