<script setup lang="ts">
import type { Fil } from '../signal'
import { computed } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { state } from '../api'
import { agentStatuses } from '../fil-home'
import { Plus } from '../icons'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

// The list beside an agent's page: who they are and what each one is doing now.
const props = defineProps<{ fil: Fil, disabled?: boolean }>()
const route = useRoute()
const owner = computed(() => state.installationRole === 'owner')
const statuses = computed(() => agentStatuses(props.fil))
const selected = computed(() => route.path.startsWith('/agents/') ? route.params.id : undefined)
</script>

<template>
  <nav aria-label="Agents list" class="grid grid-cols-1 content-start gap-px">
    <!-- Only the owner has a page for each agent: members read who they are and what they do. -->
    <component
      :is="owner ? RouterLink : 'div'"
      v-for="agent in state.agents"
      :key="agent.id"
      v-bind="owner ? { 'to': `/agents/${agent.id}`, 'aria-current': selected === agent.id ? 'page' : undefined, 'tabindex': disabled ? -1 : undefined } : {}"
      class="flex min-h-16 items-center gap-3 rounded-[14px] px-2.5 py-2.5 transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
      :class="[selected === agent.id ? 'bg-surface shadow-card' : owner && 'hover:bg-table-hover', { 'pointer-events-none opacity-50': disabled }]"
    >
      <AgentAvatar
        :name="agent.name"
        :identity="agent.id"
        :size="40"
        :working="statuses.get(agent.id)?.kind === 'working'"
      />
      <span class="min-w-0 flex-1 text-[13px] leading-snug">
        <span class="block truncate text-sm font-semibold text-ink">{{ agent.name }}</span>
        <span v-if="agent.description" class="block truncate text-muted">{{ agent.description }}</span>
        <span
          v-if="statuses.get(agent.id)"
          class="block truncate font-semibold"
          :class="{ working: 'text-accent', question: 'text-answer', failed: 'text-danger', review: 'text-warning', waiting: 'font-normal! text-muted' }[statuses.get(agent.id)!.kind]"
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
      <span class="grid size-10 shrink-0 place-items-center rounded-xl border border-dashed border-control"><Icon :name="Plus" :size="18" /></span>New agent
    </RouterLink>
  </nav>
</template>
