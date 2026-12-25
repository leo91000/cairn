<script setup lang="ts">
import type { Project } from '../../../../packages/contracts/contracts'
import type { FilItem } from '../signal'
import { computed, inject, ref } from 'vue'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { listKnown, state } from '../api'
import { chatListKnown } from '../chat-list'
import {
  CircleAlert,
  Clock,
  FolderGit2,
  GitBranch,
  MessageCircle,
  MoreHorizontal,
  Pencil,
  Trash2,
} from '../icons'
import { useSteadyFocus } from '../navigation-focus'
import { repositoryLabel } from '../repository-label'
import { identityColor } from '../signal'
import { relativeTime } from '../time'
import { iconButton } from '../ui'
import { workspaceFilKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import MenuButton from './MenuButton.vue'
import NewConversationLink from './NewConversationLink.vue'

// One project: what is happening in it now, who may work there and where its code comes from.
const props = defineProps<{ project: Project }>()
defineEmits<{ edit: [], remove: [] }>()
const shell = inject(workspaceFilKey, undefined)
const owner = computed(() => state.installationRole === 'owner')

const latest = (items: readonly FilItem[]) => items.filter(item => item.projectId === props.project.id).toSorted((a, b) => b.at - a.at)[0]
// As on Android: its questions, what else waits for the person, what runs, then what is to read.
const urgent = computed(() => {
  const waiting = shell?.fil.value.forYou.filter(item => item.kind !== 'unread') ?? []
  return latest(waiting.filter(item => item.kind === 'question')) ?? latest(waiting)
})
const working = computed(() => shell && latest(shell.fil.value.live.filter(item => item.kind === 'running')))
const unread = computed(() => shell && latest(shell.fil.value.forYou.filter(item => item.kind === 'unread')))
// Queued or suspended: nothing runs yet, and its state says why.
const held = computed(() => urgent.value ?? (shell && latest(shell.fil.value.live)))
const last = computed(() => {
  const fil = shell?.fil.value
  return unread.value ?? (fil && latest([...fil.waiting, ...fil.recent]))
})

// Agents without a list of projects open them all.
const agents = computed(() => state.agents
  .filter(agent => !agent.access.projects || agent.access.projects.includes(props.project.id))
  .sort((a, b) => Number(b.id === MAIN_AGENT_ID) - Number(a.id === MAIN_AGENT_ID)))
const agentNames = computed(() => {
  if (!listKnown('agents') || !agents.value.length)
    return ''
  return agents.value.length === state.agents.length ? 'Every agent can work here' : `Open to ${agents.value.map(agent => agent.name).join(', ')}`
})
// The conversation shown changes with what happens in the project.
const activity = ref<HTMLElement>()
useSteadyFocus(held => activity.value?.contains(held)
  ? () => activity.value?.querySelector('a') ?? activity.value?.closest('article')?.querySelector('a')
  : undefined)

const repository = computed(() => repositoryLabel(props.project.origin))
</script>

<template>
  <article
    class="project-card flex min-w-0 flex-col rounded-[20px] border border-line bg-surface p-5 phone:p-4"
    data-testid="project-card"
    :style="{ '--project-color': identityColor(project.id) }"
  >
    <div class="flex min-w-0 items-start gap-3.5">
      <span class="project-mark grid size-10.5 shrink-0 place-items-center rounded-[13px]"><Icon :name="FolderGit2" :size="20" /></span>
      <div class="min-w-0 flex-1">
        <h2 class="text-base! leading-snug! font-bold!">
          <button
            v-if="owner"
            type="button"
            class="block max-w-full truncate text-left hover:text-accent phone:-my-3.5 phone:py-3.5 focus-visible:rounded focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            :title="project.name"
            @click="$emit('edit')"
          >
            {{ project.name }}
          </button>
          <span v-else class="block truncate" :title="project.name">{{ project.name }}</span>
        </h2>
        <p class="text-[13px] leading-snug text-muted" :class="project.description ? 'truncate' : 'wrap-anywhere'" :title="project.description || undefined">
          {{ project.description || repository }}
        </p>
      </div>
      <MenuButton
        v-if="owner"
        :label="`More for ${project.name}`"
        :trigger-class="[iconButton, '-mt-1 -mr-1.5']"
        :width="220"
      >
        <template #trigger>
          <Icon :name="MoreHorizontal" :size="18" />
        </template>
        <template #default="{ select }">
          <button
            type="button"
            role="menuitem"
            tabindex="-1"
            class="menu-item"
            @click="select(() => $emit('edit'))"
          >
            <Icon :name="Pencil" :size="16" />Edit {{ project.name }}
          </button>
          <button
            type="button"
            role="menuitem"
            tabindex="-1"
            class="menu-item text-danger"
            @click="select(() => $emit('remove'))"
          >
            <Icon :name="Trash2" :size="16" />Delete {{ project.name }}
          </button>
        </template>
      </MenuButton>
    </div>

    <p ref="activity" class="my-3.5 flex min-h-7 min-w-0 items-center gap-2.5 text-[13.5px]">
      <template v-if="working && !urgent">
        <AgentAvatar
          :name="working.agent"
          :identity="working.agentKey"
          :size="24"
          working
        />
        <RouterLink :to="working.to" class="min-w-0 truncate font-semibold text-ink hover:text-accent phone:-my-3.5 phone:py-3.5" :title="working.title">
          <span class="sr-only">{{ working.agent }} is working on </span>{{ working.title }}
        </RouterLink>
      </template>
      <template v-else-if="held">
        <Icon
          :name="urgent ? CircleAlert : Clock"
          :size="16"
          class="shrink-0"
          :class="urgent ? 'text-danger' : 'text-subtle'"
        />
        <span class="min-w-0 leading-snug">
          <RouterLink :to="held.to" class="block truncate text-ink hover:text-accent phone:-my-3.5 phone:py-3.5" :title="held.title">
            {{ held.title }}
          </RouterLink>
          <span class="block truncate text-xs" :class="urgent ? 'font-semibold text-danger' : 'text-muted'" :title="held.subtitle">{{ held.subtitle }}</span>
        </span>
      </template>
      <template v-else-if="last">
        <Icon :name="MessageCircle" :size="16" class="shrink-0 text-subtle" />
        <RouterLink
          :to="last.to"
          class="min-w-0 truncate phone:-my-3.5 phone:py-3.5"
          :class="unread ? 'font-semibold text-ink hover:text-accent' : 'text-muted hover:text-ink'"
          :title="last.title"
        >
          {{ last.title }}
        </RouterLink>
        <span class="ml-auto shrink-0 text-xs text-subtle"><template v-if="unread"><span class="font-semibold text-accent">Unread</span> · </template>{{ relativeTime(last.at) }}</span>
      </template>
      <span v-else class="text-muted">{{ chatListKnown ? 'No recent conversation' : 'Reading its conversations…' }}</span>
    </p>

    <div class="mt-auto flex min-w-0 items-center gap-3 border-t phone:flex-wrap phone:justify-between border-line pt-3.5">
      <span v-if="agents.length" class="flex shrink-0 items-center" :title="agentNames">
        <AgentAvatar
          v-for="agent in agents.slice(0, 3)"
          :key="agent.id"
          :name="agent.name"
          :identity="agent.id"
          :size="26"
          class="-ml-1 rounded-lg ring-2 ring-surface first:ml-0"
        />
        <span v-if="agents.length > 3" aria-hidden="true" class="ml-1 text-xs text-muted">+{{ agents.length - 3 }}</span>
      </span>
      <span class="sr-only">{{ agentNames }}</span>
      <span class="flex min-w-0 flex-1 items-center gap-1.5 text-xs leading-snug text-muted phone:order-first phone:basis-full">
        <Icon :name="GitBranch" :size="14" class="shrink-0" />
        <span class="min-w-0 wrap-anywhere"><span class="text-ink">{{ project.baseBranch }}</span><template v-if="project.description"> · {{ repository }}</template></span>
      </span>
      <NewConversationLink
        :query="{ project: project.id }"
        class="press inline-flex min-h-8.5 shrink-0 items-center rounded-[10px] bg-variant px-3 text-[13px] font-semibold text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:min-h-11"
      >
        New task<span class="sr-only"> in {{ project.name }}</span>
      </NewConversationLink>
    </div>
  </article>
</template>

<style scoped>
.project-mark {
  background: color-mix(in srgb, var(--project-color) 14%, var(--color-surface));
  color: light-dark(var(--project-color), color-mix(in srgb, var(--project-color) 45%, white));
}
</style>
