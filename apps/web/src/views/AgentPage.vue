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
  onBeforeUnmount,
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
import { listPluginPackages } from '../../../../packages/contracts/generated/listPluginPackages'
import { previewAgent } from '../../../../packages/contracts/generated/previewAgent'
import { replaceAgent } from '../../../../packages/contracts/generated/replaceAgent'
import { replaceAgentPluginGrants } from '../../../../packages/contracts/generated/replaceAgentPluginGrants'
import { LOCAL_NODE_ID } from '../../../../packages/contracts/nodes'
import {
  alwaysAvailable,
  audienceReviewLine,
  backendOf,
  changes,
  draftOf,
  effectiveExclusive,
  errorSection,
  issues as findIssues,
  grantablePackages,
  isolationNote,
  mainLockedSections,
  nativeReviewNodes,
  needsReview,
  newAgentDraft,
  nodeName,
  nodesFor,
  rebaseDraft,
  reviewLines,
  sandboxOptionsFor,
  savedDraft,
  selectionSummary,
  skillKey,
  skillLabel,
} from '../agent-access'
import {
  grantChip as chip,
  formatListNames as names,
  AGENT_NAV_GROUPS as navGroups,
  shortCount as short,
  AGENT_SECTION_TITLES as titles,
} from '../agent-page-meta'
import { useAgentPeople } from '../agent-people'
import { accessSummary } from '../agent-use'
import { analytics } from '../analytics'
import {
  api,
  ApiError,
  notify,
  refresh,
  state,
} from '../api'
import AccessChip from '../components/AccessChip.vue'
import AgentAvatar from '../components/AgentAvatar.vue'
import AgentMcpSection from '../components/AgentMcpSection.vue'
import AgentNodesSection from '../components/AgentNodesSection.vue'
import AgentOverview from '../components/AgentOverview.vue'
import AgentPeopleSection from '../components/AgentPeopleSection.vue'
import AgentPluginsSection from '../components/AgentPluginsSection.vue'
import AgentPortraitEditor from '../components/AgentPortraitEditor.vue'
import AgentReview from '../components/AgentReview.vue'
import AgentSelection from '../components/AgentSelection.vue'
import AssistantPicker from '../components/AssistantPicker.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import NewConversationLink from '../components/NewConversationLink.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiSwitch from '../components/UiSwitch.vue'
import { guardEditorNavigation, useDiscardNavigation } from '../discard-navigation'
import {
  ArrowLeft,
  ChevronRight,
  Info,
  Lock,
  MessageCircle,
  Trash2,
  TriangleAlert,
} from '../icons'
import { modelCatalogs } from '../models'
import { useEditorSectionReturn } from '../navigation-focus'
import {
  grantDescription,
  grantDetails,
  grantKey,
  grantSummary,
  mergeGrantDrafts,
  resourceTypeLabel,
} from '../plugin-grants'
import { pluginRequest } from '../plugin-operations'
import { cachedPluginResourcePath, resolvePluginResourcePath } from '../plugin-resource-paths'
import { useResourceSave } from '../resourceSave'
import { useStickySaveBar } from '../sticky-save-bar'
import { buttonBase, buttonSizes, buttonVariants } from '../ui'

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

const {
  editorRoot,
  sectionList,
  overviewPanel,
  editorHeading,
  sectionHeading: heading,
  sectionPanel,
  compactReturn,
} = useEditorSectionReturn(section)

// The portrait hint can move the focused field without resizing the viewport or save bar.
const saveBar = useStickySaveBar(() => section.value === 'identity' ? sectionPanel.value : undefined)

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
// Only a loaded catalogue says which grants exist: on failure, plugin access is shown read-only.
const catalogError = ref('')
// Never restrict from an empty list: when nodes cannot be loaded, node access is read-only.
const nodesError = ref('')
const nodesLoading = ref(false)
const catalogLoading = ref(false)
const suspended = ref<string[]>([])
const busy = ref(false)
const serverError = ref('')
const conflict = ref(false)
const attempted = ref(false)
const fieldErrors = ref<Partial<Record<SectionId, string>>>({})
const review = ref<{ lines: ReviewLine[], delegations: DelegationEffect[], nativeNodes: string[] } | null>(null)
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
const peopleSummary = computed(() => !persistedId.value
  ? { short: 'Only you', long: 'Only you' }
  : people.error.value
    ? { short: 'Unavailable', long: 'Not loaded' }
    : !people.loaded.value
        ? { short: '', long: 'Loading…' }
        : accessSummary(people.count.value))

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

const allProjects = computed({
  get: () => draft.value.access.projects,
  set: (value: string[] | null) => draft.value.access.projects = value,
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

const projectName = (project: string) => state.projects.find(item => item.id === project)?.name ?? 'Removed project'

function connectionName(id: string) {
  const connection = catalog.value.connections.find(item => item.id === id)
  const plugin = catalog.value.packages.find(entry => entry.id === connection?.pluginId)
  return `${plugin?.manifest?.name ?? 'Plugin'} “${connection?.name ?? 'Removed instance'}”`
}

const provider = computed(() => codingAgents[draft.value.provider] ?? codingAgents.codex)
const modes = computed(() => sandboxOptionsFor(backendOf(access.value)))
const sandbox = computed(() => modes.value.find(option => option.value === access.value.sandbox) ?? modes.value[0]!)
// Only grants that take effect: the agent may run there and the runtime supports exclusive reservations.
const exclusiveNodes = computed(() => effectiveExclusive(draft.value, nodes.value))
const delegations = computed(() => isNew.value ? [] : catalog.value.connections.filter(connection => connection.agentId === id.value))
const pluginSummary = computed(() => {
  const counts = new Map<string, number>()
  for (const granted of grants.value.grants.map(item => item.instanceId)) {
    const connection = catalog.value.connections.find(item => item.id === granted)
    const name = catalog.value.packages.find(entry => entry.id === connection?.pluginId)?.manifest?.name ?? 'Plugin'
    counts.set(name, (counts.get(name) ?? 0) + 1)
  }

  return [...counts].map(([name, count]) => name === '1Password' ? `1Password: ${count} ${count === 1 ? 'account' : 'accounts'}` : count > 1 ? `${name} (${count})` : name).join(' · ')
})
const powers = computed(() => exclusiveNodes.value.length + Number(access.value.installation) + Number(!!access.value.agentAdministration) + Number(access.value.delegation) + Number(access.value.browser))

function formatBytes(bytes: number): string {
  if (bytes < 1024)
    return `${bytes} B`
  if (bytes < 1024 * 1024)
    return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
}

const browserProfileSummary = computed(() => {
  if (!access.value.browser)
    return browserProfile.value?.hasProfile ? 'Off · encrypted profile stored' : 'Cannot use the managed Patchright browser'
  if (isNew.value)
    return 'Managed Patchright Chrome with an encrypted persistent profile'
  if (browserProfileLoading.value)
    return 'Managed Patchright Chrome · checking profile…'
  if (browserProfileError.value)
    return 'Managed Patchright Chrome · profile status unavailable'
  if (!browserProfile.value?.hasProfile)
    return browserProfile.value?.inUse ? 'Managed Patchright Chrome · first session in use' : 'Managed Patchright Chrome · no saved session yet'
  const parts = [`Encrypted profile (${formatBytes(browserProfile.value.sizeBytes)})`]
  if (browserProfile.value.inUse)
    parts.push('in use')
  return parts.join(' · ')
})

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
const mcpCount = computed(() => access.value.mcps === null ? state.mcps.length : access.value.mcps.length)
// Connections whose tools are limited to a chosen few, also under "All, including future".
const limitedMcps = computed(() => state.mcps.filter(connection => connection.id in access.value.mcpTools && (access.value.mcps === null || access.value.mcps.includes(connection.id))))
const disabledMcps = computed(() => state.mcps.filter(connection => !connection.enabled && (access.value.mcps === null || access.value.mcps.includes(connection.id))))

// One line per section: short values beside the desktop navigation, longer ones on phones and cards.
const summaries = computed<Record<SectionId, { short: string, long: string }>>(() => ({
  identity: { short: '', long: draft.value.description || 'Name, description, portrait and instructions' },
  model: { short: provider.value.label, long: [provider.value.label, draft.value.model || 'Default model'].join(' · ') },
  people: peopleSummary.value,
  projects: !isMain.value && !state.workspaceLoaded ? { short: 'Unavailable', long: 'Not loaded' } : { short: isMain.value ? 'Fixed' : short(access.value.projects, state.projects.length), long: isMain.value ? 'All, including future' : selectionSummary(access.value.projects, state.projects.length) },
  skills: !isMain.value && !state.workspaceLoaded ? { short: 'Unavailable', long: 'Not loaded' } : { short: isMain.value ? 'Fixed' : short(access.value.skills, permittedSkills.value.length), long: isMain.value ? 'All, including future' : selectionSummary(access.value.skills, permittedSkills.value.length) },
  mcps: !isMain.value && !state.workspaceLoaded ? { short: 'Unavailable', long: 'Not loaded' } : { short: isMain.value ? 'Fixed' : short(access.value.mcps, state.mcps.length), long: isMain.value ? 'All, including future' : `${selectionSummary(access.value.mcps, state.mcps.length)}${limitedMcps.value.length ? ` · tools limited on ${limitedMcps.value.length}` : ''}${disabledMcps.value.length ? ` · ${disabledMcps.value.length} disabled` : ''}` },
  plugins: catalogError.value || grantsError.value
    ? { short: 'Unavailable', long: 'Not loaded' }
    : { short: grants.value.grants.length ? String(grants.value.grants.length) : 'None', long: pluginSummary.value || 'None' },
  nodes: nodesError.value
    ? { short: 'Unavailable', long: 'Not loaded' }
    : { short: `${backend.value === 'native' ? 'Native · ' : ''}${short(access.value.nodes, availableNodes.value.length)}`, long: `${backend.value === 'native' ? 'Native process · ' : ''}${selectionSummary(access.value.nodes, availableNodes.value.length)}${exclusiveNodes.value.length ? ` · exclusive on ${exclusiveNodes.value.length}` : ''}` },
  sandbox: { short: sandbox.value.label, long: sandbox.value.label },
  powers: { short: powers.value ? String(powers.value) : nodesError.value ? 'Unavailable' : 'None', long: [nodesError.value ? 'Exclusive reservation not loaded' : exclusiveNodes.value.length ? 'Exclusive reservation' : '', access.value.installation ? 'Installation management' : '', access.value.agentAdministration ? 'Agent administration' : '', access.value.delegation ? 'Task delegation' : '', access.value.browser ? 'Patchright browser' : ''].filter(Boolean).join(' · ') || 'None' },
  advanced: { short: draft.value.timeoutMinutes ? `${draft.value.timeoutMinutes} min` : '', long: draft.value.timeoutMinutes ? `Time limit: ${draft.value.timeoutMinutes} minutes` : 'No time limit' },
}))

const overview = computed(() => [
  {
    title: 'What this agent can access',
    cards: [
      {
        id: 'projects',
        section: 'projects' as const,
        title: 'Projects',
        summary: summaries.value.projects.long,
        detail: access.value.projects === null || isMain.value ? `${state.projects.length} today` : names(access.value.projects, projectName),
        chip: isMain.value ? { tone: 'fixed' as const, label: 'Fixed' } : chip(access.value.projects),
      },
      {
        id: 'skills',
        section: 'skills' as const,
        title: 'Skills',
        summary: summaries.value.skills.long,
        detail: access.value.skills === null || isMain.value ? `${permittedSkills.value.length} available · limited to allowed projects` : names(access.value.skills, key => skillLabel(key, state.projects).name),
        chip: isMain.value ? { tone: 'fixed' as const, label: 'Fixed' } : chip(access.value.skills),
      },
      {
        id: 'mcps',
        section: 'mcps' as const,
        title: 'MCP & tools',
        summary: isMain.value ? 'All, including future' : `${mcpCount.value} ${mcpCount.value === 1 ? 'connection' : 'connections'}${access.value.mcps === null ? ', including future' : ''}`,
        detail: isMain.value ? 'All enabled tools' : access.value.mcps === null ? (limitedMcps.value.length ? `Tools limited on ${names(limitedMcps.value.map(connection => connection.name), name => name)}` : 'All enabled tools') : names(access.value.mcps, connection => state.mcps.find(item => item.id === connection)?.name ?? 'Removed connection'),
        chip: isMain.value ? { tone: 'fixed' as const, label: 'Fixed' } : disabledMcps.value.length ? { tone: 'unavailable' as const, label: `${disabledMcps.value[0]!.name} disabled` } : chip(access.value.mcps),
      },
      {
        id: 'plugins',
        section: 'plugins' as const,
        title: 'Secrets & plugins',
        summary: catalogError.value || grantsError.value ? 'Not loaded' : pluginSummary.value || 'No access',
        detail: catalogError.value || grantsError.value ? 'Plugin access could not be loaded' : [names(grants.value.grants.map(item => item.instanceId), connectionName), ...delegations.value.map(item => `Answers on ${item.name} (delegation)`)].filter(Boolean).join(' · ') || 'No plugin access by default, including Main',
        chip: catalogError.value || grantsError.value ? { tone: 'unavailable' as const, label: 'Unavailable' } : grants.value.grants.length ? { tone: 'granted' as const, label: 'Granted' } : { tone: 'none' as const, label: 'None' },
      },
    ],
  },
  {
    title: 'What it can do',
    cards: [
      {
        id: 'nodes',
        section: 'nodes' as const,
        title: 'Execution',
        summary: nodesError.value ? 'Not loaded' : `${backend.value === 'native' ? 'Native process · ' : ''}${access.value.nodes === null ? 'All nodes, including future' : `${access.value.nodes.length} of ${availableNodes.value.length} ${availableNodes.value.length === 1 ? 'node' : 'nodes'}`}`,
        detail: nodesError.value ? 'Nodes could not be loaded' : access.value.nodes === null ? `${availableNodes.value.length} today` : names(access.value.nodes, node => nodeName(nodes.value.find(item => item.id === node), node)) || 'Cannot run anywhere',
        chip: nodesError.value
          ? { tone: 'unavailable' as const, label: 'Unavailable' }
          : backend.value === 'native'
            ? { tone: 'power' as const, label: 'Native process' }
            : access.value.nodes?.length === 0 ? { tone: 'none' as const, label: 'None' } : { tone: 'granted' as const, label: 'Granted' },
      },
      {
        id: 'exclusive',
        section: 'nodes' as const,
        title: 'Exclusive reservation',
        summary: nodesError.value ? 'Not loaded' : exclusiveNodes.value.length ? names(exclusiveNodes.value, node => nodeName(nodes.value.find(item => item.id === node), node)) : 'None',
        detail: nodesError.value ? 'Nodes could not be loaded' : exclusiveNodes.value.length ? 'Can suspend other conversations for up to 15 minutes' : 'Cannot suspend other conversations',
        chip: nodesError.value ? { tone: 'unavailable' as const, label: 'Unavailable' } : exclusiveNodes.value.length ? { tone: 'power' as const, label: 'Power' } : undefined,
        power: true,
      },
      {
        id: 'installation',
        section: 'powers' as const,
        title: 'Installation management',
        summary: access.value.installation ? 'On' : 'Off',
        detail: access.value.installation ? 'Manages agents, projects, skills, MCP connections and conversations' : 'Cannot manage agents or projects',
        chip: access.value.installation ? { tone: 'power' as const, label: 'Power' } : undefined,
        power: true,
      },
      {
        id: 'agentAdministration',
        section: 'powers' as const,
        title: 'Create and administer agents',
        summary: access.value.agentAdministration ? 'On' : 'Off',
        detail: access.value.agentAdministration ? 'Can grant its own rights to private agents' : 'Cannot expand agent permissions',
        chip: access.value.agentAdministration ? { tone: 'power' as const, label: 'Power' } : undefined,
        power: true,
      },
      {
        id: 'delegation',
        section: 'powers' as const,
        title: 'Task delegation',
        summary: access.value.delegation ? 'On' : 'Off',
        detail: access.value.delegation ? 'Starts conversations on other coding agents and models that report back to it' : 'Cannot hand tasks to other conversations',
        chip: access.value.delegation ? { tone: 'power' as const, label: 'Power' } : undefined,
        power: true,
      },
      {
        id: 'browser',
        section: 'powers' as const,
        title: 'Browser (Patchright)',
        summary: access.value.browser ? 'On' : 'Off',
        detail: browserProfileSummary.value,
        chip: access.value.browser ? { tone: 'power' as const, label: 'Power' } : undefined,
        power: true,
      },
      {
        id: 'sandbox',
        section: 'sandbox' as const,
        title: 'Execution mode',
        summary: sandbox.value.label,
        detail: sandbox.value.description,
      },
      {
        id: 'model',
        section: 'model' as const,
        title: 'Coding agent & model',
        summary: summaries.value.model.long,
        detail: `Uses the shared ${provider.value.label} account pool`,
      },
      {
        id: 'always',
        section: 'powers' as const,
        title: 'Always available',
        summary: 'Conversation tools',
        detail: alwaysAvailable,
        action: 'View',
      },
    ],
  },
  {
    title: 'Who can use it',
    cards: [
      {
        id: 'people',
        section: 'people' as const,
        title: 'People',
        summary: peopleSummary.value.long,
        detail: peopleLoading.value
          ? 'Checking which members can use it'
          : people.error.value
            ? 'Who can use it could not be loaded'
            : people.count.value
              ? names(people.rows.value.filter(row => row.known && row.allowed).map(row => row.email), email => email)
              : 'Members cannot start or continue its conversations',
        chip: people.error.value
          ? { tone: 'unavailable' as const, label: 'Unavailable' }
          : peopleLoading.value
            ? undefined
            : people.count.value ? { tone: 'granted' as const, label: 'Shared' } : { tone: 'none' as const, label: 'Only you' },
        action: 'Manage',
      },
    ],
  },
])

// Until projects, skills and MCP connections load, their cards say so instead of guessing.
const overviewShown = computed(() => isMain.value || state.workspaceLoaded
  ? overview.value
  : overview.value.map(group => ({
      ...group,
      cards: group.cards.map(card => ['projects', 'skills', 'mcps'].includes(card.id)
        ? {
            ...card,
            summary: 'Not loaded',
            detail: 'Could not be loaded',
            chip: { tone: 'unavailable' as const, label: 'Unavailable' },
          }
        : card),
    })))

function apply(found: Agent) {
  agent.value = found
  saved.value = draftOf(found)
  draft.value = draftOf(found)
  fieldErrors.value = {}
  attempted.value = false
}

async function loadSuspension() {
  if (!delegations.value.length || !agent.value)
    return
  try {
    const preview = await previewAgent(api, {
      agentId: id.value,
      revision: agent.value!.revision,
      settings: saved.value,
      review: { nativeNodeReviews: [], reapproveDelegations: [] },
    })
    suspended.value = preview.delegations.filter(item => item.suspended).map(item => item.id)
  }
  catch {}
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

// An installation without plugins still edits every other permission.
async function loadCatalog() {
  try {
    const loadedCatalog = await listPluginPackages(api, {})
    catalogError.value = ''
    return loadedCatalog
  }
  catch (e) {
    catalogError.value = (e as Error).message || 'Plugins could not be loaded.'
    return null
  }
}

async function retryCatalog() {
  catalogLoading.value = true
  try {
    const plugins = await loadCatalog()
    if (plugins) {
      catalog.value = plugins
      void loadSuspension()
    }
  }
  finally {
    catalogLoading.value = false
  }
}

// Like plugins, nodes that cannot be loaded leave the rest of the page usable.
async function loadNodes() {
  try {
    const nodeList = await api<ExecutionNode[]>('/nodes')
    nodesError.value = ''
    return nodeList
  }
  catch (e) {
    nodesError.value = (e as Error).message || 'Nodes could not be loaded.'
    return null
  }
}

async function retryNodes() {
  nodesLoading.value = true
  try {
    const nodeList = await loadNodes()
    if (nodeList) {
      nodes.value = nodeList
    }
  }
  finally {
    nodesLoading.value = false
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
  const connection = catalog.value.connections.find(item => item.id === id)
  const plugin = catalog.value.packages.find(entry => entry.id === connection?.pluginId)
  return `${plugin?.manifest?.name ?? 'Plugin'} · ${connection?.name ?? 'Removed instance'}`
}

function instanceManifest(id: string) {
  const connection = catalog.value.connections.find(item => item.id === id)
  return catalog.value.packages.find(entry => entry.id === connection?.pluginId)?.manifest ?? undefined
}

function resourceName(instance: string, root: PluginResourceRef) {
  const manifest = instanceManifest(instance)
  return (manifest && cachedPluginResourcePath(manifest.id, instance, root))
    || `${resourceTypeLabel(manifest?.resources ?? [], root.resourceType)} · ${root.id}`
}

function changedGrantInstances() {
  return [...new Set([...savedGrants.value.grants, ...grants.value.grants].map(item => item.instanceId))]
    .filter(instance => grantDescription(savedGrants.value, instance) !== grantDescription(grants.value, instance))
}

/** Names the resource roots the review lists; after a few seconds it falls back to their type and id. */
async function resolveGrantResourceNames() {
  const roots = changedGrantInstances().flatMap((instance) => {
    const manifest = instanceManifest(instance)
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
  const lines: ReviewLine[] = changedGrantInstances().map((instance) => {
    const previous = savedGrants.value.grants.find(item => item.instanceId === instance)
    const current = grants.value.grants.find(item => item.instanceId === instance)
    const title = instanceLabel(instance)
    const change = `${grantSummary(savedGrants.value, instance)} → ${grantSummary(grants.value, instance)}`
    const granted = grantDetails(grants.value, instance, instanceManifest(instance), root => resourceName(instance, root))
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
  if (JSON.stringify(savedGrants.value.runCredentialInstances) !== JSON.stringify(grants.value.runCredentialInstances)) {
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
      // An installation without plugins still edits every other permission.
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
  fieldErrors.value = errors
  return !Object.keys(errors).length
}

watch(draft, () => {
  if (attempted.value)
    validate()
}, { deep: true })

function body(reapprove: string[] = [], nativeNodes: string[] = []): ReplaceAgentInput {
  // Also set once a new agent exists: a recovery update must not overwrite another client's change.
  const revision = agent.value?.revision
  // Only a loaded connection list says which ones were deleted.
  const profile = savedDraft(draft.value, state.workspaceLoaded && state.installationRole === 'owner' ? state.mcps.map(connection => connection.id) : undefined)
  return {
    agentId: agent.value?.id ?? id.value,
    revision: revision ?? '',
    settings: profile,
    review: { reapproveDelegations: reapprove, nativeNodeReviews: nativeNodes },
  }
}

async function requestSave() {
  if (busy.value || conflict.value)
    return
  attempted.value = true
  serverError.value = ''
  conflict.value = false
  if (!validate()) {
    const first = Object.keys(fieldErrors.value)[0] as SectionId
    if (section.value !== first)
      await router.push({ query: { section: first } })
    return
  }

  busy.value = true
  try {
    await resolveGrantResourceNames()
  }
  finally {
    busy.value = false
  }

  let lines = [...reviewLines(saved.value, draft.value, context.value), ...grantReviewLines()]
  let effects: DelegationEffect[] = []
  let current: Preview | null = null
  if (persistedId.value && changed.value.length) {
    busy.value = true
    try {
      // The server says which queued or running work and which delegations the change affects.
      const preview = await previewAgent(api, body())
      lines = [...reviewLines(saved.value, draft.value, context.value, preview.runs), ...grantReviewLines()]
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
          current = await previewAgent(api, body())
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
      lines = [...lines, audienceReviewLine(audience, draft.value.access.agentAdministration)]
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
    review.value = { lines, delegations: effects, nativeNodes: nativeReviewNodes(draft.value, context.value) }
    return
  }

  await commit([])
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

function differentPermissions(before: AgentDraft, after: AgentDraft) {
  return changes(before, after).some(section => !['identity', 'model', 'advanced'].includes(section))
}

async function retryAgentCreation(input: CreateAgentInput, latest: (id: string) => CreateAgentInput, remember: (settings: AgentDraft) => void): Promise<Agent> {
  async function submitReviewed(reviewed: CreateAgentInput) {
    await requireCodingAgentConnection(reviewed.settings.provider)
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

async function agentRequest<T>(options: RequestInit, replaying: boolean, createBody: (id: string) => CreateAgentInput, remember: (settings: AgentDraft) => void): Promise<T> {
  const payload = JSON.parse(options.body as string)
  if (options.method === 'POST') {
    const creation = payload as CreateAgentInput
    remember(creation.settings)
    return (replaying ? await retryAgentCreation(creation, createBody, remember) : await createAgent(api, creation)) as T
  }

  const update = payload as ReplaceAgentInput
  if (update.settings.provider !== agent.value?.provider)
    await requireCodingAgentConnection(update.settings.provider)
  return await replaceAgent(api, update) as T
}

async function commit(reapprove: string[]) {
  const nativeNodes = review.value?.nativeNodes ?? []
  busy.value = true
  serverError.value = ''
  reviewError.value = ''
  // An explicit reapproval belongs to the revision-checked profile API, even for grant-only edits.
  const profileChanged = isNew.value || changes(saved.value, draft.value).length > 0 || reapprove.length > 0
  let result: Agent
  try {
    if (isNew.value) {
      const replaying = creation.pendingCreation.value
      if (!agent.value && !replaying)
        await requireCodingAgentConnection(draft.value.provider)
      const createBody = (creationId: string) => {
        const profile = body(reapprove, nativeNodes)
        return { creationId, settings: profile.settings, review: profile.review }
      }

      let original = draft.value
      result = await creation.save<Agent>('/agents', {
        body: () => body(reapprove, nativeNodes),
        request: (_path, options) => agentRequest(options, replaying, createBody, (settings) => { original = settings }),
        createBody,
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
      if (draft.value.provider !== saved.value.provider)
        await requireCodingAgentConnection(draft.value.provider)
      result = await replaceAgent(api, body(reapprove, nativeNodes))
    }
    else {
      result = agent.value!
    }

    agent.value = result
    saved.value = draftOf(result)
    draft.value = draftOf(result)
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
  saved.value = draftOf(result)
  draft.value = draftOf(result)
  fieldErrors.value = {}
  attempted.value = false

  let completed = false
  try {
    await refresh()
    completed = true
    analytics.track(isNew.value ? 'agent_created' : 'agent_updated', { coding_agent: result.provider, agent_administration: !!result.access.agentAdministration })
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

  suspended.value = []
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

guardEditorNavigation(() => leaving.value || !dirty.value ? true : confirmLeave(), 'id')

function beforeUnload(event: BeforeUnloadEvent) {
  if (dirty.value && !leaving.value)
    event.preventDefault()
}

onMounted(async () => {
  window.addEventListener('beforeunload', beforeUnload)
  if (isNew.value && !section.value)
    await router.replace({ query: { section: 'identity' } })
  await load()
})
onBeforeUnmount(() => window.removeEventListener('beforeunload', beforeUnload))

const linkButton = [buttonBase, buttonVariants.default, buttonSizes.small].join(' ')
const errorCount = computed(() => Object.keys(fieldErrors.value).length)
</script>

<template>
  <div class="agent-page @container mx-auto flex w-full max-w-310 min-w-0 flex-col">
    <header class="mb-6 flex min-w-0 items-center gap-4 @max-[660px]:mb-4 @max-[660px]:flex-wrap @max-[660px]:gap-3">
      <RouterLink
        to="/agents"
        class="inline-flex min-h-11 shrink-0 items-center gap-1 rounded-lg text-sm text-muted hover:text-ink @max-[660px]:min-w-11 @max-[660px]:justify-center"
        aria-label="Back to agents"
      >
        <span class="hidden @max-[660px]:inline-flex"><Icon :name="ArrowLeft" :size="18" /></span><span class="inline-flex items-center gap-1 @max-[660px]:hidden">Agents<Icon :name="ChevronRight" :size="14" /></span>
      </RouterLink>
      <AgentAvatar :name="draft.name || 'New agent'" :identity="isNew ? '' : id" :size="44" />
      <div class="min-w-0 flex-1">
        <h1 ref="editorHeading" tabindex="-1" class="truncate text-2xl! leading-tight! tracking-[-0.03em]! @max-[660px]:text-xl!">
          {{ isNew ? (draft.name.trim() || 'New agent') : (saved.name || 'Agent') }}
        </h1>
        <p v-if="!isNew && saved.description" class="truncate text-sm text-muted">
          {{ saved.description }}
        </p>
      </div>
      <div v-if="!isNew && loaded && !loadError && !notFound" class="flex shrink-0 items-center gap-2 @max-[660px]:w-full">
        <RouterLink :to="{ path: '/rules', query: { agent: id } }" :class="linkButton" aria-label="Rules for this agent">
          Rules
        </RouterLink>
        <NewConversationLink :query="{ agent: id }" :class="linkButton" aria-label="Chat with this agent">
          <Icon :name="MessageCircle" :size="15" /><span class="@max-[660px]:hidden">Chat</span>
        </NewConversationLink>
        <UiButton
          v-if="!isMain"
          size="small"
          variant="danger-outline"
          :aria-label="`Delete ${saved.name}`"
          @click="deleting = true"
        >
          <Icon :name="Trash2" :size="15" /><span class="@max-[660px]:hidden">Delete</span>
        </UiButton>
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
    <div v-if="notFound" class="rounded-xl border border-dashed border-line p-6 text-sm text-muted">
      This agent no longer exists. <RouterLink to="/agents" class="text-accent hover:underline">
        Back to agents
      </RouterLink>
    </div>

    <div v-else-if="loaded && !loadError" ref="editorRoot" class="@container min-w-0 flex-1">
      <div class="grid min-w-0 grid-cols-[232px_minmax(0,1fr)] items-start gap-8 @max-[660px]:grid-cols-1 @max-[660px]:gap-0">
        <nav
          ref="sectionList"
          class="sticky top-0 grid min-w-0 gap-0.5 short:static @max-[660px]:static"
          :class="section ? '@max-[660px]:hidden' : ''"
          aria-label="Agent sections"
        >
          <p v-if="isMain" class="mb-3 hidden rounded-xl bg-soft px-4 py-3 text-xs leading-relaxed @max-[660px]:block">
            The main agent always has access to every project, skill and MCP connection, including future ones. Create another agent for restricted access.
          </p>
          <button
            v-if="issues.length"
            type="button"
            class="mb-3 hidden min-h-11 items-center gap-2 rounded-xl bg-warning-surface px-4 text-left text-sm text-warning @max-[660px]:flex"
            :data-editor-overview-section="issues[0]!.section"
            @click="open(issues[0]!.section)"
          >
            <Icon :name="TriangleAlert" :size="16" />{{ issues.length }} {{ issues.length === 1 ? 'thing' : 'things' }} to check
          </button>
          <RouterLink
            :to="{ query: {} }"
            class="flex min-h-10 items-center rounded-lg px-3.5 text-sm font-semibold @max-[660px]:hidden"
            :class="!section ? 'bg-soft text-accent' : 'text-muted hover:bg-hover hover:text-ink'"
            :aria-current="!section ? 'page' : undefined"
            data-editor-section="overview"
          >
            Overview
          </RouterLink>
          <template v-for="group in navGroups" :key="group.title">
            <p class="mt-4 mb-1 px-3.5 text-3xs font-semibold uppercase tracking-[.12em] text-muted @max-[660px]:mt-5 @max-[660px]:px-1">
              {{ group.title }}
            </p>
            <RouterLink
              v-for="item in group.items"
              :key="item"
              :to="{ query: { section: item } }"
              class="flex min-h-10 min-w-0 items-center gap-2 rounded-lg px-3.5 text-sm @max-[660px]:min-h-16 @max-[660px]:rounded-none @max-[660px]:border-b @max-[660px]:border-line @max-[660px]:px-1 @max-[660px]:py-2.5"
              :class="section === item ? 'bg-soft font-semibold text-accent' : 'text-ink hover:bg-hover'"
              :aria-current="section === item ? 'page' : undefined"
              :data-editor-section="item"
            >
              <span class="min-w-0 flex-1">
                <span class="block truncate">{{ titles[item] }}</span>
                <span class="hidden truncate text-xs text-muted @max-[660px]:block">{{ summaries[item].long }}</span>
              </span>
              <span
                v-if="fieldErrors[item]"
                class="size-2 shrink-0 rounded-full bg-danger"
                aria-label="Has an error"
                role="img"
              />
              <span
                v-else-if="changed.includes(item)"
                class="size-2 shrink-0 rounded-full bg-accent"
                aria-label="Changed"
                role="img"
              />
              <AccessChip v-if="isMain && mainLockedSections.includes(item)" tone="fixed" class="hidden @max-[660px]:inline-flex">
                Fixed
              </AccessChip>
              <span v-else class="shrink-0 text-xs text-muted tabular-nums @max-[660px]:hidden">{{ summaries[item].short }}</span>
              <span class="hidden shrink-0 text-muted @max-[660px]:inline-flex"><Icon :name="ChevronRight" :size="16" /></span>
            </RouterLink>
          </template>
        </nav>

        <div class="min-w-0 pb-6" :class="!section ? '@max-[660px]:hidden' : ''">
          <RouterLink
            v-if="section"
            v-slot="{ href, navigate }"
            :to="{ query: {} }"
            custom
          >
            <a
              ref="compactReturn"
              :href="href"
              class="mb-4 hidden min-h-11 items-center gap-1.5 text-sm text-muted hover:text-ink @max-[660px]:inline-flex"
              @click="navigate"
            >
              <Icon :name="ArrowLeft" :size="16" />All settings
            </a>
          </RouterLink>

          <div v-if="!section" ref="overviewPanel">
            <p v-if="isMain" class="mb-5 rounded-xl bg-soft px-5 py-3.5 text-sm leading-relaxed">
              The main agent always has access to every project, skill and MCP connection, including future ones. Create another agent for restricted access.
            </p>
            <div v-if="issues.length" class="mb-5 rounded-xl bg-warning-surface px-5 py-3.5 text-sm text-warning" role="status">
              <p class="flex items-center gap-2 font-semibold">
                <Icon :name="TriangleAlert" :size="16" />{{ issues.length }} {{ issues.length === 1 ? 'thing' : 'things' }} to check
              </p>
              <ul class="mt-1.5 grid gap-1">
                <li v-for="issue in issues" :key="issue.text">
                  <button
                    type="button"
                    class="text-left underline-offset-2 hover:underline"
                    :data-editor-overview-section="issue.section"
                    @click="open(issue.section)"
                  >
                    {{ issue.text }}
                  </button>
                </li>
              </ul>
            </div>
            <AgentOverview :groups="overviewShown" @open="open" />
          </div>

          <section
            v-else
            ref="sectionPanel"
            :aria-labelledby="`agent-section-${section}`"
            class="grid min-w-0 gap-5"
          >
            <h2
              :id="`agent-section-${section}`"
              ref="heading"
              tabindex="-1"
              class="text-xl! font-heading outline-none"
            >
              {{ titles[section] }}
            </h2>
            <UiAlert v-if="fieldErrors[section]" class="my-0">
              {{ fieldErrors[section] }}
            </UiAlert>
            <p v-if="isMain && mainLockedSections.includes(section)" class="rounded-xl bg-soft px-5 py-3.5 text-sm leading-relaxed">
              The main agent always has access to every project, skill and MCP connection, including future ones. Create another agent for restricted access.
            </p>

            <template v-if="section === 'identity'">
              <AgentPortraitEditor
                :key="id"
                :agent-id="isNew ? null : id"
                :name="draft.name"
                :disabled="busy"
              />
              <label>Name<input
                v-model="draft.name"
                required
                maxlength="100"
                placeholder="e.g. Release engineer"
                :aria-invalid="Boolean(fieldErrors.identity)"
              ></label>
              <label>Description<textarea
                v-model="draft.description"
                rows="2"
                maxlength="500"
                placeholder="A short reminder of what this is for."
              /></label>
              <label>Additional instructions<textarea
                v-model="draft.instructions"
                rows="6"
                placeholder="Conventions, responsibilities, or checks this agent should always follow."
              /></label>
            </template>

            <template v-else-if="section === 'model'">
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
              <p class="flex items-start gap-2 rounded-xl bg-soft px-4 py-3 text-xs leading-relaxed">
                <Icon :name="Info" :size="15" class="mt-px shrink-0" />Uses the shared {{ provider.label }} account pool from Connections. Choosing a model grants no permission.
              </p>
              <RouterLink v-if="!isNew && !dirty" :to="`/agents/${id}/configuration/${draft.provider}`" class="flex min-h-12 items-center justify-between gap-3 rounded-xl border border-line bg-surface px-4 py-3 text-sm font-semibold hover:bg-soft">
                Native configuration <Icon :name="ChevronRight" :size="16" />
              </RouterLink>
              <UiButton v-else-if="!isNew" disabled>
                Save the agent to open native configuration
              </UiButton>
              <p v-if="!isNew" class="text-xs text-muted">
                Context, native features and advanced options. Installation defaults apply until personalized.
              </p>
            </template>

            <template v-else-if="section === 'people'">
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

            <template v-else-if="isMain && mainLockedSections.includes(section)">
              <div class="flex items-center justify-between gap-3 rounded-xl border border-line bg-surface px-5 py-4">
                <span class="min-w-0">
                  <span class="block text-sm font-semibold">{{ titles[section] }}</span>
                  <span class="block text-xs text-muted">All, including future</span>
                </span>
                <AccessChip tone="fixed">
                  Fixed
                </AccessChip>
              </div>
            </template>

            <template v-else-if="section === 'projects'">
              <div v-if="!state.workspaceLoaded" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
                <p class="text-sm">
                  Projects could not be loaded, so this agent’s projects cannot be shown or changed.
                </p>
                <p class="text-sm text-muted">
                  {{ access.projects === null ? 'All, including future' : access.projects.length ? `${access.projects.length} selected` : 'None' }}
                </p>
                <div>
                  <UiButton size="small" :disabled="workspaceLoading" @click="retryWorkspace">
                    {{ workspaceLoading ? 'Loading…' : 'Try again' }}
                  </UiButton>
                </div>
              </div>
              <AgentSelection
                v-else
                v-model="allProjects"
                title="Projects"
                noun="project"
                :items="projectItems"
              >
                <template #all>
                  <p>Every project, including those added later.</p>
                </template>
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

            <template v-else-if="section === 'skills'">
              <div v-if="!state.workspaceLoaded" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
                <p class="text-sm">
                  Skills could not be loaded, so this agent’s skills cannot be shown or changed.
                </p>
                <p class="text-sm text-muted">
                  {{ access.skills === null ? 'All, including future' : access.skills.length ? `${access.skills.length} selected` : 'None' }}
                </p>
                <div>
                  <UiButton size="small" :disabled="workspaceLoading" @click="retryWorkspace">
                    {{ workspaceLoading ? 'Loading…' : 'Try again' }}
                  </UiButton>
                </div>
              </div>
              <AgentSelection
                v-else
                v-model="draft.access.skills"
                title="Skills"
                noun="skill"
                :items="skillItems"
              >
                <template #all>
                  <p>Every valid skill, including future ones, limited to global skills and those of allowed projects.</p>
                </template>
                <template #empty>
                  No skill is available to this agent. Global skills and skills of allowed projects appear here.
                </template>
                <template #missing="{ id: key }">
                  {{ skillLabel(key, state.projects).name }} · {{ skillLabel(key, state.projects).origin }}
                </template>
              </AgentSelection>
            </template>

            <template v-else-if="section === 'mcps'">
              <div v-if="!state.workspaceLoaded" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
                <p class="text-sm">
                  MCP connections could not be loaded, so this agent’s MCP connections cannot be shown or changed.
                </p>
                <p class="text-sm text-muted">
                  {{ access.mcps === null ? 'All, including future' : access.mcps.length ? `${access.mcps.length} selected` : 'None' }}{{ Object.keys(access.mcpTools ?? {}).length ? ` · tools limited on ${Object.keys(access.mcpTools).length}` : '' }}
                </p>
                <div>
                  <UiButton size="small" :disabled="workspaceLoading" @click="retryWorkspace">
                    {{ workspaceLoading ? 'Loading…' : 'Try again' }}
                  </UiButton>
                </div>
              </div>
              <AgentMcpSection v-else v-model:access="draft.access" :mcps="state.mcps" />
            </template>

            <template v-else-if="section === 'plugins'">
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
              <p v-if="!catalogError && !grantablePackages(catalog.packages).length && !catalog.packages.length" class="text-xs text-muted">
                Plugins add secrets and tools that you grant per agent.
              </p>
            </template>

            <template v-else-if="section === 'nodes'">
              <div v-if="nodesError" class="grid gap-3 rounded-xl border border-line bg-surface p-5" role="alert">
                <p class="text-sm">
                  Nodes could not be loaded, so this agent’s node access cannot be shown or changed. {{ nodesError }}
                </p>
                <ul class="grid gap-1 text-sm text-muted" aria-label="Held node access">
                  <li v-if="access.nodes === null">
                    Can run on all nodes, including future
                  </li>
                  <li v-for="node in access.nodes ?? []" :key="`run-${node}`">
                    Can run on {{ node === LOCAL_NODE_ID ? 'the current runner' : `node ${node.slice(0, 8)}…` }}
                  </li>
                  <li v-if="access.nodes?.length === 0">
                    Cannot run on any node
                  </li>
                  <li v-for="node in draft.exclusiveNodes" :key="`exclusive-${node}`">
                    Can reserve {{ node === LOCAL_NODE_ID ? 'the current runner' : `node ${node.slice(0, 8)}…` }} exclusively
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
                :agent-id="agent?.id"
              />
            </template>

            <template v-else-if="section === 'sandbox'">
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
                  ><span class="text-sm font-semibold">{{ option.label }}</span>
                  <small class="col-start-2">{{ option.description }}</small>
                </label>
              </fieldset>
              <p class="text-xs text-muted">
                {{ isolationNote(backend) }}
              </p>
            </template>

            <template v-else-if="section === 'powers'">
              <div class="flex items-center justify-between gap-4 rounded-xl border border-power/30 bg-surface px-5 py-4 phone:px-4">
                <div class="min-w-0">
                  <p class="flex flex-wrap items-center gap-2 text-sm font-semibold">
                    Installation management<AccessChip v-if="access.installation" tone="power">
                      Power
                    </AccessChip>
                  </p>
                  <p class="mt-1 text-xs leading-relaxed text-muted">
                    Manage projects, skills, MCP connections and conversations across the installation, even with restricted access. This alone allows creating empty profiles and reducing permissions.
                  </p>
                </div>
                <UiSwitch
                  v-model="draft.access.installation"
                  :disabled="busy || !!access.agentAdministration"
                  power
                  label="Installation management"
                />
              </div>
              <div v-if="state.installationRole === 'owner'" class="flex items-center justify-between gap-4 rounded-xl border border-power/30 bg-surface px-5 py-4 phone:px-4">
                <div class="min-w-0">
                  <p class="text-sm font-semibold">
                    Create and administer agents
                  </p>
                  <p class="mt-1 text-xs leading-relaxed text-muted">
                    Requires installation management. In a new conversation written only by you, this agent can give private agents any of its own rights without further approval, including plugin credentials and passwordless sudo on approved native hosts. Only you can grant this power or share agents with accounts. Turning it off leaves earlier grants in place.
                  </p>
                </div>
                <UiSwitch
                  :model-value="!!access.agentAdministration"
                  :disabled="busy || !access.installation"
                  power
                  label="Create and administer agents"
                  @update:model-value="draft.access.agentAdministration = $event"
                />
              </div>
              <div class="flex items-center justify-between gap-4 rounded-xl border border-power/30 bg-surface px-5 py-4 phone:px-4">
                <div class="min-w-0">
                  <p class="flex flex-wrap items-center gap-2 text-sm font-semibold">
                    Task delegation<AccessChip v-if="access.delegation" tone="power">
                      Power
                    </AccessChip>
                  </p>
                  <p class="mt-1 text-xs leading-relaxed text-muted">
                    Hand tasks from a conversation to new conversations that report back to it, on any coding agent and model. Each runs as this agent, or as another agent whose access this one covers, in its own workspace. Agents with this permission can delegate further. The whole tree shares a limit of 5 concurrent delegated tasks by default. Stopping a task stops its active descendants.
                  </p>
                </div>
                <UiSwitch
                  v-model="draft.access.delegation"
                  :disabled="busy"
                  power
                  label="Task delegation"
                />
              </div>
              <div class="grid gap-3 rounded-xl border border-power/30 bg-surface px-5 py-4 phone:px-4">
                <div class="flex items-center justify-between gap-4">
                  <div class="min-w-0">
                    <p class="flex flex-wrap items-center gap-2 text-sm font-semibold">
                      Browser (Patchright Chrome)<AccessChip v-if="access.browser" tone="power">
                        Power
                      </AccessChip>
                    </p>
                    <p class="mt-1 text-xs leading-relaxed text-muted">
                      Provides the managed cairn_browser MCP server (Patchright Chrome) as the default browser in Firecracker VMs and native nodes, with an encrypted persistent profile shared across this agent’s conversations. The agent can type any text, passwords included; credentials kept in 1Password or a file are typed by Cairn without being shown to the agent, and the agent can attempt to solve CAPTCHA challenges itself with the browser tools. The agent can run JavaScript in pages, so it can read the cookies and web storage of sites where its profile is signed in.
                    </p>
                  </div>
                  <UiSwitch
                    v-model="draft.access.browser"
                    :disabled="busy"
                    power
                    label="Browser (Patchright)"
                  />
                </div>
                <div v-if="!isNew" class="flex flex-wrap items-center justify-between gap-3 border-t border-line pt-3">
                  <div class="min-w-0">
                    <p class="text-xs font-medium text-ink">
                      Persistent browser profile
                    </p>
                    <p class="mt-0.5 text-xs text-muted">
                      {{ browserProfileLoading ? 'Checking profile…' : browserProfileError ? browserProfileError : browserProfileDetail }}
                    </p>
                  </div>
                  <UiButton
                    v-if="browserProfile?.hasProfile"
                    size="small"
                    variant="danger"
                    :disabled="browserProfile.inUse || deletingBrowserProfile"
                    @click="confirmDeleteBrowserProfile = true"
                  >
                    {{ deletingBrowserProfile ? 'Deleting…' : 'Delete profile' }}
                  </UiButton>
                </div>
              </div>
              <div class="flex items-center justify-between gap-4 rounded-xl border border-power/30 bg-surface px-5 py-4 phone:px-4">
                <div class="min-w-0">
                  <p class="text-sm font-semibold">
                    Exclusive reservation
                  </p>
                  <p class="mt-1 text-xs text-muted">
                    {{ nodesError ? 'Not loaded: nodes could not be loaded' : exclusiveNodes.length ? `Granted on ${names(exclusiveNodes, node => nodeName(nodes.find(item => item.id === node), node), 5)}` : 'Not granted on any node' }} ·
                    <RouterLink :to="{ query: { section: 'nodes' } }" class="text-accent hover:underline">
                      Set per node ›
                    </RouterLink>
                  </p>
                </div>
                <AccessChip :tone="nodesError ? 'unavailable' : exclusiveNodes.length ? 'power' : 'none'">
                  {{ nodesError ? 'Unavailable' : exclusiveNodes.length ? `${exclusiveNodes.length} ${exclusiveNodes.length === 1 ? 'node' : 'nodes'}` : 'None' }}
                </AccessChip>
              </div>
              <div class="rounded-xl bg-inset px-5 py-4 text-xs leading-relaxed text-muted">
                <p class="mb-1 flex items-center gap-1.5 font-semibold text-ink">
                  <Icon :name="Lock" :size="13" />Always available, without settings
                </p>
                {{ alwaysAvailable }}
              </div>
            </template>

            <template v-else-if="section === 'advanced'">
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
                :aria-invalid="Boolean(fieldErrors.advanced)"
              ></label>
              <p class="text-xs text-muted">
                Runs that reach the limit stop.
              </p>
            </template>
          </section>
        </div>
      </div>
    </div>

    <div
      v-if="loaded && !loadError && !notFound && (dirty || isNew || serverError || conflict)"
      ref="saveBar"
      class="sticky bottom-0 z-10 -mx-2 flex flex-wrap items-center gap-3 rounded-t-xl border border-b-0 border-line bg-raised px-5 py-3.5 shadow-lift phone:-mx-1 phone:px-4 phone:pb-[max(14px,env(safe-area-inset-bottom))]"
      role="region"
      aria-label="Unsaved changes"
    >
      <div class="min-w-0 flex-1 text-sm">
        <p v-if="conflict" class="text-danger" role="alert">
          {{ serverError || 'This agent was changed elsewhere. Reload it before saving.' }}
        </p>
        <p v-else-if="serverError" class="text-danger" role="alert">
          {{ serverError }}
        </p>
        <p v-else-if="errorCount" class="text-danger">
          Fix {{ errorCount === 1 ? 'this' : 'these' }} before saving:
          <template v-for="(message, key, index) in fieldErrors" :key="key">
            <RouterLink :to="{ query: { section: key } }" class="underline">
              {{ titles[key] }}
            </RouterLink><template v-if="index < errorCount - 1">
              ,
            </template>
          </template>
        </p>
        <p v-else-if="isNew" class="text-muted">
          The agent is created with these settings.
        </p>
        <p v-else class="flex items-center gap-2">
          <span class="size-2 rounded-full bg-warning" />{{ changed.length }} unsaved {{ changed.length === 1 ? 'change' : 'changes' }}
        </p>
      </div>
      <div class="flex shrink-0 gap-2 phone:w-full phone:justify-end">
        <template v-if="conflict">
          <UiButton :disabled="busy" @click="reloadAgent">
            Reload
          </UiButton>
        </template>
        <template v-else-if="isNew">
          <RouterLink to="/agents" :class="[buttonBase, buttonVariants.default, buttonSizes.default]">
            Cancel
          </RouterLink>
          <UiButton variant="primary" :disabled="busy" @click="requestSave">
            {{ busy ? 'Creating…' : 'Create agent' }}
          </UiButton>
        </template>
        <template v-else>
          <UiButton :disabled="busy || !dirty" @click="discard">
            Discard
          </UiButton>
          <UiButton variant="primary" :disabled="busy || !dirty" @click="requestSave">
            {{ busy ? 'Saving…' : 'Save' }}
          </UiButton>
        </template>
      </div>
    </div>

    <AgentReview
      v-if="review"
      :lines="review.lines"
      :administration="!!draft.access.agentAdministration"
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
