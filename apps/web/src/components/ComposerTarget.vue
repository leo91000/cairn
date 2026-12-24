<script setup lang="ts">
import { computed } from 'vue'
import { Check, ChevronDown, FolderGit2 } from '../icons'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import MenuButton from './MenuButton.vue'

// Who works, and where: the two choices a new conversation starts with, inside its composer.
const props = defineProps<{
  agents: readonly { id: string, name: string, description?: string | null }[]
  projects: readonly { value: string, label: string }[]
  disabled?: boolean
}>()
const agent = defineModel<string>('agent', { required: true })
const project = defineModel<string>('project', { required: true })
// A link can name an agent since deleted, or a project this agent may not use: the menu says so
// and offers the others.
const chosenAgent = computed(() => props.agents.find(item => item.id === agent.value) ?? { id: '', name: 'Unavailable agent' })
const projectLabel = computed(() => project.value ? props.projects.find(item => item.value === project.value)?.label ?? 'Unavailable project' : 'All projects')
const trigger = 'press inline-flex h-9 min-w-0 max-w-48 shrink items-center gap-1.5 rounded-full border border-line bg-surface pr-2.5 text-[13px] font-medium text-ink hover:bg-hover disabled:opacity-50'
</script>

<template>
  <MenuButton
    v-if="agents.length"
    :label="`Agent: ${chosenAgent.name}`"
    menu-label="Agent"
    align="start"
    :width="264"
    :disabled="disabled"
    :trigger-class="[trigger, 'pl-1.5']"
  >
    <template #trigger>
      <AgentAvatar :name="chosenAgent.name" :identity="chosenAgent.id" :size="22" />
      <span class="truncate">{{ chosenAgent.name }}</span>
      <Icon :name="ChevronDown" :size="14" class="text-muted" />
    </template>
    <template #default="{ select }">
      <button
        v-for="item in agents"
        :key="item.id"
        type="button"
        role="menuitemradio"
        tabindex="-1"
        class="menu-item"
        :aria-checked="item.id === agent"
        :aria-label="item.name"
        @click="select(() => { agent = item.id })"
      >
        <AgentAvatar :name="item.name" :identity="item.id" :size="28" />
        <span class="min-w-0 flex-1">
          <span class="block truncate font-semibold">{{ item.name }}</span>
          <span v-if="item.description" class="block truncate text-xs text-muted">{{ item.description }}</span>
        </span>
        <Icon
          v-if="item.id === agent"
          :name="Check"
          :size="15"
          class="text-accent"
        />
      </button>
    </template>
  </MenuButton>
  <MenuButton
    :label="`Project: ${projectLabel}`"
    menu-label="Project"
    align="start"
    :width="264"
    :disabled="disabled"
    :trigger-class="[trigger, 'pl-3']"
  >
    <template #trigger>
      <Icon :name="FolderGit2" :size="15" class="text-muted" />
      <span class="truncate">{{ projectLabel }}</span>
      <Icon :name="ChevronDown" :size="14" class="text-muted" />
    </template>
    <template #default="{ select }">
      <button
        v-for="item in projects"
        :key="item.value"
        type="button"
        role="menuitemradio"
        tabindex="-1"
        class="menu-item"
        :aria-checked="item.value === project"
        @click="select(() => { project = item.value })"
      >
        <Icon :name="FolderGit2" :size="16" class="text-muted" />
        <span class="min-w-0 flex-1 truncate">{{ item.label }}</span>
        <Icon
          v-if="item.value === project"
          :name="Check"
          :size="15"
          class="text-accent"
        />
      </button>
    </template>
  </MenuButton>
</template>
