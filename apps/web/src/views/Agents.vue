<script setup lang="ts">
import type { Agent } from '../../../../packages/contracts/contracts'
import type { Catalog } from '../plugins'
import {
  computed,
  inject,
  onMounted,
  ref,
  watch,
} from 'vue'
import { providers as codingAgents } from '../../../../packages/contracts/accounts'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { deleteAgent } from '../../../../packages/contracts/generated/deleteAgent'
import { getAgentPluginGrants } from '../../../../packages/contracts/generated/getAgentPluginGrants'
import { listPluginPackages } from '../../../../packages/contracts/generated/listPluginPackages'
import { accessSummary } from '../agent-access'
import { analytics } from '../analytics'
import {
  api,
  canStartChatAs,
  forgetDeleted,
  listKnown,
  notify,
  refresh,
  state,
} from '../api'
import AgentAvatar from '../components/AgentAvatar.vue'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import MenuButton from '../components/MenuButton.vue'
import NewConversationLink from '../components/NewConversationLink.vue'
import RemovalDialog from '../components/RemovalDialog.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import { agentStatuses, agentStatusTones } from '../fil-home'
import {
  MessageCircle,
  MoreHorizontal,
  Plus,
  Trash2,
} from '../icons'
import { modelCatalogs } from '../models'
import { identityColor } from '../signal'
import {
  buttonBase,
  buttonSizes,
  buttonVariants,
  iconButton,
} from '../ui'
import { workspaceFilKey } from '../workspace-actions'

const shell = inject(workspaceFilKey, undefined)
watch(() => state.agents.some(agent => agent.provider === 'acp'), (hasAcp) => {
  if (hasAcp)
    void modelCatalogs.acp.load()
}, { immediate: true })

function modelLabel(agent: Agent) {
  if (agent.provider === 'acp')
    return modelCatalogs.acp.catalog.models.find(item => item.model === agent.model)?.displayName || agent.model.split('/').at(-1)
  return agent.model || 'Provider default'
}

// The main agent first, each with what it is doing now.
const agentCards = computed(() => {
  const statuses = shell ? agentStatuses(shell.fil.value) : undefined
  return [...state.agents]
    .sort((a, b) => Number(b.id === MAIN_AGENT_ID) - Number(a.id === MAIN_AGENT_ID))
    .map(agent => ({ ...agent, status: statuses?.get(agent.id), modelLabel: modelLabel(agent) }))
})
const pluginGrantSummaries = ref<Record<string, 'loading' | 'selected' | 'none' | 'unavailable'>>({})
let pluginGrantSummaryGeneration = 0

async function loadPluginGrantSummaries() {
  const generation = ++pluginGrantSummaryGeneration
  if (state.installationRole !== 'owner') {
    pluginGrantSummaries.value = {}
    return
  }

  const agents = state.agents
  pluginGrantSummaries.value = Object.fromEntries(agents.map(agent => [agent.id, 'loading']))
  const summaries = await Promise.all(agents.map(async (agent) => {
    try {
      const grants = await getAgentPluginGrants(api, { agentId: agent.id })
      return [agent.id, grants.grants.some(grant => grant.access.type === 'selected') ? 'selected' : 'none'] as const
    }
    catch {
      return [agent.id, 'unavailable'] as const
    }
  }))
  if (generation === pluginGrantSummaryGeneration)
    pluginGrantSummaries.value = Object.fromEntries(summaries)
}

watch(
  [() => state.installationRole, () => JSON.stringify(state.agents.map(agent => [agent.id, agent.revision]))],
  () => void loadPluginGrantSummaries(),
  { immediate: true },
)

const deleting = ref<Agent | null>(null)
const heading = ref<HTMLElement>()
// Plugin names for the access summary; members do not see plugins.
const catalog = ref<Catalog>({ packages: [], capabilities: [], connections: [] })

function agentAccessText(agent: Agent) {
  const summary = accessSummary(agent, catalog.value)
  const grantSummary = pluginGrantSummaries.value[agent.id]
  if (!grantSummary || grantSummary === 'none')
    return summary
  const detail = {
    loading: 'Plugin access loading',
    selected: 'Selected plugin access',
    unavailable: 'Plugin access unavailable',
  }[grantSummary]
  return `${summary} · ${detail}`
}

onMounted(async () => {
  if (state.installationRole === 'owner')
    catalog.value = await listPluginPackages(api, {}).catch(() => catalog.value)
})

const primaryLink = [buttonBase, buttonVariants.primary, buttonSizes.default].join(' ')

async function remove(agentId: string) {
  await deleteAgent(api, { agentId })
  analytics.track('agent_deleted')
  forgetDeleted('agents', agentId)
  notify('Removed')
  // A list that cannot be read now has its own message.
  void refresh().catch(() => {})
}
</script>

<template>
  <div class="page-heading flex items-center justify-between gap-5 mb-[27px] phone:gap-2.5 phone:flex-wrap phone:mb-[21px]">
    <div>
      <h1 ref="heading" tabindex="-1" class="outline-none">
        Agents
      </h1>
    </div>
    <RouterLink v-if="state.installationRole === 'owner'" to="/agents/new" :class="primaryLink">
      <Icon :name="Plus" :size="17" />New agent
    </RouterLink>
  </div>
  <ResourceListStatus kind="agents" />
  <div v-if="state.agents.length" class="@container">
    <ul class="grid grid-cols-2 gap-3 @max-[680px]:grid-cols-1">
      <li
        v-for="agent in agentCards"
        :key="agent.id"
        class="agent-card relative flex min-w-0 flex-col gap-4 overflow-hidden rounded-[18px] border border-line bg-surface p-5 phone:p-4"
        :style="{ '--agent-color': identityColor(agent.id) }"
        data-agent-card
      >
        <div class="flex min-w-0 items-start gap-3.5">
          <AgentAvatar
            :name="agent.name"
            :identity="agent.id"
            :size="52"
            :working="agent.status?.kind === 'working'"
          />
          <div class="min-w-0 flex-1">
            <h2 class="text-[15px]! leading-snug! font-bold!">
              <!-- The whole card opens the agent; its own controls stay above. -->
              <RouterLink
                v-if="state.installationRole === 'owner'"
                :to="`/agents/${agent.id}`"
                class="block max-w-full truncate after:absolute after:inset-0 after:z-1 after:rounded-[18px] hover:text-accent focus-visible:outline-none focus-visible:after:outline-2 focus-visible:after:-outline-offset-2 focus-visible:after:outline-accent"
                :title="[agent.name, agent.description, agent.model ? agent.modelLabel : ''].filter(Boolean).join('\n')"
              >
                {{ agent.name }}
              </RouterLink>
              <span v-else class="block truncate">{{ agent.name }}</span>
            </h2>
            <p v-if="agent.description" class="mt-0.5 line-clamp-2 text-[13px] leading-snug text-muted" :title="agent.description">
              {{ agent.description }}
            </p>
            <p v-if="agent.status" class="mt-0.5 truncate text-[13px] font-semibold" :class="agentStatusTones[agent.status.kind]">
              {{ agent.status.label }}
            </p>
          </div>
          <MenuButton
            v-if="state.installationRole === 'owner' && agent.id !== MAIN_AGENT_ID"
            :label="`More for ${agent.name}`"
            :trigger-class="[iconButton, 'relative z-1 -mt-1 -mr-1.5']"
            :width="220"
          >
            <template #trigger>
              <Icon :name="MoreHorizontal" :size="17" />
            </template>
            <template #default="{ select }">
              <button
                type="button"
                role="menuitem"
                tabindex="-1"
                class="menu-item text-danger"
                @click="select(() => deleting = agent)"
              >
                <Icon :name="Trash2" :size="16" />Delete {{ agent.name }}
              </button>
            </template>
          </MenuButton>
        </div>
        <div class="mt-auto flex min-w-0 items-end gap-3">
          <p class="grid min-w-0 flex-1 gap-0.5 text-xs text-muted">
            <span class="truncate" :title="agent.modelLabel">{{ `${codingAgents[agent.provider || 'codex'].label} · ${agent.modelLabel}` }}</span>
            <span>{{ agentAccessText(agent) }}</span>
          </p>
          <NewConversationLink
            v-if="canStartChatAs(agent.id)"
            :query="{ agent: agent.id }"
            class="press relative z-1 inline-flex min-h-8.5 shrink-0 items-center gap-2 rounded-[10px] bg-variant px-3 text-[13px] font-semibold text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:min-h-11"
          >
            <Icon :name="MessageCircle" :size="15" />New task<span class="sr-only"> for {{ agent.name }}</span>
          </NewConversationLink>
        </div>
      </li>
    </ul>
  </div>
  <Empty
    v-else-if="listKnown('agents')"
    title="Meet your first agent"
    description="Create a profile with the right instructions and model for the job."
  >
    <RouterLink v-if="state.installationRole === 'owner'" to="/agents/new" :class="primaryLink">
      <Icon :name="Plus" :size="16" />Create an agent
    </RouterLink>
  </Empty>
  <RemovalDialog
    v-if="deleting"
    :name="deleting.name"
    :remove="() => remove(deleting!.id)"
    :return-focus="heading"
    @close="deleting = null"
  />
</template>

<style scoped>
.agent-card { background-image: radial-gradient(70% 90% at 0 0, color-mix(in srgb, var(--agent-color) 11%, transparent), transparent); }
</style>
