<script setup lang="ts">
import type { IconName } from '../icons'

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
import { canUseAgent, defaultAgent } from '../agent-use'
import { state } from '../api'
import { chatList } from '../chat-list'
import { paletteRunsHighlightedCommand } from '../command-palette-keys'
import {
  Activity,
  BookOpen,
  CalendarClock,
  CornerDownLeft,
  FolderGit2,
  Inbox,
  Keyboard,
  Moon,
  Plug,
  Plus,
  Puzzle,
  Search,
  Settings,
  Trash2,
  X,
} from '../icons'
import {
  filConversationBack,
  focusAndReveal,
  focusIsUnclaimed,
  focusResponsiveControl,
  menuTrigger,
  responsiveNavKey,
} from '../navigation-focus'
import { localReads } from '../reads'
import { modifier } from '../shortcuts'
import { filOf, filViews } from '../signal'
import { setThemePreference, themePreference } from '../theme'
import { chatPath } from '../workspace-links'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

// Universal search with direct actions: conversations, agents, projects and skills.
const emit = defineEmits<{
  close: []
  shortcuts: []
  navigate: [to: string, keyboard: boolean, opener: HTMLElement | null]
  create: [text: string, keyboard: boolean, opener: HTMLElement | null]
  createForAgent: [agentId: string, keyboard: boolean, opener: HTMLElement | null]
  trash: [keyboard: boolean, opener: HTMLElement | null]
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
  avatar?: { name: string, key: string }
  keys?: string[]
  keywords?: string
} & ({ to: string } | { create: string } | { createForAgent: string } | { trash: true } | { run: () => void })

const commands = computed<Command[]>(() => {
  const items: Command[] = [
    {
      id: 'new',
      group: 'Actions',
      label: 'New conversation',
      icon: Plus,
      keys: ['C'],
      create: '',
    },
    {
      id: 'trash',
      group: 'Navigation',
      label: 'Conversation trash',
      icon: Trash2,
      keywords: 'deleted conversations restore recovery',
      trash: true,
    },
    {
      id: 'fil',
      group: 'Actions',
      label: 'Go to the Fil',
      icon: Inbox,
      keys: ['G', 'F'],
      to: '/',
    },
    {
      id: 'rules',
      group: 'Actions',
      label: 'Go to Rules',
      icon: CalendarClock,
      keys: ['G', 'R'],
      to: '/rules',
    },
    {
      id: 'settings',
      group: 'Actions',
      label: 'Go to Settings',
      icon: Settings,
      keys: ['G', 'S'],
      keywords: 'atelier notifications appearance password account agents projects skills',
      to: '/settings',
    },
    {
      id: 'journal',
      group: 'Actions',
      label: 'Open the run journal',
      icon: Activity,
      keywords: 'runs history activity',
      to: '/runs',
    },
    {
      id: 'schedule-agent',
      group: 'Actions',
      label: 'Schedule an agent',
      icon: CalendarClock,
      keywords: 'task schedule',
      to: '/rules?schedule=1',
    },
    {
      id: 'theme',
      group: 'Actions',
      label: themePreference.value === 'dark' ? 'Switch to the light theme' : 'Switch to the dark theme',
      icon: Moon,
      keywords: 'appearance dark light theme',
      run: () => setThemePreference(themePreference.value === 'dark' ? 'light' : 'dark'),
    },
    {
      id: 'connections',
      group: 'Actions',
      label: 'Connections',
      icon: Plug,
      keywords: 'codex claude opencode antigravity gemini google accounts',
      to: '/connections',
    },
    {
      id: 'plugins',
      group: 'Actions',
      label: 'Plugins',
      icon: Puzzle,
      keywords: '1password secrets discord github bots packages',
      to: '/plugins',
    },
    {
      id: 'keys',
      group: 'Actions',
      label: 'Keyboard shortcuts',
      icon: Keyboard,
      keys: ['?'],
      run: () => emit('shortcuts'),
    },
  ]
  if (state.installationRole === 'member') {
    for (let index = items.length - 1; index >= 0; index--) {
      if (['connections', 'plugins'].includes(items[index]!.id))
        items.splice(index, 1)
    }
  }

  const fil = filOf(chatList.value, localReads, undefined, state.usableAgents)
  for (const item of filViews(fil).unread) {
    items.push({
      id: `need-${item.key}`,
      group: 'To read',
      label: item.title,
      hint: item.preview || item.subtitle,
      avatar: { name: item.agent, key: item.agentKey },
      to: item.to,
    })
  }

  const needs = new Set(filViews(fil).unread.map(item => item.key))
  for (const chat of [...chatList.value].sort((a, b) => b.updatedAt - a.updatedAt)) {
    if (!needs.has(`chat:${chat.id}`)) {
      items.push({
        id: `chat-${chat.id}`,
        group: 'Conversations',
        label: chat.title || 'New conversation',
        hint: [chat.agentName, chat.projectName].filter(Boolean).join(' · '),
        avatar: { name: chat.agentName, key: chat.agentId },
        to: chatPath(chat),
      })
    }
  }

  // Members start conversations only with the agents they may use.
  for (const agent of state.agents.filter(agent => canUseAgent(state.usableAgents, agent.id))) {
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
      to: '/projects',
    })
  }

  for (const skill of state.skills) {
    items.push({
      id: `skill-${skill.name}`,
      group: 'Skills',
      label: skill.name,
      hint: skill.description,
      icon: BookOpen,
      to: '/skills',
    })
  }

  return items
})

function score(command: Command, text: string) {
  const label = command.label.toLowerCase()
  if (label.startsWith(text))
    return 100
  if (label.split(/\s+/).some(word => word.replace(/\W/g, '').startsWith(text)))
    return 80
  if (label.includes(text))
    return 60
  if ((command.hint ?? '').toLowerCase().includes(text))
    return 40
  return (command.keywords ?? '').toLowerCase().includes(text) ? 20 : 0
}

const results = computed(() => {
  const text = query.value.trim().toLowerCase()
  if (!text) {
    return [
      ...commands.value.filter(item => item.group === 'Actions').slice(0, 4),
      ...commands.value.filter(item => item.group === 'Needs you'),
      ...commands.value.filter(item => item.group === 'Conversations').slice(0, 5),
    ]
  }

  const ranked = commands.value.map(item => ({ item, value: score(item, text) })).filter(entry => entry.value > 0).sort((a, b) => b.value - a.value).slice(0, 14).map(entry => entry.item)
  // The conversation starts with the agent the composer would choose, if any is usable.
  const starting = defaultAgent(state.usableAgents, state.agents)
  if (!starting)
    return ranked
  const ask: Command = {
    id: 'ask',
    group: 'Ask',
    label: `Start a conversation: “${query.value.trim()}”`,
    icon: Plus,
    hint: starting === MAIN_AGENT_ID ? 'With the main agent' : `With ${state.agents.find(agent => agent.id === starting)?.name ?? 'your agent'}`,
    create: query.value.trim(),
  }
  return [...ranked, ask]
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

function run(command: Command, keyboard = false) {
  handOffFocus = ('create' in command || 'createForAgent' in command) || (keyboard && !('run' in command))
  emit('close')
  if ('to' in command)
    emit('navigate', command.to, keyboard, previous)
  else if ('create' in command)
    emit('create', command.create, keyboard, previous)
  else if ('createForAgent' in command)
    emit('createForAgent', command.createForAgent, keyboard, previous)
  else if ('trash' in command)
    emit('trash', keyboard, previous)
  else
    command.run()
}

function keydown(event: KeyboardEvent) {
  const total = displayedResults.value.length
  if (event.key === 'ArrowDown' || (event.ctrlKey && event.key === 'n')) {
    event.preventDefault()
    active.value = (active.value + 1) % total
  }
  else if (event.key === 'ArrowUp' || (event.ctrlKey && event.key === 'p')) {
    event.preventDefault()
    active.value = (active.value - 1 + total) % total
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
      class="command-palette group/palette m-0 mx-auto mt-[12vh] flex max-h-[min(560px,80dvh)] w-[calc(100%_-_24px)] max-w-[640px] flex-col overflow-hidden rounded-[22px] border border-line bg-surface p-0 text-ink shadow-pop open:flex phone:mt-[max(12px,env(safe-area-inset-top))]"
      aria-label="Search and commands"
      data-command-palette
      @cancel.prevent="cancel"
      @click="event => { if (event.target === dialog) emit('close') }"
      @keydown="keydown"
    >
      <label class="flex h-14 shrink-0 flex-row! items-center gap-3 border-b border-line px-4">
        <Icon :name="Search" :size="20" class="text-muted" />
        <input
          ref="input"
          v-model="query"
          class="min-h-0! min-w-0 flex-1 border-0! bg-transparent! p-0! text-[16px] text-ink shadow-none! outline-none"
          placeholder="Search conversations or type a command…"
          aria-label="Search"
          role="combobox"
          aria-expanded="true"
          aria-controls="command-results"
          :aria-activedescendant="`command-${active}`"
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
      <div
        id="command-results"
        ref="list"
        class="min-h-0 flex-1 overflow-y-auto p-2 [scrollbar-width:thin]"
        role="listbox"
        @pointerdown="holdResults"
      >
        <template v-for="group in grouped" :key="group.name">
          <p class="eyebrow px-3 pb-1.5 pt-2.5">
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
            class="flex w-full items-center gap-3 rounded-xl px-3 py-2.5 text-left transition-colors duration-100 focus-visible:inset-focus-ring"
            :class="active === index ? 'bg-soft group-has-[input:focus]/palette:inset-focus-ring' : ''"
            @mousemove="active = index"
            @click="run(command, $event.detail === 0)"
          >
            <AgentAvatar
              v-if="command.avatar"
              :name="command.avatar.name"
              :identity="command.avatar.key"
              :size="24"
            />
            <span v-else class="grid size-6 shrink-0 place-items-center rounded-[7px] bg-hover" :class="active === index ? 'text-accent' : 'text-muted'"><Icon v-if="command.icon" :name="command.icon" :size="14" /></span>
            <span class="min-w-0 flex-1 truncate text-sm" :class="active === index ? 'font-semibold text-accent' : 'text-ink'">{{ command.label }}</span>
            <span v-if="command.hint" class="max-w-[40%] shrink truncate text-xs text-muted phone:hidden">{{ command.hint }}</span>
            <span v-if="command.keys" class="flex shrink-0 gap-1"><kbd v-for="key in command.keys" :key="key" class="keycap">{{ key }}</kbd></span>
            <Icon
              v-else-if="active === index"
              :name="CornerDownLeft"
              :size="14"
              class="text-accent"
            />
          </button>
        </template>
      </div>
      <footer class="flex shrink-0 items-center gap-4 border-t border-line bg-inset px-4 py-2.5 text-[11.5px] text-muted phone:hidden">
        <span class="flex items-center gap-1"><kbd class="keycap">↑</kbd><kbd class="keycap">↓</kbd> move</span>
        <span class="flex items-center gap-1"><kbd class="keycap">↵</kbd> run</span>
        <span class="flex items-center gap-1"><kbd class="keycap">Esc</kbd> close</span>
        <span class="ml-auto flex items-center gap-1"><kbd class="keycap">{{ modifier }}</kbd><kbd class="keycap">K</kbd> anywhere</span>
      </footer>
    </dialog>
  </Teleport>
</template>

<style scoped>
.command-palette::backdrop { background: light-dark(#16151d4d, #000000a6); backdrop-filter: blur(3px); }
.command-palette[open] { animation: palette-in 0.24s var(--ease-spring); }
@keyframes palette-in { from { opacity: 0; transform: translateY(-8px) scale(0.97); } }
@media (prefers-reduced-motion: reduce) { .command-palette[open] { animation: none; } }
</style>
