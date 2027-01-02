<script setup lang="ts">
import type { Agent } from '../../../../packages/contracts/contracts'
import type { AgentBrowserProfile } from '../../../../packages/contracts/generated/typescript/AgentBrowserProfile'
import type { CreateAgentInput } from '../../../../packages/contracts/generated/typescript/CreateAgentInput'
import type { PluginResourceRef } from '../../../../packages/contracts/generated/typescript/PluginResourceRef'
import type { ReplaceAgentInput } from '../../../../packages/contracts/generated/typescript/ReplaceAgentInput'
import type { ExecutionNode } from '../../../../packages/contracts/nodes'
import type {
  AgentDraft,
  Context,
  DelegationEffect,
  Preview,
  ReviewLine,
  SectionId,
  SelectionItem,
} from '../agent-access'
import type { GrantDraft } from '../plugin-grants'
import type { Catalog } from '../plugins'
import {
  computed,
  inject,
  nextTick,
  onMounted,
  ref,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { providers as codingAgents } from '../../../../packages/contracts/accounts'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { createAgent } from '../../../../packages/contracts/generated/createAgent'
import { deleteAgent } from '../../../../packages/contracts/generated/deleteAgent'
import { deleteAgentBrowserProfile } from '../../../../packages/contracts/generated/deleteAgentBrowserProfile'
import { getAgent } from '../../../../packages/contracts/generated/getAgent'
import { getAgentBrowserProfile } from '../../../../packages/contracts/generated/getAgentBrowserProfile'
import { getAgentPluginGrants } from '../../../../packages/contracts/generated/getAgentPluginGrants'
import { listAgents } from '../../../../packages/contracts/generated/listAgents'
import { listNodes } from '../../../../packages/contracts/generated/listNodes'
import { listPluginPackages } from '../../../../packages/contracts/generated/listPluginPackages'
import { previewAgent } from '../../../../packages/contracts/generated/previewAgent'
import { replaceAgent } from '../../../../packages/contracts/generated/replaceAgent'
import { replaceAgentPluginGrants } from '../../../../packages/contracts/generated/replaceAgentPluginGrants'
import { effortLabel } from '../../../../packages/contracts/models'
import { LOCAL_NODE_ID } from '../../../../packages/contracts/nodes'
import { brands } from '../accounts'
import {
  audienceReviewLine,
  backendOf,
  changes,
  chosenFallback,
  draftOf,
  effectiveExclusive,
  errorSection,
  fallbackOf,
  fallbackProblem,
  issues as findIssues,
  machineProblem,
  mainLockedSections,
  nativeReviewNodes,
  needsReview,
  newAgentDraft,
  nodeName,
  nodesFor,
  rebaseDraft,
  reviewLines,
  sandboxHelp,
  sandboxOptionsFor,
  savedDraft,
  selectionSummary,
  skillKey,
  skillLabel,
} from '../agent-access'
import {
  agentTab,
  inlineSections,
  formatListNames as names,
  AGENT_SECTION_TITLES as titles,
} from '../agent-page-meta'
import { useAgentPeople } from '../agent-people'
import { accessSummary } from '../agent-use'
import { analytics } from '../analytics'
import {
  api,
  ApiError,
  canStartChatAs,
  notify,
  refresh,
  state,
} from '../api'
import AccessChip from '../components/AccessChip.vue'
import AgentAccess from '../components/AgentAccess.vue'
import AgentActivity from '../components/AgentActivity.vue'
import AgentAvatar from '../components/AgentAvatar.vue'
import AgentFallbackChoice from '../components/AgentFallbackChoice.vue'
import AgentMcpSection from '../components/AgentMcpSection.vue'
import AgentNodesSection from '../components/AgentNodesSection.vue'
import AgentPeopleSection from '../components/AgentPeopleSection.vue'
import AgentPluginsSection from '../components/AgentPluginsSection.vue'
import AgentPortraitEditor from '../components/AgentPortraitEditor.vue'
import AgentPowers from '../components/AgentPowers.vue'
import AgentReview from '../components/AgentReview.vue'
import AgentSecretReferences from '../components/AgentSecretReferences.vue'
import AgentSelection from '../components/AgentSelection.vue'
import AssistantPicker from '../components/AssistantPicker.vue'
import Icon from '../components/Icon.vue'
import MenuButton from '../components/MenuButton.vue'
import Modal from '../components/Modal.vue'
import NewConversationLink from '../components/NewConversationLink.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import { guardEditorNavigation, useDiscardNavigation } from '../discard-navigation'
import {
  ArrowLeft,
  ArrowUp,
  BookOpen,
  ChevronRight,
  FolderGit2,
  KeyRound,
  MessageCircle,
  MoreHorizontal,
  Plug,
  Server,
  ShieldCheck,
  Trash2,
  TriangleAlert,
  Users,
  Zap,
} from '../icons'
import { findCatalogModel } from '../model-selection'
import { modelCatalogs } from '../models'
import { focusAndReveal, focusIsUnclaimed } from '../navigation-focus'
import {
  changedGrantInstances,
  grantDetails,
  grantKey,
  grantSummary,
  mergeGrantDrafts,
  resourceTypeLabel,
} from '../plugin-grants'
import { pluginRequest } from '../plugin-operations'
import { cachedPluginResourcePath, resolvePluginResourcePath } from '../plugin-resource-paths'
import { useResourceSave } from '../resourceSave'
import { modifier, useSaveShortcut } from '../shortcuts'
import { identityColor } from '../signal'
import { useStickySaveBar } from '../sticky-save-bar'
import { workspaceFilKey } from '../workspace-actions'

const route = useRoute()
const router = useRouter()
const id = computed(() => String(route.params.id))
const isNew = computed(() => id.value === 'new')
// A new agent keeps one creation identity, so retrying after a lost response never duplicates it.
const creation = useResourceSave()
const isMain = computed(() => id.value === MAIN_AGENT_ID)
const section = computed<SectionId | undefined>(() => {
  const value = String(route.query.section ?? '')
  return value in titles ? value as SectionId : undefined
})

const tab = computed(() => agentTab(section.value, isNew.value && !section.value && route.query.tab !== 'access' ? 'settings' : route.query.tab))
// Access lists open in place of the cards; the other sections are read where they are written.
const detail = computed(() => section.value && !inlineSections.includes(section.value) ? section.value : undefined)
const page = ref<HTMLElement>()
const settingsPanel = ref<HTMLElement>()

// The portrait hint can move the focused field without resizing the viewport or save bar.
const topRow = ref<HTMLElement>()
const saveBar = useStickySaveBar(() => settingsPanel.value, () => topRow.value)

const loaded = ref(false)
const loadError = ref('')
const notFound = ref(false)
const agent = ref<Agent | null>(null)
const grants = ref<GrantDraft>({ grants: [], runCredentialInstances: [] })
const savedGrants = ref<GrantDraft>({ grants: [], runCredentialInstances: [] })
const grantsChanged = computed(() => grantKey(grants.value) !== grantKey(savedGrants.value))
const grantsError = ref('')
const saved = ref<AgentDraft>(newAgentDraft())
const draft = ref<AgentDraft>(newAgentDraft())
const nodes = ref<ExecutionNode[]>([])
const catalog = ref<Catalog>({ packages: [], capabilities: [], connections: [] })
// A missing list leaves only its own access section read-only.
const {
  error: catalogError,
  loading: catalogLoading,
  load: loadCatalog,
  retry: retryCatalog,
} = optionalList(
  () => listPluginPackages(api, {}),
  'Plugins could not be loaded.',
  (plugins) => {
    catalog.value = plugins
    void loadSuspension()
  },
)
const {
  error: nodesError,
  loading: nodesLoading,
  load: loadNodes,
  retry: retryNodes,
} = optionalList(
  () => listNodes(api, {}),
  'Machines could not be loaded.',
  (list) => {
    nodes.value = list
  },
)
const suspended = ref<string[]>([])
const busy = ref(false)
const serverError = ref('')
const conflict = ref(false)
const attempted = ref(false)
const fieldErrors = ref<Partial<Record<SectionId, string>>>({})
const review = ref<{
  lines: ReviewLine[]
  delegations: DelegationEffect[]
  nativeNodes: string[]
  reviewed: AgentDraft
} | null>(null)
const reviewError = ref('')
const leaving = ref(false)
const { pendingLeave, confirmLeave, resolveLeave } = useDiscardNavigation()
const deleting = ref(false)
const browserProfile = ref<AgentBrowserProfile | null>(null)
const browserProfileLoading = ref(false)
const browserProfileError = ref('')
const deletingBrowserProfile = ref(false)
const confirmDeleteBrowserProfile = ref(false)
// Account access applies immediately and never joins the unsaved profile draft.
// Creation recovery can bind a persisted profile while the route is still /new.
const persistedId = computed(() => notFound.value ? null : isNew.value ? creation.savedId.value : id.value)
const people = useAgentPeople(persistedId)
// Until access loads, the overview neither claims the agent is private nor shared.
const peopleLoading = computed(() => !!persistedId.value && !people.error.value && !people.loaded.value)
const peopleSummary = computed(() => {
  if (!persistedId.value)
    return 'Only you'
  if (people.error.value)
    return 'Not loaded'
  return people.loaded.value ? accessSummary(people.count.value).long : 'Checking which members can use it'
})

const context = computed<Context>(() => ({
  agentId: agent.value?.id,
  projects: state.projects,
  skills: state.skills,
  mcps: state.mcps,
  nodes: nodes.value,
  packages: catalog.value.packages,
  connections: catalog.value.connections,
  pluginsUnavailable: Boolean(catalogError.value),
  nodesUnavailable: Boolean(nodesError.value),
  workspaceUnavailable: !state.workspaceLoaded,
}))
const access = computed(() => draft.value.access)
const backend = computed(() => backendOf(access.value))
const heldPluginAccess = computed(() => grantsError.value
  ? draft.value.plugins
  : grants.value.grants.map(grant => grant.instanceId))
// Nodes of the agent's execution backend, the only ones it can be granted.
const availableNodes = computed(() => nodesFor(nodes.value, backend.value))
const changed = computed(() => [...new Set([...changes(saved.value, draft.value), ...(grantsChanged.value ? ['plugins' as const] : [])])])
const dirty = computed(() => loaded.value && !notFound.value && changed.value.length > 0)
// Warnings describe all held draft grants; profile writes keep their full-only compatibility list.
const displayDraft = computed(() => ({ ...draft.value, plugins: heldPluginAccess.value }))
const issues = computed(() => loaded.value ? findIssues(displayDraft.value, context.value, isMain.value, isNew.value ? null : id.value) : [])

const unloadedWorkspace = computed(() => {
  const section = detail.value
  if (state.workspaceLoaded || (section !== 'projects' && section !== 'skills' && section !== 'mcps'))
    return null

  const selected = access.value[section]
  const summary = selected === null ? 'All, including future' : selected.length ? `${selected.length} selected` : 'None'
  const limits = section === 'mcps' ? Object.keys(access.value.mcpTools ?? {}).length : 0
  const messages = {
    projects: 'Projects could not be loaded, so this agent’s projects cannot be shown or changed.',
    skills: 'Skills could not be loaded, so this agent’s skills cannot be shown or changed.',
    mcps: 'MCP connections could not be loaded, so this agent’s MCP connections cannot be shown or changed.',
  }
  return {
    message: messages[section],
    summary: limits ? `${summary} · tools limited on ${limits}` : summary,
  }
})

const projectItems = computed<SelectionItem[]>(() => state.projects.map(project => ({ id: project.id, name: project.name, detail: project.description || undefined })))
const permittedSkills = computed(() => state.skills.filter(skill => skill.valid && (skill.scope === 'global' || access.value.projects === null || access.value.projects.includes(skill.scope))))
const skillItems = computed<SelectionItem[]>(() => {
  const chosen = new Set(access.value.skills ?? [])
  const shown = state.skills.filter(skill => permittedSkills.value.includes(skill) || (skill.valid && chosen.has(skillKey(skill))))
  return shown.map((skill) => {
    const { origin } = skillLabel(skillKey(skill), state.projects)
    const ambiguous = shown.filter(other => other.name === skill.name).length > 1
    return {
      id: skillKey(skill),
      name: skill.name,
      label: ambiguous ? `${skill.name} (${origin})` : skill.name,
      detail: origin,
      unavailable: permittedSkills.value.includes(skill) ? undefined : 'Project not allowed',
    }
  })
})

function pluginInstance(id: string) {
  const connection = catalog.value.connections.find(item => item.id === id)
  const manifest = catalog.value.packages.find(entry => entry.id === connection?.pluginId)?.manifest ?? undefined
  return {
    id,
    manifest,
    pluginName: manifest?.name ?? 'Plugin',
    instanceName: connection?.name ?? 'Removed instance',
  }
}

const grantedInstances = computed(() => grants.value.grants.map(item => pluginInstance(item.instanceId)))

const provider = computed(() => codingAgents[draft.value.provider] ?? codingAgents.codex)
const acp = computed(() => draft.value.provider === 'acp')
const grok = computed(() => acp.value && draft.value.model.endsWith('/grok-build[default]'))
const acpBackendAllowed = computed(() => backend.value === 'firecracker' || (grok.value && backend.value === 'native'))
const acpTargets = computed(() => nodesFor(nodes.value, grok.value && backend.value === 'native' ? 'native' : 'firecracker')
  .filter(node => (access.value.nodes === null || access.value.nodes.includes(node.id))
    && node.capabilities.os === 'linux' && node.capabilities.arch === 'x86_64')
  .map(node => nodeName(node, node.id)))
const followupModes = [
  { value: 'autonomous', title: 'Autonomous', detail: 'Schedule useful checks automatically. You can edit or cancel them.' },
  { value: 'ask', title: 'Ask first', detail: 'Suggest a time and wait for your confirmation.' },
  { value: 'disabled', title: 'Disabled', detail: 'Only you can schedule a follow-up.' },
] as const

const modes = computed(() => sandboxOptionsFor(backendOf(access.value)))
const mainAccessHelp = 'The main agent always has access to every project, skill and MCP connection, including future ones. Create another agent for restricted access.'
const detailHelp = computed(() => {
  if (isMain.value && detail.value && mainLockedSections.includes(detail.value))
    return mainAccessHelp
  return detail.value === 'sandbox' ? sandboxHelp(backend.value) : ''
})
const modelHelp = computed(() => {
  if (acp.value)
    return 'An ACP model selects one instance from Connections. That instance supplies the engine version and credentials. Existing conversations keep their original instance.'
  const account = `Uses the shared ${provider.value.label} account pool from Connections. Choosing a model grants no permission.`
  return isNew.value ? account : `${account}\n\nNative configuration: context, native features and advanced options. Installation defaults apply until personalized.`
})
const sandbox = computed(() => modes.value.find(option => option.value === access.value.sandbox) ?? modes.value[0]!)
// Only grants that take effect: the agent may run there and the runtime supports exclusive reservations.
const exclusiveNodes = computed(() => effectiveExclusive(draft.value, nodes.value))
const delegations = computed(() => isNew.value ? [] : catalog.value.connections.filter(connection => connection.agentId === id.value))
const pluginSummary = computed(() => {
  const counts = new Map<string, number>()
  for (const { pluginName } of grantedInstances.value)
    counts.set(pluginName, (counts.get(pluginName) ?? 0) + 1)

  return [...counts].map(([name, count]) => name === '1Password' ? `1Password: ${count} ${count === 1 ? 'account' : 'accounts'}` : count > 1 ? `${name} (${count})` : name).join(' · ')
})

function formatBytes(bytes: number): string {
  if (bytes < 1024)
    return `${bytes} B`
  if (bytes < 1024 * 1024)
    return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
}

const browserProfileDetail = computed(() => {
  if (!browserProfile.value?.hasProfile) {
    return browserProfile.value?.inUse
      ? 'First browser session currently active. Cookies and site storage will be encrypted and saved when it closes.'
      : 'No saved profile yet. Cookies and site storage are encrypted and stored automatically after the first browser session.'
  }

  const parts = [`Encrypted archive: ${formatBytes(browserProfile.value.sizeBytes)}`]
  if (browserProfile.value.updatedAt)
    parts.push(`updated ${new Date(browserProfile.value.updatedAt).toLocaleString()}`)
  if (browserProfile.value.inUse)
    parts.push('currently in use by an active conversation')
  return parts.join(' · ')
})
// Connections whose tools are limited to a chosen few, also under "All, including future".
const limitedMcps = computed(() => state.mcps.filter(connection => connection.id in access.value.mcpTools && (access.value.mcps === null || access.value.mcps.includes(connection.id))))
const disabledMcps = computed(() => state.mcps.filter(connection => !connection.enabled && (access.value.mcps === null || access.value.mcps.includes(connection.id))))

const NAMES = 4
const catalogModel = computed(() => findCatalogModel(modelCatalogs[draft.value.provider]?.catalog.models ?? [], draft.value.provider, draft.value.model))
const fallbackText = computed(() => {
  const fallback = fallbackOf(draft.value)
  if (!fallback)
    return ''
  const name = fallback.provider === draft.value.provider
    ? findCatalogModel(modelCatalogs[fallback.provider].catalog.models, fallback.provider, fallback.model)?.displayName || fallback.model
    : codingAgents[fallback.provider].label
  return name && `then ${name}`
})
const modelText = computed(() => [
  catalogModel.value?.displayName || draft.value.model || `${provider.value.label}, default model`,
  draft.value.reasoning && `${effortLabel(draft.value.reasoning).toLowerCase()} effort`,
  fallbackText.value,
].filter(Boolean).join(', '))
const exclusiveText = computed(() => nodesError.value
  ? 'Not loaded: machines could not be loaded.'
  : exclusiveNodes.value.length
    ? `It can take ${names(exclusiveNodes.value, node => nodeName(nodes.value.find(item => item.id === node), node), 5)} for itself; other conversations there wait.`
    : 'It cannot take a machine for itself.')

/** The first names of what is chosen; "all" shows what exists today. */
function listed<T>(chosen: string[] | null, all: T[], key: (item: T) => string, label: (item: T | undefined, id: string) => string) {
  const ids = chosen ?? all.map(key)
  return {
    names: ids.slice(0, NAMES).map((id): { id: string, name: string, problem?: string } => ({ id, name: label(all.find(item => key(item) === id), id) })),
    more: Math.max(0, ids.length - NAMES),
  }
}

const unavailable = { tone: 'unavailable' as const, label: 'Unavailable' }

const cards = computed(() => {
  const fixed = isMain.value
  // Until projects, skills and MCP connections load, their cards say so instead of guessing.
  const missing = !fixed && !state.workspaceLoaded
  const { projects, skills, mcps } = access.value
  const pluginsMissing = Boolean(catalogError.value || grantsError.value)
  const shared = people.rows.value.filter(row => row.known && row.allowed).map(row => row.email)
  const resources = (section: 'projects' | 'skills' | 'mcps', chosen: string[] | null, total: number, list: ReturnType<typeof listed>) => ({
    section,
    title: titles[section],
    fixed,
    ...(missing
      ? {
          summary: 'Not loaded',
          names: [],
          detail: 'Could not be loaded',
          chip: unavailable,
        }
      : { summary: fixed ? 'All, including future' : selectionSummary(chosen, total), ...list }),
  })
  const machines = listed(access.value.nodes, availableNodes.value, node => node.id, (node, id) => nodeName(node ?? nodes.value.find(item => item.id === id), id))
  machines.names = machines.names.map(item => ({ ...item, problem: machineProblem(item.id, access.value, nodes.value, agent.value?.id) }))
  return [
    { icon: FolderGit2, ...resources('projects', projects, state.projects.length, listed(fixed ? null : projects, state.projects, item => item.id, item => item?.name ?? 'Removed project')) },
    { icon: BookOpen, ...resources('skills', skills, permittedSkills.value.length, listed(fixed ? null : skills, permittedSkills.value, skillKey, (_, key) => skillLabel(key, state.projects).name)) },
    {
      icon: Plug,
      ...resources('mcps', mcps, state.mcps.length, listed(fixed ? null : mcps, state.mcps, item => item.id, item => item?.name ?? 'Removed connection')),
      ...(missing || (!disabledMcps.value.length && !limitedMcps.value.length)
        ? {}
        : { detail: [limitedMcps.value.length ? `Tools limited on ${names(limitedMcps.value.map(connection => connection.name), name => name)}` : '', disabledMcps.value.length ? `${names(disabledMcps.value.map(connection => connection.name), name => name)} disabled` : ''].filter(Boolean).join(' · ') }),
    },
    {
      section: 'plugins' as const,
      icon: KeyRound,
      title: titles.plugins,
      ...(pluginsMissing
        ? {
            summary: 'Not loaded',
            names: [],
            detail: 'Plugin access could not be loaded',
            chip: unavailable,
          }
        : {
            summary: pluginSummary.value || 'None',
            names: grantedInstances.value.slice(0, NAMES).map(({ id, pluginName, instanceName }) => ({ id, name: `${pluginName} “${instanceName}”` })),
            more: Math.max(0, grantedInstances.value.length - NAMES),
          }),
      ...(delegations.value.length ? { detail: delegations.value.map(item => `Answers on ${item.name}`).join(' · ') } : {}),
    },
    {
      section: 'nodes' as const,
      icon: Server,
      title: titles.nodes,
      ...(nodesError.value
        ? {
            summary: 'Not loaded',
            names: [],
            detail: 'Machines could not be loaded',
            chip: unavailable,
          }
        : {
            summary: `${backend.value === 'native' ? 'Native process · ' : ''}${selectionSummary(access.value.nodes, availableNodes.value.length)}`,
            ...machines,
            detail: access.value.nodes?.length === 0 ? 'Cannot run anywhere' : undefined,
          }),
    },
    {
      section: 'people' as const,
      icon: Users,
      title: titles.people,
      summary: peopleSummary.value,
      names: peopleLoading.value || people.error.value ? [] : shared.slice(0, NAMES).map(email => ({ id: email, name: email })),
      more: peopleLoading.value || people.error.value ? 0 : Math.max(0, shared.length - NAMES),
      ...(people.error.value ? { chip: unavailable, detail: 'Who can use it could not be loaded' } : {}),
    },
    {
      section: 'sandbox' as const,
      icon: ShieldCheck,
      title: titles.sandbox,
      summary: sandbox.value.label,
      names: [],
      detail: sandbox.value.description,
    },
  ].map(card => ({ ...card, changed: changed.value.includes(card.section), error: Boolean(fieldErrors.value[card.section]) }))
})

const glance = computed(() => {
  const tools = [...grantedInstances.value.map(item => item.pluginName), ...(access.value.mcps ?? state.mcps.map(item => item.id)).map(id => state.mcps.find(item => item.id === id)?.name ?? 'Removed connection')]
  const count = (chosen: string[] | null, noun: string) => chosen === null || isMain.value ? `Every ${noun}` : chosen.length === 1 ? `1 ${noun}` : `${chosen.length || 'No'} ${noun}s`
  return [
    {
      section: 'model' as const,
      icon: brands[draft.value.provider].icon,
      iconClass: brands[draft.value.provider].text,
      label: 'Model',
      text: modelText.value,
    },
    {
      section: 'projects' as const,
      icon: FolderGit2,
      label: 'Projects',
      text: count(access.value.projects, 'project'),
    },
    {
      section: (grantedInstances.value.length ? 'plugins' : 'mcps') as SectionId,
      icon: Plug,
      label: 'Tools',
      text: catalogError.value || grantsError.value || (!isMain.value && !state.workspaceLoaded) ? 'Not loaded' : isMain.value && !grantedInstances.value.length ? 'Every MCP connection' : names([...new Set(tools)], name => name) || 'No tools',
    },
    {
      section: 'nodes' as const,
      icon: Server,
      label: 'Machines',
      text: nodesError.value ? 'Not loaded' : access.value.nodes === null ? 'Any machine' : names(access.value.nodes, node => nodeName(nodes.value.find(item => item.id === node), node)) || 'No machine',
    },
  ]
})

const shell = inject(workspaceFilKey, undefined)
const working = computed(() => !!shell?.fil.value.live.some(item => item.agentKey === id.value && item.kind === 'running'))
const color = computed(() => identityColor(isNew.value ? draft.value.name || 'New agent' : id.value))
const canAsk = computed(() => !isNew.value && loaded.value && !loadError.value && !notFound.value && canStartChatAs(id.value))

function apply(found: Agent) {
  agent.value = found
  saved.value = draftOf(found)
  draft.value = draftOf(found)
  fieldErrors.value = {}
  attempted.value = false
}

let suspensionRequest = 0

async function loadSuspension() {
  const request = ++suspensionRequest
  const target = agent.value
  if (!delegations.value.length || !target) {
    suspended.value = []
    return
  }

  try {
    const preview = await previewAgent(api, {
      agentId: id.value,
      revision: target.revision,
      settings: saved.value,
      review: { nativeNodeReviews: [], reapproveDelegations: [] },
    })
    if (request === suspensionRequest && target === agent.value)
      suspended.value = preview.delegations.filter(item => item.suspended).map(item => item.id)
  }
  catch {
    // Keep the last known badges until a fresh preview succeeds.
  }
}

// Reloads projects, skills and MCP connections; a failure leaves them flagged as not loaded.
async function loadWorkspace() {
  await refresh().catch(() => {})
}

const workspaceLoading = ref(false)

async function retryWorkspace() {
  workspaceLoading.value = true
  try {
    await loadWorkspace()
  }
  finally {
    workspaceLoading.value = false
  }
}

function optionalList<T>(read: () => Promise<T>, fallback: string, applyRetry: (result: T) => void) {
  const error = ref('')
  const loading = ref(false)

  async function load() {
    try {
      const result = await read()
      error.value = ''
      return result
    }
    catch (e) {
      error.value = (e as Error).message || fallback
      return null
    }
  }

  async function retry() {
    loading.value = true
    try {
      const result = await load()
      if (result !== null)
        applyRetry(result)
    }
    finally {
      loading.value = false
    }
  }

  return {
    error,
    loading,
    load,
    retry,
  }
}

async function loadBrowserProfile(targetId = agent.value?.id ?? id.value) {
  if (isNew.value && !agent.value)
    return
  browserProfileLoading.value = true
  browserProfileError.value = ''
  try {
    browserProfile.value = await getAgentBrowserProfile(api, { agentId: targetId })
  }
  catch (e) {
    browserProfileError.value = (e as Error).message || 'Browser profile status could not be loaded.'
  }
  finally {
    browserProfileLoading.value = false
  }
}

async function clearBrowserProfile() {
  if (isNew.value || deletingBrowserProfile.value)
    return
  deletingBrowserProfile.value = true
  browserProfileError.value = ''
  try {
    const result = await deleteAgentBrowserProfile(api, { agentId: agent.value?.id ?? id.value })
    analytics.track('agent_browser_profile_deleted', { had_profile: result.deleted })
    confirmDeleteBrowserProfile.value = false
    notify(result.deleted ? 'Browser profile deleted' : 'No browser profile was stored')
    await loadBrowserProfile()
  }
  catch (e) {
    browserProfileError.value = (e as Error).message || 'Could not delete browser profile.'
    confirmDeleteBrowserProfile.value = false
  }
  finally {
    deletingBrowserProfile.value = false
  }
}

async function loadGrants(expectedAgent = agent.value): Promise<boolean> {
  if (isNew.value && !agent.value)
    return true
  try {
    const result = await getAgentPluginGrants(api, { agentId: expectedAgent?.id ?? id.value })
    if (expectedAgent && result.revision !== expectedAgent.revision) {
      conflict.value = true
      serverError.value = 'Agent changed while loading plugin access. Reload before editing grants.'
      throw new Error(serverError.value)
    }

    savedGrants.value = structuredClone(result)
    grants.value = structuredClone(result)
    grantsError.value = ''
    return true
  }
  catch (e) {
    grantsError.value = (e as Error).message
    return false
  }
}

const grantEffect = 'Plugin permission checks apply immediately, including in running conversations. Credentials already loaded into those runs remain available until they finish.'

function instanceLabel(id: string) {
  const { pluginName, instanceName } = pluginInstance(id)
  return `${pluginName} · ${instanceName}`
}

function resourceName(instance: string, root: PluginResourceRef) {
  const manifest = pluginInstance(instance).manifest
  return (manifest && cachedPluginResourcePath(manifest.id, instance, root))
    || `${resourceTypeLabel(manifest?.resources ?? [], root.resourceType)} · ${root.id}`
}

/** Names the resource roots the review lists; after a few seconds it falls back to their type and id. */
async function resolveGrantResourceNames() {
  const roots = changedGrantInstances(savedGrants.value, grants.value).flatMap((instance) => {
    const manifest = pluginInstance(instance).manifest
    const held = [savedGrants.value, grants.value].flatMap(draft => draft.grants.filter(item => item.instanceId === instance))
    return manifest
      ? held.flatMap(grant => grant.access.type === 'selected' ? grant.access.contributions.flatMap(item => item.resources) : []).map(root => ({ manifest, instance, root }))
      : []
  })
  if (!roots.length)
    return

  const resolutions = Promise.all(roots.map(({ manifest, instance, root }) => resolvePluginResourcePath(pluginRequest, manifest.id, instance, root).catch(() => null)))
  await Promise.race([resolutions, new Promise(resolve => setTimeout(resolve, 5000))])
}

function grantReviewLines(): ReviewLine[] {
  if (!grantsChanged.value)
    return []
  const lines: ReviewLine[] = changedGrantInstances(savedGrants.value, grants.value).map((instance) => {
    const previous = savedGrants.value.grants.find(item => item.instanceId === instance)
    const current = grants.value.grants.find(item => item.instanceId === instance)
    const title = instanceLabel(instance)
    const change = `${grantSummary(savedGrants.value, instance)} → ${grantSummary(grants.value, instance)}`
    const granted = grantDetails(grants.value, instance, pluginInstance(instance).manifest, root => resourceName(instance, root))
    const removed = previous && !current
    return {
      kind: removed ? 'reduction' as const : 'secret' as const,
      ...(removed ? { requiresReview: true } : {}),
      section: 'plugins' as const,
      title,
      change,
      details: [...(granted.length ? granted : ['No contribution of this instance remains granted.']), grantEffect],
      text: `${title}: ${change}`,
    }
  })

  const suppliers = (draft: GrantDraft) => draft.runCredentialInstances.map(instanceLabel).join(', ') || 'None'
  if (JSON.stringify(savedGrants.value.runCredentialInstances.toSorted()) !== JSON.stringify(grants.value.runCredentialInstances.toSorted())) {
    const change = `${suppliers(savedGrants.value)} → ${suppliers(grants.value)}`
    lines.push({
      kind: 'secret',
      section: 'plugins',
      title: 'Run credentials',
      change,
      details: [`Credentials give direct access as the service account and void tool resource restrictions.${savedGrants.value.runCredentialInstances.some(instance => !grants.value.runCredentialInstances.includes(instance)) ? ' Active runs keep credentials already loaded until they finish.' : ''}`],
      text: `Run credentials: ${change}`,
    })
  }

  return lines
}

async function load() {
  loadError.value = ''
  loaded.value = false
  try {
    const [agents, nodeList, plugins] = await Promise.all([
      listAgents(api, {}).then(output => output.agents),
      loadNodes(),
      loadCatalog(),
      // Usually loaded with the workspace already: only fetched again when it is not.
      state.workspaceLoaded ? Promise.resolve() : loadWorkspace(),
    ])
    if (nodeList)
      nodes.value = nodeList
    if (plugins)
      catalog.value = plugins
    if (isNew.value) {
      saved.value = newAgentDraft()
      draft.value = newAgentDraft()
    }
    else {
      const found = agents.find(item => item.id === id.value)
      if (!found) {
        notFound.value = true
        return
      }

      apply(found)
      await loadGrants()
      void loadBrowserProfile()
      void loadSuspension()
      void people.load()
    }
  }
  catch (e) {
    loadError.value = (e as Error).message
  }
  finally {
    loaded.value = true
  }
}

function validate() {
  const errors: Partial<Record<SectionId, string>> = {}
  if (!draft.value.name.trim())
    errors.identity = 'Enter a name for this agent.'
  const limit = draft.value.timeoutMinutes
  if (limit !== 0 && !(Number.isInteger(limit) && limit >= 1 && limit <= 720))
    errors.advanced = 'Enter a time limit between 1 and 720 minutes, or choose no time limit.'
  const fallback = fallbackProblem(draft.value)
  if (fallback)
    errors.model = fallback
  if (acp.value) {
    if (!draft.value.model)
      errors.model = 'Choose an ACP instance and model.'
    if (!acpBackendAllowed.value)
      errors.nodes = grok.value ? 'Choose a Linux x86-64 native machine or Firecracker VM.' : 'Choose Firecracker VM and grant access to a Linux x86-64 machine for ACP.'
    if (access.value.sandbox !== 'yolo')
      errors.sandbox = 'ACP only supports YOLO access.'
  }

  fieldErrors.value = errors
  return !Object.keys(errors).length
}

watch(draft, () => {
  if (attempted.value)
    validate()
}, { deep: true })

function body(reapprove: string[] = [], nativeNodes: string[] = [], settings = draft.value): ReplaceAgentInput {
  // Also set once a new agent exists: a recovery update must not overwrite another client's change.
  const revision = agent.value?.revision
  // Only a loaded connection list says which ones were deleted.
  const profile = savedDraft(settings, state.workspaceLoaded && state.installationRole === 'owner' ? state.mcps.map(connection => connection.id) : undefined)
  return {
    agentId: agent.value?.id ?? id.value,
    revision: revision ?? '',
    // The agent a recovered creation finds can have a fallback removed here meanwhile.
    settings: { ...profile, fallback: chosenFallback(agent.value ?? {}, fallbackOf(settings)) },
    review: { reapproveDelegations: reapprove, nativeNodeReviews: nativeNodes },
  }
}

/** Goes to what has to change: the field itself where one is wrong, else its section. */
async function showError(target: SectionId) {
  if (section.value !== target)
    await router.push({ query: { section: target } })
  // The section takes the focus when it opens; the field takes it from there.
  await nextTick()
  await nextTick()
  focusAndReveal(page.value?.querySelector<HTMLElement>(`[data-agent-field="${target}"][aria-invalid="true"]`) ?? null) || showSection(target)
}

/** A section opens on its title, at the top of the page so that what follows it shows too. */
function showSection(target: SectionId) {
  const title = page.value?.querySelector<HTMLElement>(`#agent-section-${target}`)
  title?.scrollIntoView({ block: 'start' })
  title?.focus({ preventScroll: true })
}

const errorTitle = (target: SectionId) => target === 'identity' ? 'Name' : target === 'advanced' ? 'Time limit' : titles[target]

async function requestSave() {
  if (busy.value || conflict.value)
    return
  attempted.value = true
  serverError.value = ''
  if (!validate()) {
    await showError(Object.keys(fieldErrors.value)[0] as SectionId)
    return
  }

  // One picture of the draft for the preview, the review and the save: what changes meanwhile is
  // neither shown as reviewed nor sent.
  const reviewed: AgentDraft = JSON.parse(JSON.stringify(draft.value))
  busy.value = true
  try {
    await resolveGrantResourceNames()
  }
  finally {
    busy.value = false
  }

  let lines = [...reviewLines(saved.value, reviewed, context.value), ...grantReviewLines()]
  let effects: DelegationEffect[] = []
  let current: Preview | null = null
  if (persistedId.value && (changes(saved.value, reviewed).length || grantsChanged.value)) {
    busy.value = true
    try {
      // The server says which queued or running work and which delegations the change affects.
      const preview = await previewAgent(api, body([], [], reviewed))
      lines = [...reviewLines(saved.value, reviewed, context.value, preview.runs), ...grantReviewLines()]
      effects = preview.delegations.filter(item => item.suspended)
      current = preview
    }
    catch (e) {
      failed(e)
      return
    }
    finally {
      busy.value = false
    }
  }

  if (lines.some(line => line.kind === 'power' || line.kind === 'secret')) {
    busy.value = true
    try {
      if (persistedId.value) {
        if (!current)
          current = await previewAgent(api, body([], [], reviewed))
        await people.load()
        if (people.error.value || (!people.loaded.value))
          throw new Error(people.error.value || 'Who can use this agent could not be loaded.')
      }

      const memberRows = people.rows.value
        .filter(row => row.allowed)
        .map(row => row.known ? row.email || 'Member' : 'Former member (access ends at membership check)')
      const audience = {
        accounts: ['Installation owner', ...new Set(memberRows)],
        hookRules: current?.hookRules ?? [],
      }
      // Plugin grant changes are powers too, so the audience line follows them.
      lines = [...lines, audienceReviewLine(audience, reviewed.access.installation)]
    }
    catch (e) {
      failed(e)
      return
    }
    finally {
      busy.value = false
    }
  }

  // Powers, secrets, interrupted work and delegations this edit suspends deserve a look; anything
  // else saves directly.
  if (needsReview(lines, current)) {
    reviewError.value = ''
    review.value = {
      lines,
      delegations: effects,
      nativeNodes: nativeReviewNodes(reviewed, context.value),
      reviewed,
    }
    return
  }

  await commit([], reviewed)
}

function failed(e: unknown) {
  const message = (e as Error).message
  if (e instanceof ApiError && e.status === 409) {
    conflict.value = true
    review.value = null
  }

  if (review.value)
    reviewError.value = message
  else
    serverError.value = message
  const target = errorSection(message)
  if (target && !conflict.value)
    fieldErrors.value = { ...fieldErrors.value, [target]: message }
}

async function requireCodingAgentConnection(value: AgentDraft['provider']) {
  const models = modelCatalogs[value]
  await models.checkConnection()
  if (models.connection.failed)
    throw new Error(`Couldn’t check the ${codingAgents[value].label} connection. Try saving again.`)
  if (models.catalog.connected === false)
    throw new Error(`Connect ${codingAgents[value].label} in Connections or choose another coding agent.`)
}

async function requireFallbackConnection(next: { provider: AgentDraft['provider'] } | null, saved: { provider: AgentDraft['provider'] } | null) {
  if (next && next.provider !== saved?.provider)
    await requireCodingAgentConnection(next.provider)
}

function differentPermissions(before: AgentDraft, after: AgentDraft) {
  return changes(before, after).some(section => !['identity', 'model', 'advanced'].includes(section))
}

async function retryAgentCreation(input: CreateAgentInput, latest: (id: string) => CreateAgentInput, remember: (settings: AgentDraft) => void): Promise<Agent> {
  async function submitReviewed(reviewed: CreateAgentInput) {
    await requireCodingAgentConnection(reviewed.settings.provider)
    await requireFallbackConnection(fallbackOf(reviewed.settings), null)
    creation.replacePendingCreation(reviewed)
    remember(reviewed.settings)
    return createAgent(api, reviewed)
  }

  async function recover(agentId: string) {
    try {
      return await getAgent(api, { agentId })
    }
    catch (error) {
      if (error instanceof ApiError && error.status === 404)
        return null
      // A failed lookup is not a rejection of the earlier POST.
      throw new Error((error as Error).message, { cause: error })
    }
  }

  const agentId = input.creationId
  if (agentId) {
    const reviewed = latest(agentId)
    // Never replay a superseded grant, even briefly before the recovery PUT.
    if (input.settings.access.agentAdministration || reviewed.settings.access.agentAdministration || differentPermissions(input.settings, reviewed.settings)) {
      return await recover(agentId) ?? submitReviewed(reviewed)
    }

    try {
      await requireCodingAgentConnection(input.settings.provider)
    }
    catch (connectionError) {
      // Recover a committed identity without asking an unavailable engine to create it again.
      const recovered = await recover(agentId)
      if (recovered)
        return recovered

      const current = latest(agentId)
      if (current.settings.provider === input.settings.provider)
        throw connectionError
      return submitReviewed(current)
    }
  }

  return createAgent(api, input)
}

async function commit(reapprove: string[], reviewed = review.value?.reviewed ?? draft.value) {
  // What is typed while the save is on its way stays in the draft, as a change not saved yet.
  let submitted: AgentDraft = JSON.parse(JSON.stringify(reviewed))

  function adopt(found: Agent) {
    const next = draftOf(found)
    draft.value = rebaseDraft(submitted, draft.value, next)
    saved.value = next
    submitted = draftOf(found)
  }

  const nativeNodes = review.value?.nativeNodes ?? []
  busy.value = true
  serverError.value = ''
  reviewError.value = ''
  // An explicit reapproval belongs to the revision-checked profile API, even for grant-only edits.
  const profileChanged = isNew.value || changes(saved.value, submitted).length > 0 || reapprove.length > 0
  let result: Agent
  try {
    // A creation still to confirm is recovered first: its new fallback is checked with the update.
    if (!creation.pendingCreation.value)
      await requireFallbackConnection(fallbackOf(submitted), fallbackOf(saved.value))

    if (isNew.value) {
      const replaying = creation.pendingCreation.value
      if (!agent.value && !replaying)
        await requireCodingAgentConnection(submitted.provider)
      const latestCreation = (creationId: string): CreateAgentInput => {
        const { settings, review } = body(reapprove, nativeNodes, submitted)
        return { creationId, settings, review }
      }

      let original = submitted
      const remember = (settings: AgentDraft) => {
        original = settings
      }

      result = await creation.save<Agent, CreateAgentInput>({
        creation: latestCreation,
        create: (input) => {
          remember(input.settings)
          return replaying ? retryAgentCreation(input, latestCreation, remember) : createAgent(api, input)
        },
        update: async () => {
          const input = body(reapprove, nativeNodes, submitted)
          if (input.settings.provider !== agent.value?.provider)
            await requireCodingAgentConnection(input.settings.provider)
          if (replaying)
            await requireFallbackConnection(fallbackOf(submitted), fallbackOf(saved.value))
          return replaceAgent(api, input)
        },
        // A replayed creation updates the agent it created, at that agent's revision.
        onCreated: (created) => {
          agent.value = created
          saved.value = draftOf(created)
          const trusted = original.access.agentAdministration || created.access.agentAdministration || draft.value.access.agentAdministration
          const mismatch = trusted ? changes(saved.value, draft.value).length > 0 : differentPermissions(saved.value, draft.value)
          if (replaying && (mismatch || grantsChanged.value)) {
            // Compare against the last POST to preserve an explicit local
            // revocation as well as a concurrent revocation from another device.
            draft.value = rebaseDraft(original, draft.value, saved.value)
            void people.load()
            const message = grantsChanged.value
              ? 'Agent recovered. Reload the agent to review outstanding plugin grants.'
              : 'Agent recovered. Reload to review its permissions and your outstanding edits.'
            throw new ApiError(message, 409)
          }
        },
      })
    }
    else if (profileChanged) {
      if (submitted.provider !== saved.value.provider)
        await requireCodingAgentConnection(submitted.provider)
      result = await replaceAgent(api, body(reapprove, nativeNodes, submitted))
    }
    else {
      result = agent.value!
    }

    agent.value = result
    adopt(result)
    if (grantsChanged.value) {
      const updated = await replaceAgentPluginGrants(api, {
        agentId: result.id,
        revision: result.revision,
        grants: grants.value.grants,
        runCredentialInstances: grants.value.runCredentialInstances,
      })
      savedGrants.value = structuredClone(updated)
      grants.value = structuredClone(updated)
      result = { ...result, revision: updated.revision, plugins: updated.grants.filter(item => item.access.type === 'full').map(item => item.instanceId) }
    }
  }
  catch (e) {
    failed(e)
    const detail = (e as Error).message
    let summary = ''
    // Once the agent exists, any rejected update is about the newer edits only. A conflict keeps
    // its own message, which asks for a reload.
    if (conflict.value)
      summary = ''
    else if (isNew.value && creation.savedId.value)
      summary = 'Agent saved, but the latest changes could not be saved.'
    else if (isNew.value && creation.pendingCreation.value)
      summary = 'Could not confirm whether the agent was saved. Retry to recover it safely.'
    else if (isNew.value)
      summary = 'Could not save the agent.'
    if (summary) {
      serverError.value = detail ? `${summary} ${detail}` : summary
      if (review.value)
        reviewError.value = serverError.value
    }

    busy.value = false
    return
  }

  review.value = null
  // The saved profile and its revision advance now. A created agent stays on this draft until the
  // workspace is reloaded too: retrying then updates the same agent instead of creating another one.
  agent.value = result
  adopt(result)
  fieldErrors.value = {}
  attempted.value = false

  let completed = false
  try {
    await refresh()
    completed = true
    analytics.track(isNew.value ? 'agent_created' : 'agent_updated', {
      coding_agent: result.provider,
      agent_administration: !!result.access.agentAdministration,
      followup_mode: result.followupMode ?? 'autonomous',
      fallback_agent: result.fallback?.provider ?? 'none',
    })
    notify(isNew.value ? 'Agent created' : 'Agent saved')
  }
  catch (e) {
    serverError.value = `Agent saved, but the workspace could not be reloaded. ${(e as Error).message}`
  }
  finally {
    busy.value = false
  }

  if (isNew.value) {
    if (completed) {
      leaving.value = true
      await router.replace(`/agents/${result.id}`)
    }

    return
  }

  void loadBrowserProfile(result.id)
  void loadSuspension()
}

// Like Android, the owner's edits are kept on top of the newer agent: values they changed keep
// the draft, every other value takes the newer one, and the newer revision becomes the base.
async function reloadAgent() {
  const target = isNew.value ? creation.savedId.value : id.value
  const keepGrantEdits = grantsChanged.value
  busy.value = true
  try {
    // Nodes, plugins and MCP connections may have changed too, as the agent did.
    // The workspace refresh brings the agents too; they are only fetched alone if it fails.
    const [refreshed, nodeList, plugins] = await Promise.all([refresh().then(() => true, () => false), loadNodes(), loadCatalog()])
    // Supplier merging needs the current package mapping. If it is unavailable, keep the local
    // draft intact and let the owner retry instead of treating a new instance as a new package.
    if (keepGrantEdits && !plugins)
      throw new Error(catalogError.value || 'Plugins could not be loaded. Retry the reload.')

    const agents = refreshed ? state.agents : await listAgents(api, {}).then(output => output.agents)
    if (nodeList)
      nodes.value = nodeList
    if (plugins)
      catalog.value = plugins
    const found = agents.find(item => item.id === target)
    if (!found) {
      notFound.value = true
      return
    }

    const base = saved.value
    const mine = draft.value
    const baseGrants = structuredClone(JSON.parse(JSON.stringify(savedGrants.value)))
    const mineGrants = structuredClone(JSON.parse(JSON.stringify(grants.value)))
    const grantsReloaded = await loadGrants(found)
    if (!grantsReloaded)
      return

    agent.value = found
    saved.value = draftOf(found)
    void people.load()
    if (keepGrantEdits) {
      const mergedGrants = mergeGrantDrafts(
        baseGrants,
        mineGrants,
        savedGrants.value,
        new Map(plugins!.connections.map(connection => [connection.id, connection.pluginId])),
      )
      grants.value = mergedGrants
    }

    const rebased = rebaseDraft(base, mine, saved.value)
    // Tool choices of deleted MCP connections are dropped.
    if (state.workspaceLoaded && state.installationRole === 'owner')
      rebased.access.mcpTools = Object.fromEntries(Object.entries(rebased.access.mcpTools ?? {}).filter(([connection]) => state.mcps.some(item => item.id === connection)))
    draft.value = rebased
    void loadBrowserProfile(found.id)
    void loadSuspension()
    conflict.value = false
    serverError.value = ''
  }
  catch (e) {
    serverError.value = (e as Error).message
  }
  finally {
    busy.value = false
  }
}

function discard() {
  grants.value = structuredClone(JSON.parse(JSON.stringify(savedGrants.value)))
  draft.value = structuredClone(JSON.parse(JSON.stringify(saved.value)))
  fieldErrors.value = {}
  attempted.value = false
  serverError.value = ''
  conflict.value = false
}

async function remove() {
  busy.value = true
  try {
    await deleteAgent(api, { agentId: id.value })
    analytics.track('agent_deleted')
    await refresh()
    leaving.value = true
    notify('Agent removed')
    await router.push('/agents')
  }
  catch (e) {
    serverError.value = (e as Error).message
    deleting.value = false
  }
  finally {
    busy.value = false
  }
}

function open(target?: SectionId) {
  void router.push({ query: target ? { section: target } : {} })
}

// Closing a list returns to the button that opened it. A tab chosen from a section keeps its focus.
watch(section, async (id, previous) => {
  await nextTick()
  if (section.value !== id || !page.value)
    return

  if (id)
    showSection(id)
  else if (previous && !inlineSections.includes(previous) && focusIsUnclaimed(document))
    focusAndReveal(page.value.querySelector<HTMLElement>(`[data-agent-open="${previous}"]`)) || focusAndReveal(page.value.querySelector<HTMLElement>('h1'))
})

// Going back in the browser removes the field the person was in: the tab on screen takes the focus.
watch(tab, async () => {
  await nextTick()
  if (!section.value && focusIsUnclaimed(document))
    focusAndReveal(page.value?.querySelector<HTMLElement>('[aria-label="Agent sections"] [aria-current="page"]'))
})

// A new agent leaves this page once created, so nothing it holds changes on the way.
const creating = computed(() => isNew.value && busy.value)
let creatingFrom: Element | null = null
watch(creating, (value) => {
  if (value)
    creatingFrom = document.activeElement
})
watch(creating, (value) => {
  if (!value && creatingFrom instanceof HTMLElement && creatingFrom.isConnected && focusIsUnclaimed(document))
    creatingFrom.focus({ preventScroll: true })
}, { flush: 'post' })

useSaveShortcut(() => dirty.value || isNew.value, requestSave)

guardEditorNavigation(() => dirty.value && !leaving.value, confirmLeave, 'id')

onMounted(async () => {
  if (isNew.value && !section.value && route.query.tab !== 'access')
    await router.replace({ query: { section: 'identity' } })
  await load()
  await nextTick()
  // A link straight to a section written further down a tab shows it.
  if (section.value && section.value !== 'identity')
    page.value?.querySelector(`#agent-section-${section.value}`)?.scrollIntoView({ block: 'start' })
})

const barButton = 'press min-h-9 shrink-0 rounded-xl px-3.5 text-[13px] font-semibold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-canvas disabled:opacity-50 phone:min-h-11'
const barPrimary = `${barButton} bg-canvas text-ink`
const pill = 'press pointer-events-auto inline-flex h-9 items-center justify-center gap-2 rounded-full border border-line bg-surface text-[13px] font-semibold text-ink shadow-card hover:bg-raised focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:h-11'
const tabs = computed(() => [
  ...(isNew.value ? [] : [{ tab: 'activity' as const, label: 'Activity', query: {} }]),
  ...(isNew.value ? [{ tab: 'settings' as const, label: 'Settings', query: { tab: 'settings' } }] : []),
  { tab: 'access' as const, label: 'Access', query: { tab: 'access' } },
  ...(isNew.value ? [] : [{ tab: 'settings' as const, label: 'Settings', query: { tab: 'settings' } }]),
].map(item => ({
  ...item,
  changed: changed.value.some(section => agentTab(section, undefined) === item.tab),
  error: Object.keys(fieldErrors.value).some(section => agentTab(section as SectionId, undefined) === item.tab),
})))
const errorCount = computed(() => Object.keys(fieldErrors.value).length)
</script>

<template>
  <div ref="page" class="agent-page relative flex min-h-full w-full min-w-0 flex-col">
    <div aria-hidden="true" class="agent-halo pointer-events-none absolute -inset-x-9 -top-8 h-72 tablet:-inset-x-6 phone:-inset-x-3 phone:h-56" :style="{ '--agent-color': color }" />
    <!-- Sticky counts from inside the pane's padding, which already clears a phone's notch. -->
    <div ref="topRow" class="pointer-events-none sticky top-3.5 z-20 -mt-4.5 flex h-9 shrink-0 items-center gap-2 phone:top-1 phone:-mt-1.5 phone:h-11">
      <RouterLink
        to="/agents"
        class="hidden! w-11 phone:inline-flex!"
        :class="[pill]"
        aria-label="Back to agents"
        data-responsive-nav="/agents"
      >
        <Icon :name="ArrowLeft" :size="18" />
      </RouterLink>
      <div v-if="!isNew && loaded && !loadError && !notFound" class="-mr-5 ml-auto flex items-center gap-2 tablet:-mr-2 phone:mr-0">
        <NewConversationLink
          v-if="canAsk"
          :query="{ agent: id }"
          class="px-4"
          :class="[pill]"
        >
          <Icon :name="MessageCircle" :size="16" />New task<span class="sr-only"> for {{ saved.name }}</span>
        </NewConversationLink>
        <MenuButton :label="`More for ${saved.name}`" :trigger-class="[pill, 'w-9 phone:w-11']" :width="236">
          <template #trigger>
            <Icon :name="MoreHorizontal" :size="18" />
          </template>
          <template #default="{ select }">
            <button
              type="button"
              role="menuitem"
              class="menu-item"
              @click="select(() => router.push({ path: '/rules', query: { agent: id } }))"
            >
              <Icon :name="Zap" :size="16" />Rules for this agent
            </button>
            <button
              v-if="!isMain"
              type="button"
              role="menuitem"
              class="menu-item text-danger"
              @click="select(() => deleting = true)"
            >
              <Icon :name="Trash2" :size="16" />Delete {{ saved.name }}
            </button>
          </template>
        </MenuButton>
      </div>
    </div>

    <div class="@container relative mx-auto w-full max-w-235 min-w-0 flex-1 pt-10 pb-6 phone:pt-5">
      <header class="flex min-w-0 items-center gap-5 phone:gap-3.5" :class="detail ? 'mb-4' : 'mb-6'">
        <AgentAvatar
          v-for="size in [84, 56]"
          :key="size"
          :class="size === 56 ? (detail ? '' : 'hidden! phone:inline-grid!') : (detail ? 'hidden!' : 'phone:hidden!')"
          :name="draft.name || 'New agent'"
          :identity="isNew ? '' : id"
          :size="size"
          :working="working"
        />
        <div class="min-w-0 flex-1">
          <h1 tabindex="-1" class="truncate text-[30px]! leading-tight! font-extrabold! tracking-[-0.035em]! outline-none phone:text-2xl!">
            {{ isNew ? (draft.name.trim() || 'New agent') : (saved.name || 'Agent') }}
          </h1>
          <p v-if="isNew" class="mt-0.5 text-[15px] leading-snug text-muted phone:text-sm">
            It starts with no access: open what it needs.
          </p>
          <p v-else-if="saved.description" class="mt-0.5 line-clamp-2 text-[15px] leading-snug text-muted phone:text-sm">
            {{ saved.description }}
          </p>
        </div>
      </header>

      <div v-if="loadError" class="grid justify-items-start gap-3">
        <UiAlert class="my-0 w-full">
          {{ loadError }}
        </UiAlert>
        <UiButton size="small" @click="load">
          Try again
        </UiButton>
      </div>
      <div v-if="notFound" class="rounded-[18px] border border-dashed border-line p-6 text-sm text-muted">
        This agent no longer exists. <RouterLink to="/agents" class="text-accent hover:underline">
          Back to agents
        </RouterLink>
      </div>

      <template v-else-if="loaded && !loadError">
        <nav class="mb-6.5 flex w-fit max-w-full gap-0.5 rounded-[15px] bg-variant p-1 phone:w-full" aria-label="Agent sections">
          <RouterLink
            v-for="item in tabs"
            :key="item.tab"
            :to="{ query: item.query }"
            class="relative flex h-8.5 items-center justify-center rounded-xl px-4.5 text-[13px] font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent phone:h-10 phone:flex-1 phone:px-2"
            :class="tab === item.tab ? 'bg-surface text-ink shadow-card' : 'text-muted hover:text-ink'"
            :aria-current="tab === item.tab ? 'page' : undefined"
          >
            {{ item.label }}
            <span
              v-if="item.error || item.changed"
              role="img"
              class="absolute top-1.5 right-1.5 size-1.75 rounded-full"
              :class="item.error ? 'bg-danger' : 'bg-accent'"
              :aria-label="item.error ? 'Has an error' : 'Changed'"
            />
          </RouterLink>
        </nav>

        <div v-if="issues.length && !detail && tab !== 'settings'" class="mb-6 rounded-[18px] bg-warning-surface px-5 py-3.5 text-sm text-warning" role="status">
          <p class="flex items-center gap-2 font-semibold">
            <Icon :name="TriangleAlert" :size="16" />{{ issues.length }} {{ issues.length === 1 ? 'thing' : 'things' }} to check
          </p>
          <ul class="mt-1.5 grid gap-1">
            <li v-for="issue in issues" :key="issue.text">
              <button type="button" class="text-left underline-offset-2 hover:underline phone:min-h-11" @click="open(issue.section)">
                {{ issue.text }}
              </button>
            </li>
          </ul>
        </div>

        <AgentActivity
          v-if="tab === 'activity'"
          :agent-id="id"
          :name="saved.name"
          :glance="glance"
          @open="open"
        />

        <section
          v-else-if="detail"
          :inert="creating"
          :aria-labelledby="`agent-section-${detail}`"
          class="grid min-w-0 gap-5"
        >
          <div class="flex min-w-0 items-center gap-2">
            <RouterLink
              :to="{ query: { tab: 'access' } }"
              class="-ml-2 grid size-9 shrink-0 place-items-center rounded-full text-muted hover:bg-hover hover:text-ink phone:size-11"
              :aria-current="undefined"
              aria-label="Back to access"
              title="Back to access"
            >
              <Icon :name="ArrowLeft" :size="18" />
            </RouterLink>
            <h2 :id="`agent-section-${detail}`" tabindex="-1" class="min-w-0 truncate text-lg! font-bold! outline-none">
              {{ titles[detail] }}
            </h2>
            <UiHelp
              v-if="detailHelp"
              class="-ml-1"
              :about="titles[detail]"
              :text="detailHelp"
            />
          </div>
          <UiAlert v-if="fieldErrors[detail]" class="my-0">
            {{ fieldErrors[detail] }}
          </UiAlert>
          <template v-if="detail === 'people'">
            <AgentPeopleSection
              :agent-name="saved.name"
              :is-new="!persistedId"
              :installation="saved.access.installation || access.installation"
              :rows="people.rows.value"
              :invited="people.invited.value"
              :loading="people.loading.value"
              :loaded="people.loaded.value"
              :error="people.error.value"
              :saving="people.saving.value"
              :failure="people.failure.value"
              @retry="people.load"
              @change="people.setAccess"
            />
          </template>

          <template v-else-if="isMain && mainLockedSections.includes(detail)">
            <div class="flex items-center justify-between gap-3 rounded-xl border border-line bg-surface px-5 py-4">
              <span class="min-w-0">
                <span class="block text-sm font-semibold">{{ titles[detail] }}</span>
                <span class="block text-xs text-muted">All, including future</span>
              </span>
              <AccessChip tone="fixed">
                Fixed
              </AccessChip>
            </div>
          </template>

          <div v-else-if="unloadedWorkspace" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
            <p class="text-sm">
              {{ unloadedWorkspace.message }}
            </p>
            <p class="text-sm text-muted">
              {{ unloadedWorkspace.summary }}
            </p>
            <div>
              <UiButton size="small" :disabled="workspaceLoading" @click="retryWorkspace">
                {{ workspaceLoading ? 'Loading…' : 'Try again' }}
              </UiButton>
            </div>
          </div>

          <template v-else-if="detail === 'projects'">
            <AgentSelection
              v-model="draft.access.projects"
              title="Projects"
              noun="project"
              :items="projectItems"
            >
              <template #empty>
                No projects registered yet. <RouterLink to="/projects" class="text-accent hover:underline">
                  Add one in Projects ›
                </RouterLink>
              </template>
              <template #missing>
                Removed project
              </template>
            </AgentSelection>
          </template>

          <template v-else-if="detail === 'skills'">
            <AgentSelection
              v-model="draft.access.skills"
              title="Skills"
              noun="skill"
              :items="skillItems"
              all-help="Every valid skill, including future ones, limited to global skills and those of allowed projects."
            >
              <template #empty>
                No skill is available to this agent. Global skills and skills of allowed projects appear here.
              </template>
              <template #missing="{ id: key }">
                {{ skillLabel(key, state.projects).name }} · {{ skillLabel(key, state.projects).origin }}
              </template>
            </AgentSelection>
          </template>

          <AgentMcpSection v-else-if="detail === 'mcps'" v-model:access="draft.access" :mcps="state.mcps" />

          <template v-else-if="detail === 'plugins'">
            <div v-if="catalogError || grantsError" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
              <p class="text-sm">
                Plugins could not be loaded, so this agent’s plugin access cannot be shown or changed. {{ catalogError || grantsError }}
              </p>
              <ul v-if="heldPluginAccess.length" class="grid gap-1 text-sm text-muted" aria-label="Held plugin access">
                <li v-for="grant in heldPluginAccess" :key="grant">
                  Granted instance {{ grant.slice(0, 8) }}…
                </li>
              </ul>
              <div>
                <UiButton size="small" :disabled="catalogLoading" @click="retryCatalog(); loadGrants()">
                  {{ catalogLoading ? 'Loading…' : 'Try again' }}
                </UiButton>
              </div>
            </div>
            <AgentPluginsSection
              v-else
              v-model:grants="grants"
              :agent-id="isNew ? null : id"
              :packages="catalog.packages"
              :connections="catalog.connections"
              :suspended="suspended"
              :disabled="busy"
            />
            <AgentSecretReferences
              v-if="!isNew && state.installationRole === 'owner'"
              :key="`${state.accountId}:${state.installationId}:${id}`"
              :agent-id="id"
              :disabled="busy"
            />
            <p v-if="!catalogError && !catalog.packages.length" class="text-xs text-muted">
              Plugins add secrets and tools that you grant per agent.
            </p>
          </template>

          <template v-else-if="detail === 'nodes'">
            <div v-if="nodesError" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
              <p class="text-sm">
                Machines could not be loaded, so this agent’s machine access cannot be shown or changed. {{ nodesError }}
              </p>
              <ul class="grid gap-1 text-sm text-muted" aria-label="Held machine access">
                <li v-if="access.nodes === null">
                  Can run on all machines, including future
                </li>
                <li v-for="node in access.nodes ?? []" :key="`run-${node}`">
                  Can run on {{ node === LOCAL_NODE_ID ? 'the current runner' : `machine ${node.slice(0, 8)}…` }}
                </li>
                <li v-if="access.nodes?.length === 0">
                  Cannot run on any machine
                </li>
                <li v-for="node in draft.exclusiveNodes" :key="`exclusive-${node}`">
                  Can reserve {{ node === LOCAL_NODE_ID ? 'the current runner' : `machine ${node.slice(0, 8)}…` }} exclusively
                </li>
              </ul>
              <div>
                <UiButton size="small" :disabled="nodesLoading" @click="retryNodes">
                  {{ nodesLoading ? 'Loading…' : 'Try again' }}
                </UiButton>
              </div>
            </div>
            <AgentNodesSection
              v-else
              v-model:access="draft.access"
              v-model:exclusive-nodes="draft.exclusiveNodes"
              v-model:node-priorities="draft.nodePriorities"
              :nodes="nodes"
              :firecracker-only="acp && !grok"
              :explicit-backend="acp"
              :agent-id="agent?.id"
            />
          </template>

          <template v-else-if="detail === 'sandbox'">
            <fieldset class="grid gap-2.5">
              <legend class="sr-only">
                Execution mode
              </legend>
              <label
                v-for="option in modes"
                :key="option.value"
                class="grid! grid-cols-[auto_1fr] items-start gap-x-3! gap-y-0.5! rounded-xl border px-4 py-3.5 font-normal! text-ink!"
                :class="access.sandbox === option.value ? 'border-accent bg-soft/50' : 'border-line bg-surface'"
              >
                <input
                  v-model="draft.access.sandbox"
                  type="radio"
                  class="mt-1 size-4 w-4!"
                  :value="option.value"
                  :disabled="acp && option.value !== 'yolo'"
                ><span class="text-sm font-semibold">{{ option.label }}</span>
                <small class="col-start-2">{{ option.description }}</small>
              </label>
            </fieldset>
          </template>
        </section>

        <div v-else-if="tab === 'access'" :inert="creating" class="grid min-w-0 gap-3">
          <div v-if="isMain" class="mb-1 flex min-w-0 items-center gap-1 text-sm">
            <p>Its projects, skills and MCP connections are fixed.</p>
            <UiHelp about="fixed access" :text="mainAccessHelp" />
          </div>
          <AgentAccess :cards="cards" @open="open" />
          <section aria-labelledby="agent-section-powers" class="mt-4 grid gap-2.5">
            <h2 id="agent-section-powers" tabindex="-1" class="text-base! font-bold! outline-none">
              {{ titles.powers }}
            </h2>
            <UiAlert v-if="fieldErrors.powers" class="my-0">
              {{ fieldErrors.powers }}
            </UiAlert>
            <AgentPowers
              v-model:access="draft.access"
              :owner="state.installationRole === 'owner'"
              :disabled="busy"
              :exclusive="exclusiveText"
              :profile="isNew ? undefined : { detail: browserProfileLoading ? 'Checking profile…' : browserProfileError || browserProfileDetail, stored: !!browserProfile?.hasProfile, inUse: !!browserProfile?.inUse, deleting: deletingBrowserProfile }"
              @open-nodes="open('nodes')"
              @delete-profile="confirmDeleteBrowserProfile = true"
            />
          </section>
        </div>

        <div
          v-else
          ref="settingsPanel"
          :inert="creating"
          class="grid min-w-0 grid-cols-[minmax(0,1fr)_340px] items-start gap-x-10 gap-y-8 @max-[760px]:grid-cols-1"
        >
          <section class="grid min-w-0 gap-5">
            <h2 id="agent-section-identity" tabindex="-1" class="-mb-2.5 text-base! font-bold! outline-none">
              {{ isNew ? 'Who it is' : titles.identity }}
            </h2>
            <UiAlert v-if="fieldErrors.identity" class="my-0">
              {{ fieldErrors.identity }}
            </UiAlert>
            <!-- An agent is named before it is instructed; later its instructions are what changes. -->
            <template v-for="part in isNew ? ['name', 'instructions'] : ['instructions', 'name']" :key="part">
              <label v-if="part === 'instructions'"><span :class="{ 'sr-only': !isNew }">Instructions</span><textarea
                v-model="draft.instructions"
                rows="9"
                class="max-h-[60vh] min-h-[min(236px,50vh)] rounded-[18px]! px-5! py-4.5! text-[14.5px]! leading-relaxed! phone:text-[16px]! field-sizing-content"
                placeholder="Conventions, responsibilities, or checks this agent should always follow."
              /></label>
              <template v-else>
                <label>Name<input
                  v-model="draft.name"
                  required
                  maxlength="100"
                  placeholder="e.g. Release engineer"
                  data-agent-field="identity"
                  :aria-invalid="Boolean(fieldErrors.identity)"
                ></label>
                <label>Description<textarea
                  v-model="draft.description"
                  rows="2"
                  maxlength="500"
                  placeholder="A short reminder of what this is for."
                /></label>
              </template>
            </template>
            <AgentPortraitEditor
              :key="id"
              :agent-id="isNew ? null : id"
              :name="draft.name"
              :disabled="busy"
            />
          </section>

          <div class="grid min-w-0 gap-8">
            <section aria-labelledby="agent-section-model" class="grid min-w-0 gap-3">
              <div class="flex min-w-0 items-center gap-1">
                <h2 id="agent-section-model" tabindex="-1" class="text-base! font-bold! outline-none">
                  {{ titles.model }}
                </h2>
                <UiHelp :about="titles.model" :text="modelHelp" />
              </div>
              <UiAlert v-if="fieldErrors.model" class="my-0">
                {{ fieldErrors.model }}
              </UiAlert>
              <AssistantPicker
                v-model:provider="draft.provider"
                v-model:model="draft.model"
                v-model:reasoning="draft.reasoning"
                v-model:speed="draft.speed"
                variant="field"
                :disabled="busy"
                :saved-assistant="agent ? saved : undefined"
                :require-connection="!agent || draft.provider !== saved.provider"
                :inherit="!!agent"
                :default-model="agent?.codingAgentDefaults?.[draft.provider]?.model || ''"
                :default-reasoning="agent?.codingAgentDefaults?.[draft.provider]?.reasoning || ''"
                :default-speed="agent?.codingAgentDefaults?.[draft.provider]?.speed || ''"
              />
              <div v-if="acp" class="grid gap-1 text-[13px] text-muted">
                <p v-if="grok">
                  Grok Build requires YOLO access on a Linux x86-64 native machine or Firecracker VM.
                </p>
                <p v-else>
                  ACP requires YOLO access in a Linux x86-64 Firecracker VM. The selected engine controls its own tools inside the VM.
                </p>
                <p v-if="nodesError">
                  Machine compatibility unavailable.
                </p>
                <p v-else>
                  Authorized machines reporting this target: {{ acpTargets.join(', ') || 'None confirmed' }}.
                </p>
                <button
                  v-if="!acpBackendAllowed"
                  type="button"
                  class="justify-self-start font-semibold text-accent"
                  @click="open('nodes')"
                >
                  {{ grok ? 'Choose machines' : 'Choose Firecracker VM and machines' }}
                </button>
                <button
                  v-if="access.sandbox !== 'yolo'"
                  type="button"
                  class="justify-self-start font-semibold text-accent"
                  @click="open('sandbox')"
                >
                  Review execution mode
                </button>
              </div>
              <AgentFallbackChoice
                v-if="!acp || fallbackOf(draft)"
                v-model="draft"
                :saved="saved"
                :agent="agent ?? undefined"
                :disabled="busy"
                :reported="!!fieldErrors.model"
              />
              <RouterLink v-if="!acp && !isNew && !dirty" :to="`/agents/${id}/configuration/${draft.provider}`" class="flex min-h-12 items-center justify-between gap-3 rounded-xl border border-line bg-surface px-4 py-3 text-sm font-semibold hover:bg-soft">
                Native configuration <Icon :name="ChevronRight" :size="16" />
              </RouterLink>
              <UiButton v-else-if="!acp && !isNew" disabled>
                Save the agent to open native configuration
              </UiButton>
            </section>
            <section aria-labelledby="followup-setting" class="grid min-w-0 gap-3">
              <h2 id="followup-setting" class="text-base! font-bold!">
                Conversation follow-ups
              </h2>
              <div role="radiogroup" aria-labelledby="followup-setting" class="overflow-hidden rounded-2xl border border-line bg-surface">
                <label
                  v-for="mode in followupModes"
                  :key="mode.value"
                  class="flex! min-h-17 cursor-pointer flex-row! items-center gap-3! border-b border-line px-4 py-3 last:border-0 hover:bg-hover has-checked:bg-soft"
                >
                  <input
                    type="radio"
                    name="followupMode"
                    :aria-label="mode.title"
                    :checked="(draft.followupMode ?? 'autonomous') === mode.value"
                    class="size-4 w-4! shrink-0 accent-accent"
                    @change="draft.followupMode = mode.value"
                  >
                  <span class="grid gap-0.5">
                    <span class="text-sm font-semibold text-ink">{{ mode.title }}</span>
                    <span class="text-[13px] leading-5 font-normal text-muted">{{ mode.detail }}</span>
                  </span>
                </label>
              </div>
            </section>
            <section aria-labelledby="agent-section-advanced" class="grid min-w-0 gap-3">
              <div class="flex min-w-0 items-center gap-1">
                <h2 id="agent-section-advanced" tabindex="-1" class="text-base! font-bold! outline-none">
                  {{ titles.advanced }}
                </h2>
                <UiHelp :about="titles.advanced" text="Runs that reach the limit stop." />
              </div>
              <UiAlert v-if="fieldErrors.advanced" class="my-0">
                {{ fieldErrors.advanced }}
              </UiAlert>
              <label class="flex-row! items-center gap-2! text-sm font-normal! text-ink!">
                <input
                  type="checkbox"
                  class="size-4 w-4!"
                  :checked="draft.timeoutMinutes === 0"
                  @change="draft.timeoutMinutes = ($event.target as HTMLInputElement).checked ? 0 : 120"
                >No time limit
              </label>
              <label v-if="draft.timeoutMinutes !== 0" class="max-w-60">Time limit (minutes)<input
                v-model.number="draft.timeoutMinutes"
                type="number"
                min="1"
                max="720"
                required
                data-agent-field="advanced"
                :aria-invalid="Boolean(fieldErrors.advanced)"
              ></label>
            </section>
          </div>
        </div>
      </template>
    </div>

    <div
      v-if="loaded && !loadError && !notFound && (canAsk || dirty || isNew || serverError || conflict)"
      ref="saveBar"
      class="agent-dock pointer-events-none sticky bottom-0 z-10 -mx-9 flex shrink-0 justify-center px-6 pt-7 pb-4.5 tablet:-mx-6 phone:-mx-3 phone:px-3 phone:pb-[max(14px,env(safe-area-inset-bottom))]"
    >
      <!-- What scrolls behind the opaque foot of the dock is out of sight, so out of reach. -->
      <span aria-hidden="true" class="pointer-events-auto absolute inset-x-0 bottom-0 h-2/5" />
      <div
        v-if="dirty || isNew || serverError || conflict"
        class="pointer-events-auto relative flex min-h-13 max-w-180 min-w-0 flex-wrap items-center gap-x-5 gap-y-2 rounded-[20px] bg-ink py-2 pr-2 pl-5 text-canvas shadow-pop phone:w-full"
        role="region"
        :aria-label="dirty || isNew || conflict ? 'Unsaved changes' : 'Agent message'"
      >
        <!-- A long message takes its own line on a phone, above the buttons. -->
        <div class="min-w-32 flex-1 basis-32 text-[13px] leading-snug" :class="{ 'phone:basis-52': conflict || serverError || errorCount }">
          <p v-if="conflict || serverError" class="flex items-start gap-2 font-medium wrap-anywhere" role="alert">
            <Icon :name="TriangleAlert" :size="15" class="mt-px shrink-0" />{{ serverError || 'This agent was changed elsewhere. Reload it before saving.' }}
          </p>
          <p v-else-if="errorCount">
            Fix {{ errorCount === 1 ? 'this' : 'these' }} before saving:
            <template v-for="(message, key, index) in fieldErrors" :key="key">
              <button type="button" class="rounded font-semibold underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-canvas phone:min-h-11" @click="showError(key)">
                {{ errorTitle(key) }}
              </button><template v-if="index < errorCount - 1">
                ,
              </template>
            </template>
          </p>
          <p v-else-if="isNew">
            The agent is created with these settings.
          </p>
          <p v-else>
            {{ changed.length }} {{ changed.length === 1 ? 'change' : 'changes' }} not saved
          </p>
        </div>
        <div class="ml-auto flex shrink-0 items-center gap-1">
          <button
            v-if="conflict"
            type="button"
            :class="barPrimary"
            :disabled="busy"
            @click="reloadAgent"
          >
            Reload
          </button>
          <template v-else-if="isNew">
            <RouterLink to="/agents" class="inline-flex items-center" :class="[barButton]">
              Cancel
            </RouterLink>
            <button
              type="button"
              :class="barPrimary"
              :disabled="busy"
              @click="requestSave"
            >
              {{ busy ? 'Creating…' : 'Create agent' }}
            </button>
          </template>
          <!-- An error about something else than an edit, such as a refused deletion. -->
          <button
            v-else-if="!dirty"
            type="button"
            :class="barPrimary"
            @click="serverError = ''"
          >
            Dismiss
          </button>
          <template v-else>
            <button
              type="button"
              :class="barButton"
              :disabled="busy"
              @click="discard"
            >
              Discard
            </button>
            <button
              type="button"
              class="inline-flex items-center gap-2"
              :class="[barPrimary]"
              :disabled="busy"
              @click="requestSave"
            >
              {{ busy ? 'Saving…' : 'Save' }}<span aria-hidden="true" class="text-xs font-medium text-muted phone:hidden">{{ modifier }} S</span>
            </button>
          </template>
        </div>
      </div>
      <NewConversationLink
        v-else
        :query="{ agent: id }"
        class="agent-ask press pointer-events-auto relative flex h-13 w-full max-w-140 min-w-0 items-center gap-3 rounded-[22px] border pr-2 pl-2.5 text-[14.5px] text-muted hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
      >
        <AgentAvatar :name="saved.name" :identity="id" :size="32" />
        <span class="min-w-0 flex-1 truncate">Give a task to {{ saved.name }}…</span>
        <kbd aria-hidden="true" class="keycap phone:hidden!">C</kbd>
        <span aria-hidden="true" class="grid size-9 shrink-0 place-items-center rounded-full bg-primary text-on-primary"><Icon :name="ArrowUp" :size="18" /></span>
      </NewConversationLink>
    </div>

    <AgentReview
      v-if="review"
      :lines="review.lines"
      :administration="draft.access.installation"
      :delegations="review.delegations"
      :busy="busy"
      :error="reviewError"
      @close="review = null"
      @confirm="commit"
    />
    <Modal v-if="pendingLeave" title="Discard unsaved changes?" @close="resolveLeave(false)">
      <div class="px-6.5 py-6 phone:p-5">
        <p class="text-sm">
          {{ changed.length }} unsaved {{ changed.length === 1 ? 'change' : 'changes' }} to this agent will be lost.
        </p>
      </div>
      <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
        <UiButton @click="resolveLeave(false)">
          Keep editing
        </UiButton>
        <UiButton variant="danger" @click="resolveLeave(true)">
          Discard changes
        </UiButton>
      </footer>
    </Modal>
    <Modal v-if="confirmDeleteBrowserProfile" title="Delete persistent browser profile?" @close="!deletingBrowserProfile && (confirmDeleteBrowserProfile = false)">
      <div class="px-6.5 py-6 phone:p-5">
        <p class="text-sm">
          Delete the encrypted Chrome profile stored for “{{ saved.name }}”? All saved browser cookies, sessions and site storage for this agent will be permanently removed.
        </p>
      </div>
      <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
        <UiButton :disabled="deletingBrowserProfile" @click="confirmDeleteBrowserProfile = false">
          Cancel
        </UiButton>
        <UiButton variant="danger" :disabled="deletingBrowserProfile" @click="clearBrowserProfile">
          {{ deletingBrowserProfile ? 'Deleting…' : 'Delete profile' }}
        </UiButton>
      </footer>
    </Modal>
    <Modal v-if="deleting" :title="`Delete ${saved.name}?`" @close="!busy && (deleting = false)">
      <div class="px-6.5 py-6 phone:p-5">
        <p class="text-sm">
          Remove “{{ saved.name }}” from your workspace? Referenced items must be removed from tasks first. Its grants and portrait are deleted.
        </p>
      </div>
      <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
        <UiButton :disabled="busy" @click="deleting = false">
          Cancel
        </UiButton>
        <UiButton variant="danger" :disabled="busy" @click="remove">
          Delete agent
        </UiButton>
      </footer>
    </Modal>
  </div>
</template>

<style scoped>
.agent-halo {
  background: radial-gradient(60% 100% at 50% 0, color-mix(in srgb, var(--agent-color) 16%, transparent), transparent);
}

.agent-dock {
  background: linear-gradient(transparent, var(--color-canvas) 62%);
}

/* The conversation's composer, folded to one line. */
.agent-ask {
  border-color: light-dark(#14365a2e, #8db8e84a);
  background: linear-gradient(120deg, light-dark(#fff, #1d1d27) 45%, light-dark(#e6eef7, #1d2b3d));
  box-shadow: 0 10px 32px -6px light-dark(#222b5026, #0006);
}
</style>
