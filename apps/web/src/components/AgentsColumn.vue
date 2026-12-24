<script setup lang="ts">
import type { Fil } from '../signal'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { state } from '../api'
import { agentStatuses, agentStatusTones } from '../fil-home'
import { Plus, Search } from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { typingTarget } from '../shortcuts'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

// The list beside an agent's page: who they are and what each one is doing now.
const props = defineProps<{ fil: Fil, disabled?: boolean }>()
const route = useRoute()
const owner = computed(() => state.installationRole === 'owner')
const statuses = computed(() => agentStatuses(props.fil))
const selected = computed(() => route.path.startsWith('/agents/') ? route.params.id : undefined)

const query = ref('')
const search = ref<HTMLInputElement>()
const list = ref<HTMLElement>()
const agents = computed(() => {
  const words = query.value.trim().toLowerCase()
  return state.agents
    .filter(agent => !words || `${agent.name} ${agent.description ?? ''}`.toLowerCase().includes(words))
    .sort((a, b) => Number(b.id === MAIN_AGENT_ID) - Number(a.id === MAIN_AGENT_ID))
})

function searchKey(event: KeyboardEvent) {
  if (event.key !== '/' || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey
    || typingTarget(event.target) || document.querySelector('dialog:modal, [popover]:popover-open')) {
    return
  }

  if (focusAndReveal(search.value))
    event.preventDefault()
}

// The arrows walk the names from the field, as in the Fil and in search.
function move(event: KeyboardEvent, step: number) {
  // The same keys choose a word being composed.
  if (event.isComposing)
    return

  const links = [...list.value?.querySelectorAll<HTMLElement>('a') ?? []]
  const at = links.indexOf(document.activeElement as HTMLElement)
  if (at < 0 && step < 0)
    return
  event.preventDefault()
  focusAndReveal(at + step < 0 ? search.value : links[Math.min(at + step, links.length - 1)])
}

function clear(event: KeyboardEvent) {
  if (!query.value || event.isComposing)
    return
  event.stopPropagation()
  query.value = ''
}

onMounted(() => document.addEventListener('keydown', searchKey))
onBeforeUnmount(() => document.removeEventListener('keydown', searchKey))
</script>

<template>
  <nav
    ref="list"
    aria-label="Agents list"
    class="grid grid-cols-1 content-start gap-px"
    @keydown.down="move($event, 1)"
    @keydown.up="move($event, -1)"
  >
    <label class="sticky top-0 z-10 mb-2 flex! h-10 flex-row! items-center gap-2.5! rounded-[13px] border border-line bg-canvas px-3 text-subtle focus-within:border-focus-ring">
      <Icon :name="Search" :size="16" class="shrink-0" />
      <input
        ref="search"
        v-model="query"
        type="search"
        class="min-w-0 flex-1 border-0! bg-transparent! p-0! text-[13px]! shadow-none! outline-none!"
        placeholder="Find an agent"
        aria-label="Find an agent"
        :disabled="disabled"
        @keydown.esc="clear"
      >
      <kbd v-if="!query" aria-hidden="true" class="keycap">/</kbd>
    </label>
    <p v-if="!agents.length && query" role="status" class="px-2.5 py-3 text-[13px] text-muted">
      No agent matches “{{ query.trim() }}”.
    </p>
    <!-- Only the owner has a page for each agent: members read who they are and what they do. -->
    <component
      :is="owner ? RouterLink : 'div'"
      v-for="agent in agents"
      :key="agent.id"
      v-bind="owner ? { 'to': `/agents/${agent.id}`, 'aria-current': selected === agent.id ? 'page' : undefined, 'tabindex': disabled ? -1 : undefined } : {}"
      class="flex min-h-16 scroll-mt-13 items-center gap-3 rounded-[14px] px-2.5 py-2.5 transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
      :class="[selected === agent.id ? 'bg-surface shadow-card' : owner && 'hover:bg-table-hover', { 'pointer-events-none opacity-50': disabled }]"
    >
      <AgentAvatar
        :name="agent.name"
        :identity="agent.id"
        :size="44"
        :working="statuses.get(agent.id)?.kind === 'working'"
      />
      <span class="min-w-0 flex-1 text-[13px] leading-snug">
        <span class="block truncate text-sm font-semibold text-ink">{{ agent.name }}</span>
        <span v-if="agent.description" class="block truncate text-muted">{{ agent.description }}</span>
        <span
          v-if="statuses.get(agent.id)"
          class="block truncate font-semibold"
          :class="agentStatusTones[statuses.get(agent.id)!.kind]"
        >{{ statuses.get(agent.id)!.label }}</span>
      </span>
    </component>
    <!-- The page of all agents already offers it. -->
    <RouterLink
      v-if="owner && route.path !== '/agents'"
      to="/agents/new"
      class="flex min-h-14 items-center gap-3 rounded-[14px] px-2.5 text-[13.5px] font-semibold text-muted hover:bg-table-hover hover:text-ink focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
      :class="[route.path === '/agents/new' ? 'bg-surface text-ink shadow-card' : '', { 'pointer-events-none opacity-50': disabled }]"
      :aria-current="route.path === '/agents/new' ? 'page' : undefined"
      :tabindex="disabled ? -1 : undefined"
    >
      <span class="grid size-11 shrink-0 place-items-center rounded-xl border border-dashed border-control"><Icon :name="Plus" :size="18" /></span>New agent
    </RouterLink>
  </nav>
</template>
