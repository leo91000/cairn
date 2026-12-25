<script setup lang="ts">
import type {
  Agent,
  PluginProject,
  Project,
} from '../../../../packages/contracts/contracts'
import type { ProjectSettings } from '../../../../packages/contracts/generated/typescript/ProjectSettings'
import type { Catalog } from '../plugins'
import {
  computed,
  inject,
  nextTick,
  onMounted,
  ref,
  watch,
} from 'vue'
import { providers as codingAgents } from '../../../../packages/contracts/accounts'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { createProject } from '../../../../packages/contracts/generated/createProject'
import { deleteAgent } from '../../../../packages/contracts/generated/deleteAgent'
import { deleteProject } from '../../../../packages/contracts/generated/deleteProject'
import { getAgentPluginGrants } from '../../../../packages/contracts/generated/getAgentPluginGrants'
import { importProject } from '../../../../packages/contracts/generated/importProject'
import { listPluginPackages } from '../../../../packages/contracts/generated/listPluginPackages'
import { replaceProject } from '../../../../packages/contracts/generated/replaceProject'
import { accessSummary } from '../agent-access'
import { analytics } from '../analytics'
import {
  api,
  canStartChatAs,
  listStatus,
  notify,
  refresh,
  state,
} from '../api'
import AgentAvatar from '../components/AgentAvatar.vue'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import MenuButton from '../components/MenuButton.vue'
import Modal from '../components/Modal.vue'
import NewConversationLink from '../components/NewConversationLink.vue'
import PluginProjectPicker from '../components/PluginProjectPicker.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import VirtualSelect from '../components/VirtualSelect.vue'
import { agentStatuses, agentStatusTones } from '../fil-home'
import {
  FolderGit2,
  GitBranch,
  MessageCircle,
  MoreHorizontal,
  Pencil,
  Plus,
  Trash2,
} from '../icons'
import { pluginRequest } from '../plugin-operations'
import { pluginSources } from '../plugin-sources'
import { instanceNoun } from '../plugins'
import { useResourceSave } from '../resourceSave'
import { identityColor } from '../signal'
import {
  buttonBase,
  buttonSizes,
  buttonVariants,
  iconButton,
} from '../ui'
import { workspaceFilKey } from '../workspace-actions'

// Agents open their own page; projects are edited in a dialog.
const props = defineProps<{
  kind: 'agents' | 'projects'
}>()
const isAgent = computed(() => props.kind === 'agents')
const items = computed(() => state[props.kind])
const shell = inject(workspaceFilKey, undefined)
// The main agent first, each with what it is doing now.
const agentCards = computed(() => {
  const statuses = shell ? agentStatuses(shell.fil.value) : undefined
  return [...state.agents]
    .sort((a, b) => Number(b.id === MAIN_AGENT_ID) - Number(a.id === MAIN_AGENT_ID))
    .map(agent => ({ ...agent, status: statuses?.get(agent.id) }))
})
const pluginGrantSummaries = ref<Record<string, 'loading' | 'selected' | 'none' | 'unavailable'>>({})
let pluginGrantSummaryGeneration = 0

async function loadPluginGrantSummaries() {
  const generation = ++pluginGrantSummaryGeneration
  if (!isAgent.value || state.installationRole !== 'owner') {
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
  [isAgent, () => state.installationRole, () => JSON.stringify(state.agents.map(agent => [agent.id, agent.revision]))],
  () => void loadPluginGrantSummaries(),
  { immediate: true },
)

function repositoryLabel(origin?: string) {
  if (!origin)
    return 'Local project'
  try {
    const url = new URL(origin.replace(/^git@([^:]+):/, 'ssh://git@$1/'))
    return (url.hostname + url.pathname).replace(/\.git$/, '')
  }
  catch {
    return 'Git repository'
  }
}

const resourceSave = useResourceSave()
const editing = resourceSave.savedId
const pendingCreation = resourceSave.pendingCreation
let openedId: string | null = null
const saveAlert = ref<InstanceType<typeof UiAlert>>()
const open = ref(false)
const revision = ref('')
const deleting = ref<Agent | Project | null>(null)
const busy = ref(false)
const error = ref('')
const form = ref<ProjectSettings>({
  name: '',
  description: '',
  path: '',
  baseBranch: 'main',
  sourceMode: 'remote',
})
// "local", or the key of a plugin's project source to import from.
const projectMode = ref('local')
const instance = ref('')
const picked = ref('')

// Plugin names for the agents' access summary and project sources; members do not see plugins.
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

const sources = computed(() => pluginSources(catalog.value, 'projectSources'))
const importSource = computed(() => editing.value ? undefined : sources.value.find(source => source.key === projectMode.value))
const modes = computed(() => [
  { value: 'local', label: 'Server directory' },
  ...sources.value.map(source => ({ value: source.key, label: source.title, description: source.pluginName })),
])
// An instance is chosen only when the package has several.
const instances = computed(() => (importSource.value?.instances ?? []).map(connection => ({ value: connection.id, label: connection.name, description: connection.status.message || undefined })))
const instanceLabel = computed(() => instanceNoun(catalog.value.packages.find(entry => entry.id === importSource.value?.pluginId)?.manifest))

async function loadCatalog() {
  if (state.installationRole === 'owner')
    catalog.value = await listPluginPackages(api, {}).catch(() => catalog.value)
}

onMounted(loadCatalog)

function chooseSource() {
  instance.value = importSource.value?.instances[0]?.id ?? ''
  picked.value = ''
}

function selectProject(project: PluginProject) {
  picked.value = project.id
  form.value.name = (project.projectName || project.name).slice(0, 100)
  form.value.description = project.description.slice(0, 500)
  form.value.baseBranch = project.defaultBranch || form.value.baseBranch
}

const primaryLink = [buttonBase, buttonVariants.primary, buttonSizes.default].join(' ')

function edit(item?: Project) {
  if (state.installationRole === 'member')
    return

  projectMode.value = 'local'
  instance.value = ''
  picked.value = ''
  // Instances may have been added or paused since the page opened.
  if (!item)
    void loadCatalog()
  revision.value = item?.revision ?? ''
  openedId = item?.id ?? null
  resourceSave.reset(openedId)
  form.value = item
    ? {
        name: item.name,
        path: item.path,
        description: item.description,
        baseBranch: item.baseBranch,
        sourceMode: item.sourceMode,
      }
    : {
        name: '',
        description: '',
        path: '',
        baseBranch: 'main',
        sourceMode: 'remote',
      }
  form.value.sourceMode ??= 'remote'
  error.value = ''
  open.value = true
}

async function projectRequest<T>(path: string, options: RequestInit): Promise<T> {
  const payload = JSON.parse(options.body as string)
  if (path === '/projects/import') {
    // Imports recover by their source identity; the generic form's creation ID
    // belongs only to locally registered projects.
    delete payload.creationId
    return await importProject(pluginRequest, payload) as T
  }

  const saved = options.method === 'PUT'
    ? await replaceProject(api, { projectId: editing.value!, revision: revision.value, settings: form.value })
    : await createProject(api, {
        creationId: payload.creationId,
        settings: {
          name: payload.name,
          path: payload.path,
          description: payload.description,
          baseBranch: payload.baseBranch,
          sourceMode: payload.sourceMode,
        },
      })
  revision.value = saved.revision
  return saved as T
}

async function save() {
  if (busy.value || (importSource.value && !picked.value))
    return
  busy.value = true
  error.value = ''
  let phase: 'save' | 'refresh' = 'save'
  try {
    const importing = importSource.value
    const wasNew = !editing.value
    await resourceSave.save<Project>(`/${props.kind}`, {
      body: () => form.value,
      request: projectRequest,
      createPath: importing ? '/projects/import' : undefined,
      createBody: importing
        ? () => ({
            pluginId: importing.pluginId,
            source: importing.source,
            instance: instance.value,
            id: picked.value,
            name: form.value.name,
            description: form.value.description,
            baseBranch: form.value.baseBranch,
          })
        : undefined,
      onCreated: (created) => {
        revision.value = created.revision
        if (importing) {
          form.value.path = created.path
          form.value.sourceMode = created.sourceMode
        }
      },
    })
    phase = 'refresh'
    await refresh()
    analytics.track(wasNew ? 'project_created' : 'project_updated', wasNew ? { source: importing ? 'plugin' : 'manual' } : undefined)
    open.value = false
    notify('Project saved')
  }
  catch (e) {
    const detail = (e as Error).message
    let summary: string
    if (phase === 'refresh')
      summary = 'Project saved, but the workspace could not be reloaded.'
    else if (editing.value && editing.value !== openedId)
      summary = 'Project saved, but the latest changes could not be saved.'
    else if (pendingCreation.value)
      summary = 'Could not confirm whether the project was saved. Retry to recover it safely.'
    else
      summary = 'Could not save the project.'
    error.value = detail ? `${summary} ${detail}` : summary

    // The alert follows the whole form; bring it above the sticky actions on small screens.
    await nextTick()
    saveAlert.value?.$el.scrollIntoView?.({ block: 'nearest' })
  }
  finally {
    busy.value = false
  }
}

async function remove() {
  if (!deleting.value)
    return

  try {
    if (isAgent.value) {
      await deleteAgent(api, { agentId: deleting.value.id })
      analytics.track('agent_deleted')
    }
    else {
      await deleteProject(api, { projectId: deleting.value.id })
      analytics.track('project_deleted')
    }

    await refresh()
    deleting.value = null
    notify('Removed')
  }
  catch (e) {
    error.value = (e as Error).message
  }
}
</script>

<template>
  <div class="page-heading flex items-center justify-between gap-5 mb-[27px] phone:gap-2.5 phone:flex-wrap phone:mb-[21px]">
    <div>
      <h1>{{ isAgent ? "Agents" : "Projects" }}</h1>
    </div>
    <template v-if="state.installationRole === 'owner'">
      <RouterLink v-if="isAgent" to="/agents/new" :class="primaryLink">
        <Icon :name="Plus" :size="17" />New agent
      </RouterLink>
      <UiButton v-else variant="primary" @click="edit()">
        <Icon :name="Plus" :size="17" />Add project
      </UiButton>
    </template>
  </div>
  <UiAlert v-if="error && !open">
    {{ error }}
  </UiAlert>
  <ResourceListStatus :kind="props.kind" />
  <div v-if="isAgent && items.length" class="@container">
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
                class="block max-w-full truncate after:absolute after:inset-0 after:rounded-[18px] hover:text-accent focus-visible:outline-none focus-visible:after:outline-2 focus-visible:after:-outline-offset-2 focus-visible:after:outline-accent"
                :title="[agent.name, agent.description, agent.model].filter(Boolean).join('\n')"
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
            :trigger-class="[iconButton, 'relative -mt-1 -mr-1.5']"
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
            <span class="truncate" :title="agent.model || 'Provider default'">{{ `${codingAgents[agent.provider || 'codex'].label} · ${agent.model || 'Provider default'}` }}</span>
            <span>{{ agentAccessText(agent) }}</span>
          </p>
          <NewConversationLink
            v-if="canStartChatAs(agent.id)"
            :query="{ agent: agent.id }"
            class="press relative inline-flex min-h-8.5 shrink-0 items-center gap-2 rounded-[10px] bg-variant px-3 text-[13px] font-semibold text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:min-h-11"
          >
            <Icon :name="MessageCircle" :size="15" />New task<span class="sr-only"> for {{ agent.name }}</span>
          </NewConversationLink>
        </div>
      </li>
    </ul>
  </div>
  <div v-else-if="items.length" class="@container">
    <div class="resource-grid grid grid-cols-1 border-t border-line">
      <article
        v-for="item in state.projects"
        :key="item.id"
        class="resource-card grid min-w-0 grid-cols-[36px_minmax(0,1fr)_auto] items-center gap-x-3 border-b border-line py-4 @max-[540px]:grid-cols-[36px_minmax(0,1fr)] @max-[540px]:items-start @max-[540px]:gap-y-2"
      >
        <span class="grid size-9 place-items-center rounded-lg text-accent bg-soft"><Icon :name="FolderGit2" :size="20" /></span>
        <div class="flex min-w-0 items-center gap-5 @max-[540px]:block">
          <div class="min-w-0 flex-1">
            <h2 class="text-sm font-semibold">
              <button
                v-if="state.installationRole === 'owner'"
                class="max-w-full truncate text-left hover:text-accent focus-visible:rounded"
                :title="item.name"
                @click="edit(item)"
              >
                {{ item.name }}
              </button>
              <span v-else>{{ item.name }}</span>
            </h2>
            <p class="mt-0.5 truncate text-xs text-muted" :title="repositoryLabel(item.origin)">
              {{ repositoryLabel(item.origin) }}
            </p>
          </div>
          <div class="flex shrink-0 items-center gap-5 pr-6 text-xs text-muted @max-[540px]:mt-2 @max-[540px]:gap-4 @max-[540px]:pr-0">
            <span class="inline-flex max-w-36 items-center gap-1.5" :title="item.baseBranch"><Icon :name="GitBranch" :size="13" /><span class="truncate">{{ item.baseBranch }}</span></span>
          </div>
        </div>
        <div class="col-start-3 row-start-1 flex items-center justify-between gap-4 @max-[540px]:col-start-2 @max-[540px]:row-start-2">
          <NewConversationLink :query="{ project: item.id }" class="inline-flex min-h-8 items-center gap-2 rounded-lg text-xs font-medium text-accent hover:underline focus-visible:outline-2 focus-visible:outline-accent @max-[540px]:min-h-11">
            <Icon :name="MessageCircle" :size="15" />Start chat
          </NewConversationLink>
          <div v-if="state.installationRole === 'owner'" class="flex items-center gap-1">
            <button
              :class="iconButton"
              :aria-label="`Edit ${item.name}`"
              :title="`Edit ${item.name}`"
              @click="edit(item)"
            >
              <Icon :name="Pencil" :size="15" />
            </button>
            <button
              :class="iconButton"
              :aria-label="`Delete ${item.name}`"
              :title="`Delete ${item.name}`"
              @click="deleting = item"
            >
              <Icon :name="Trash2" :size="15" />
            </button>
          </div>
        </div>
      </article>
    </div>
  </div>
  <Empty
    v-else-if="listStatus[props.kind].phase === 'ready'"
    :title="isAgent ? 'Meet your first agent' : 'Where should the work happen?'"
    :description="
      isAgent
        ? 'Create a profile with the right instructions and model for the job.'
        : 'Choose an existing directory on your server, or import a project through a plugin such as GitHub. Agents work on private copies in their workspaces.'
    "
  >
    <template v-if="state.installationRole === 'owner'">
      <RouterLink v-if="isAgent" to="/agents/new" :class="primaryLink">
        <Icon :name="Plus" :size="16" />Create an agent
      </RouterLink>
      <UiButton v-else @click="edit()">
        <Icon :name="Plus" :size="16" />Add a project
      </UiButton>
    </template>
  </Empty><Modal
    v-if="open"
    :title="`${editing ? 'Edit' : 'New'} project`"
    @close="!busy && (open = false)"
  >
    <form @submit.prevent="save">
      <div class="modal-body form-grid grid grid-cols-[1fr_1fr] gap-5 phone:grid-cols-1 phone:gap-4.5 px-6.5 py-6 phone:p-5">
        <div v-if="!editing" class="col-span-2 phone:col-span-1 grid gap-4">
          <VirtualSelect
            v-model="projectMode"
            label="Add from"
            :disabled="busy || pendingCreation"
            :options="modes"
            @update:model-value="chooseSource"
          />
          <VirtualSelect
            v-if="importSource && instances.length > 1"
            v-model="instance"
            :label="instanceLabel"
            :disabled="busy || pendingCreation"
            :options="instances"
            @update:model-value="picked = ''"
          />
          <PluginProjectPicker
            v-if="importSource && instance"
            :source="importSource"
            :instance="instance"
            :disabled="busy || pendingCreation"
            :selected="picked"
            @select="selectProject"
          />
        </div>
        <label class="span-2 col-span-2 phone:col-span-1">Name<input
          v-model="form.name"
          required
          autofocus
          maxlength="100"
          placeholder="e.g. SheetOM"
        ></label><label class="span-2 col-span-2 phone:col-span-1">Description<textarea
          v-model="form.description"
          rows="2"
          maxlength="500"
          placeholder="A short reminder of what this is for."
        /></label>
        <VirtualSelect
          v-if="!importSource"
          v-model="form.sourceMode"
          label="New work starts from"
          :options="[{ value: 'remote', label: 'Latest remote branch', description: 'Fetch a fresh copy; local files stay untouched' }, { value: 'local', label: 'Local branch snapshot', description: 'Use committed files from the local branch' }]"
        />
        <label v-if="!importSource" class="span-2 col-span-2 phone:col-span-1">Project directory<input
          v-model="form.path"
          required
          placeholder="/workspaces/my-project"
        ><small>Must be inside one of your configured workspace roots.</small></label><label class="span-2 col-span-2 phone:col-span-1">Base branch<input
          v-model="form.baseBranch"
          required
          placeholder="main"
        ><small>Used for new private workspaces.</small></label>
        <UiAlert v-if="error" ref="saveAlert" class="col-span-2 scroll-mb-24 phone:col-span-1">
          {{ error }}
        </UiAlert>
      </div>
      <footer class="modal-actions flex justify-end gap-2.5 bg-surface border-t border-line sticky bottom-0 phone:flex-wrap px-6.5 py-4.5 phone:px-5 phone:py-4">
        <UiButton type="button" :disabled="busy" @click="open = false">
          Cancel
        </UiButton><UiButton variant="primary" type="submit" :disabled="busy || (importSource && !picked)">
          {{ busy ? "Saving…" : "Save project" }}
        </UiButton>
      </footer>
    </form>
  </Modal><Modal v-if="deleting" title="Remove this item?" @close="deleting = null">
    <div class="modal-body px-6.5 py-6 phone:p-5">
      <p>
        Remove “{{ deleting.name }}” from your workspace? Referenced items must
        be removed from tasks first.
      </p>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
    </div>
    <footer class="modal-actions flex justify-end gap-2.5 bg-surface border-t border-line sticky bottom-0 phone:flex-wrap px-6.5 py-4.5 phone:px-5 phone:py-4">
      <UiButton @click="deleting = null">
        Cancel
      </UiButton><UiButton variant="danger" @click="remove">
        Remove
      </UiButton>
    </footer>
  </Modal>
</template>

<style scoped>
.agent-card { background-image: radial-gradient(70% 90% at 0 0, color-mix(in srgb, var(--agent-color) 11%, transparent), transparent); }
</style>
