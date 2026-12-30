import type { Agent, Project, Skill } from '../../../packages/contracts/contracts'
import type { McpView } from '../../../packages/contracts/mcp'
import type { ExecutionNode } from '../../../packages/contracts/nodes'
import type { PluginConnection, PluginEntry } from './plugins'
import { providers } from '../../../packages/contracts/accounts'
import { MAIN_AGENT_ID } from '../../../packages/contracts/constants'
import { LOCAL_NODE_ID } from '../../../packages/contracts/nodes'

// Everything an agent can reach or do is edited on its page, as one draft.
export type AgentAccess = Agent['access']
export type AgentDraft = import('../../../packages/contracts/generated/typescript/AgentSettings').AgentSettings

export type SectionId
  = | 'identity'
    | 'model'
    | 'people'
    | 'projects'
    | 'skills'
    | 'mcps'
    | 'plugins'
    | 'nodes'
    | 'sandbox'
    | 'powers'
    | 'advanced'

/** Granted / None / Unavailable / Not found / Fixed (main agent) / Power. */
export type ChipTone = 'granted' | 'none' | 'unavailable' | 'missing' | 'fixed' | 'power'

/** One choosable resource in a section's "Choose" list. */
export interface SelectionItem {
  id: string
  name: string
  // Accessible name of its checkbox when the visible name is ambiguous (e.g. "review (Global)").
  label?: string
  detail?: string
  // Why it cannot be used right now, e.g. "Disabled on the installation".
  unavailable?: string
}

/** Sections the server keeps unrestricted for the main agent. */
export const mainLockedSections: SectionId[] = ['projects', 'skills', 'mcps']

export const sandboxOptions = [
  {
    value: 'yolo',
    label: 'YOLO',
    description: 'Private VM, sudo and Docker',
    help: 'Private VM with sudo and Docker. Default.',
  },
  {
    value: 'workspace-write',
    label: 'Workspace write',
    description: 'Writes in the workspace only',
    help: 'Writes limited to task workspaces, no sudo.',
  },
  {
    value: 'read-only',
    label: 'Read only',
    description: 'Changes nothing',
    help: 'Project files are read-only; nothing can be changed.',
  },
] as const

export function sandboxOptionsFor(backend: Backend) {
  if (backend === 'auto') {
    return sandboxOptions.map(option => option.value === 'yolo'
      ? { ...option, description: 'Privileges of the selected machine', help: 'Privileges follow the selected machine: private VM or trusted native host.' }
      : option)
  }

  if (backend !== 'native')
    return sandboxOptions
  return sandboxOptions.map(option => option.value === 'yolo'
    ? { ...option, description: 'Native process with the machine’s privileges', help: 'Native process under a managed account. Host privileges follow the machine’s confirmed protected or administrator mode. Default.' }
    : option)
}

/** Where the agent's conversations run, for the execution mode section. */
export function isolationNote(backend: Backend) {
  if (backend === 'auto')
    return 'New conversations use an available authorized VM or native machine, following this agent’s priorities. Existing conversations keep their environment until explicitly migrated.'
  return backend === 'native'
    ? 'This agent runs as a native process on its native machines, with weaker isolation than a VM. Sandboxed runs never bypass denied operations or wait for unattended approvals.'
    : 'Every agent runs in a private VM. Sandboxed runs never bypass denied operations or wait for unattended approvals.'
}

/** The longer explanation of the execution modes, then of where conversations run. */
export function sandboxHelp(backend: Backend) {
  return [...sandboxOptionsFor(backend).map(option => `${option.label}: ${option.help}`), isolationNote(backend)].join('\n\n')
}

export const alwaysAvailable = 'Publish deliverables (including public links), wait for a delay or a condition, see its machines and move the conversation between them, report its outcome.'

/**
 * A new agent starts restricted: no project, skill, MCP connection or plugin, on the
 * current runner only. The owner widens each section, e.g. with "All, including future".
 */
export function newAgentDraft(): AgentDraft {
  return {
    name: '',
    description: '',
    instructions: '',
    provider: 'codex',
    model: '',
    reasoning: '',
    speed: '',
    timeoutMinutes: 0,
    access: {
      backend: 'auto',
      nodes: [LOCAL_NODE_ID],
      projects: [],
      skills: [],
      mcps: [],
      mcpTools: {},
      installation: false,
      agentAdministration: false,
      delegation: false,
      browser: false,
      sandbox: 'yolo',
    },
    exclusiveNodes: [],
    nodePriorities: [],
    plugins: [],
  }
}

/** The editable part of a saved agent. */
export function draftOf(agent: Agent): AgentDraft {
  const { access } = agent
  return {
    name: agent.name,
    description: agent.description ?? '',
    instructions: agent.instructions ?? '',
    provider: agent.provider ?? 'codex',
    model: agent.model ?? '',
    reasoning: agent.reasoning ?? '',
    speed: agent.speed,
    timeoutMinutes: agent.timeoutMinutes ?? 0,
    followupMode: agent.followupMode,
    fallback: agent.fallback,
    access: {
      backend: access.backend,
      nodes: access.nodes === null ? null : [...access.nodes],
      projects: access.projects ? [...access.projects] : null,
      skills: access.skills ? [...access.skills] : null,
      mcps: access.mcps ? [...access.mcps] : null,
      mcpTools: structuredClone(JSON.parse(JSON.stringify(access.mcpTools ?? {}))),
      installation: access.installation ?? false,
      agentAdministration: access.agentAdministration ?? false,
      delegation: access.delegation ?? false,
      browser: access.browser ?? false,
      sandbox: access.sandbox ?? 'yolo',
    },
    // Responses omit empty live grants: absent means none.
    exclusiveNodes: [...(agent.exclusiveNodes ?? [])],
    nodePriorities: [...(agent.nodePriorities ?? [])],
    plugins: [...(agent.plugins ?? [])],
  }
}

function same(left: unknown, right: unknown) {
  return JSON.stringify(left) === JSON.stringify(right)
}

/** Preserve an edited order and concurrent additions/removals within current grants. */
function mergePriorities(base: string[], mine: string[], theirs: string[], nodes: string[] | null) {
  const order = same(base, mine)
    ? theirs
    : [
        ...mine.filter(id => !base.includes(id) || theirs.includes(id)),
        ...theirs.filter(id => !base.includes(id) && !mine.includes(id)),
      ]
  return order.filter(id => nodes === null || nodes.includes(id))
}

/**
 * Three-way merge of a list where null means "all": entries the owner added or removed apply to
 * the newer list, so a grant made elsewhere meanwhile is kept. Switching between "all" and a list
 * is one change: the owner's wins, otherwise the newer one.
 */
export function mergeList(base: string[] | null, mine: string[] | null, theirs: string[] | null): string[] | null {
  if (same(base, mine))
    return theirs
  if (base === null || mine === null || theirs === null)
    return base === null || mine === null ? mine : theirs
  const added = mine.filter(item => !base.includes(item))
  const removed = base.filter(item => !mine.includes(item))
  return [...new Set([...theirs.filter(item => !removed.includes(item)), ...added])]
}

/** Tool choices per connection, merged like lists: an absent connection means all its tools. */
function mergeTools(base: Record<string, string[]>, mine: Record<string, string[]>, theirs: Record<string, string[]>) {
  const merged: Record<string, string[]> = {}
  for (const id of new Set([...Object.keys(base), ...Object.keys(mine), ...Object.keys(theirs)])) {
    const tools = mergeList(base[id] ?? null, mine[id] ?? null, theirs[id] ?? null)
    if (tools !== null)
      merged[id] = tools
  }

  return merged
}

const listAccess = ['nodes', 'projects', 'skills', 'mcps'] as const

/**
 * Applies the owner's edits onto a newer saved agent, as Android does: a value the owner
 * changed from `base` keeps the draft value, every other value takes the newer one. Lists merge
 * entry by entry, so neither the owner's edits nor grants made elsewhere are lost.
 */
export function rebaseDraft(base: AgentDraft, mine: AgentDraft, theirs: AgentDraft): AgentDraft {
  const pick = <T>(old: T, edited: T, newer: T): T => same(old, edited) ? newer : edited
  const access: Record<string, unknown> = Object.fromEntries((Object.keys(theirs.access) as (keyof AgentAccess)[])
    .map(key => [key, pick(base.access[key], mine.access[key], theirs.access[key])]))
  // Revoking installation management wins over a concurrent administration grant.
  if (!access.installation)
    access.agentAdministration = false
  for (const key of listAccess)
    access[key] = mergeList(base.access[key], mine.access[key], theirs.access[key])
  // Fixed backends take the switching side's selection. Automatic placement can
  // merge both kinds while preserving concurrent grant removals.
  const backendChanged = backendOf(mine.access) !== backendOf(base.access) || backendOf(theirs.access) !== backendOf(base.access)
  const ownBackend = backendOf(mine.access) !== backendOf(base.access)
  const compatibleNodes = access.backend === 'auto'
  if (backendChanged && !compatibleNodes)
    access.nodes = ownBackend ? mine.access.nodes : theirs.access.nodes
  access.mcpTools = mergeTools(base.access.mcpTools ?? {}, mine.access.mcpTools ?? {}, theirs.access.mcpTools ?? {})
  const rebased: AgentDraft = {
    name: pick(base.name, mine.name, theirs.name),
    description: pick(base.description, mine.description, theirs.description),
    instructions: pick(base.instructions, mine.instructions, theirs.instructions),
    provider: pick(base.provider, mine.provider, theirs.provider),
    model: pick(base.model, mine.model, theirs.model),
    reasoning: pick(base.reasoning, mine.reasoning, theirs.reasoning),
    speed: pick(base.speed, mine.speed, theirs.speed),
    followupMode: pick(base.followupMode, mine.followupMode, theirs.followupMode),
    fallback: pick(base.fallback, mine.fallback, theirs.fallback),
    timeoutMinutes: pick(base.timeoutMinutes, mine.timeoutMinutes, theirs.timeoutMinutes),
    access: access as unknown as AgentAccess,
    exclusiveNodes: backendChanged && !compatibleNodes
      ? (ownBackend ? mine.exclusiveNodes : theirs.exclusiveNodes)
      : mergeList(base.exclusiveNodes, mine.exclusiveNodes, theirs.exclusiveNodes) ?? [],
    plugins: mergeList(base.plugins, mine.plugins, theirs.plugins) ?? [],
    nodePriorities: backendChanged && !compatibleNodes
      ? (ownBackend ? mine.nodePriorities : theirs.nodePriorities).filter(id => access.nodes === null || (access.nodes as string[]).includes(id))
      : mergePriorities(base.nodePriorities ?? [], mine.nodePriorities ?? [], theirs.nodePriorities ?? [], access.nodes as string[] | null),
  }
  // Revocation removes retained preferences even when this editor changed backend.
  rebased.nodePriorities = rebased.nodePriorities.filter(id => !(base.nodePriorities ?? []).includes(id) || (theirs.nodePriorities ?? []).includes(id))
  return JSON.parse(JSON.stringify(rebased))
}

/**
 * The draft as it is saved: tool choices only for granted MCP connections, as the server requires.
 * The page keeps the others while editing, so switching back to "All" restores them.
 */
export function savedDraft(draft: AgentDraft, existingMcps?: string[]): AgentDraft {
  const { mcps, mcpTools } = draft.access
  // Choices for deleted connections are never sent either.
  const granted = Object.fromEntries(Object.entries(mcpTools ?? {})
    .filter(([id]) => (mcps === null || mcps.includes(id)) && (!existingMcps || existingMcps.includes(id))))
  if (same(granted, mcpTools ?? {}))
    return draft
  return { ...draft, access: { ...draft.access, mcpTools: granted } }
}

/** "All, including future" | "3 of 12" | "None". */
export function selectionSummary(selected: string[] | null, total: number) {
  if (selected === null)
    return 'All, including future'
  if (!selected.length)
    return 'None'
  return `${selected.length} of ${Math.max(total, selected.length)}`
}

export function skillKey(skill: Pick<Skill, 'scope' | 'name'>) {
  return `${skill.scope}/${skill.name}`
}

/** "review · Global", "lint · cairn": the skill's name and where it comes from. */
export function skillLabel(key: string, projects: Pick<Project, 'id' | 'name'>[]) {
  const separator = key.indexOf('/')
  const scope = separator < 0 ? '' : key.slice(0, separator)
  const name = separator < 0 ? key : key.slice(separator + 1)
  const origin = scope === 'global' ? 'Global' : projects.find(project => project.id === scope)?.name ?? 'Removed project'
  return { name, origin }
}

export function nodeName(node: Pick<ExecutionNode, 'id' | 'name' | 'local'> | undefined, id: string) {
  if (id === LOCAL_NODE_ID || node?.local)
    return 'Current runner'
  return node?.name ?? 'Removed machine'
}

export type Backend = 'auto' | 'firecracker' | 'native'

export const backendOptions = [
  { value: 'auto', label: 'Automatic · available VM or native machine' },
  { value: 'firecracker', label: 'Firecracker VM' },
  { value: 'native', label: 'Native process · trusted people only' },
] as const

export const nativeHelp = 'Uses the host GPU and OS tools with weaker isolation. Each native machine must enable execution and authorize the people directing this agent.'

/** The execution backend for the selected agent, or the default before selection. */
export function backendOf(access: Pick<AgentAccess, 'backend'> | undefined): Backend {
  return access ? access.backend : 'firecracker'
}

export function nodeBackend(node: Pick<ExecutionNode, 'capabilities'>): Exclude<Backend, 'auto'> {
  return node.capabilities.backend === 'native' ? 'native' : 'firecracker'
}

/** Windows machines only run native environments, as administrator. */
export function isWindowsNode(node: Pick<ExecutionNode, 'capabilities'>) {
  return node.capabilities.os === 'windows'
}

const placeholders = new WeakSet<ExecutionNode>()

/** The current runner when the node list does not report it: its state is unknown. */
function currentRunner(): ExecutionNode {
  const node: ExecutionNode = {
    revision: 'fixture',
    createdAt: 0,
    systemTags: [],
    runtimeSlots: null,
    nativeEnabled: false,
    browserGpuDisabled: false,
    nativeAccounts: [],
    nativeReviewedAgents: [],
    nativeModeRequest: null,
    nativeModeObserved: null,
    nativeModeProposal: null,
    nativeModeStatus: null,
    exclusiveReservation: null,
    exclusiveAgents: [],
    usage: null,
    budgetError: null,
    pressure: null,
    executionReady: false,
    maintenance: null,
    maintenanceError: null,
    maintenanceGeneration: null,
    maintenanceStartedAt: null,
    imageDigest: null,
    updateError: null,
    retainedRuns: null,
    diskCapacity: null,
    occupiedSlots: 0,
    availableSlots: 4,
    agents: [],
    staleDisks: { count: 0, diskMiB: 0 },
    diskAccounting: null,
    storage: {
      reserveMiB: 10240,
      reservePercent: 5,
    },

    id: LOCAL_NODE_ID,
    name: 'Current runner',
    local: true,
    accepting: true,
    revoked: false,
    status: 'local',
    tags: [],
    capabilities: {
      backend: 'firecracker',
      diskTotalMiB: 0,
      cpu: 0,
      memoryMiB: 0,
      diskMiB: 0,
      os: '',
      arch: '',
      kvm: false,

    },
    limits: { cpu: 0, memoryMiB: 0, diskMiB: 0 },
    slots: 0,
    runtimeId: '',
    lastSeen: null,
  }
  placeholders.add(node)
  return node
}

/** A node only known by its grant, such as the current runner missing from the node list. */
export function unknownNode(node: ExecutionNode) {
  return placeholders.has(node)
}

/**
 * Nodes an agent of `backend` can be granted: those of the same backend. The current runner is a
 * VM runner, always offered to Firecracker agents as Android does, even when the node list omits
 * it. Native grants also require each node to trust the originating people.
 */
export function nodesFor(nodes: ExecutionNode[], backend: Backend) {
  const matching = nodes.filter(node => !node.revoked && (backend === 'auto' || nodeBackend(node) === backend) && !(backend === 'native' && (node.local || node.id === LOCAL_NODE_ID)))
  if (backend !== 'native' && !nodes.some(node => node.local || node.id === LOCAL_NODE_ID))
    return [currentRunner(), ...matching]
  return matching
}

/**
 * Why a node the agent may run on cannot be used: it was revoked or deleted, or it belongs to the
 * other execution backend. The current runner counts as present even when unreported.
 */
export function runProblem(id: string, access: AgentAccess, nodes: ExecutionNode[]): 'missing' | 'backend' | '' {
  const node = nodes.find(item => item.id === id)
  const local = id === LOCAL_NODE_ID || node?.local === true
  if (local)
    return backendOf(access) === 'native' ? 'backend' : ''
  if (!node || node.revoked)
    return 'missing'
  return backendOf(access) === 'auto' || nodeBackend(node) === backendOf(access) ? '' : 'backend'
}

/**
 * What keeps the agent from working on a machine it may use, in a few words, or nothing when no
 * reason is known. It follows the server's own admission of native machines.
 */
export function machineProblem(id: string, access: AgentAccess, nodes: ExecutionNode[], agentId: string | undefined): string {
  const problem = runProblem(id, access, nodes)
  if (problem)
    return problem === 'missing' ? 'Not found' : 'Other execution backend'

  const node = nodes.find(item => item.id === id)
  if (!node)
    return ''
  if (nodeBackend(node) === 'native' && !node.local) {
    if (!node.nativeEnabled)
      return 'Native execution is off'
    // Every person behind a conversation must be trusted on the machine.
    if (!node.nativeAccounts?.length)
      return 'No trusted people'
    if (node.nativeModeRequest?.mode === 'administrator' && !node.nativeReviewedAgents?.includes(agentId ?? ''))
      return 'Requires owner review'
    if (node.nativeModeStatus && node.nativeModeStatus !== 'applied')
      return node.nativeModeStatus === 'failed' ? 'Mode change failed' : 'Changing its mode'
  }

  const { state, label } = nodeState(node)
  return state === 'online' ? '' : label
}

/**
 * Node access after allowing or forbidding a node: forbidding it also drops its exclusive
 * reservation, which could never be used.
 */
export function withRun(access: AgentAccess, exclusiveNodes: string[], node: string, on: boolean) {
  const nodes = (access.nodes ?? []).filter(id => id !== node)
  return {
    nodes: on ? [...nodes, node] : nodes,
    exclusiveNodes: on ? exclusiveNodes : exclusiveNodes.filter(id => id !== node),
  }
}

/** Node access for another execution backend: the choices start over, read-only reservations stay. */
export function withBackend() {
  return { nodes: [] as string[], exclusiveNodes: [] }
}

/** Drop preferences outside the explicit selection when leaving wildcard grants. */
export function withAllNodes(access: AgentAccess, priorities: string[], nodes: ExecutionNode[], all: boolean, agentId = '') {
  const selected = all
    ? null
    : access.nodes ?? nodesFor(nodes, backendOf(access))
      .filter(node => node.nativeModeRequest?.mode !== 'administrator' || node.nativeReviewedAgents?.includes(agentId))
      .map(node => node.id)
  return { nodes: selected, nodePriorities: priorities.filter(id => selected === null || selected.includes(id)) }
}

/** Whether the agent may run on a node: listed, or every node allowed. */
export function runsOn(access: AgentAccess, node: string) {
  return access.nodes === null || access.nodes.includes(node)
}

/** Exclusive grants that take effect: the node exists and the agent may run there. */
export function effectiveExclusive(draft: Pick<AgentDraft, 'access' | 'exclusiveNodes'>, nodes: ExecutionNode[]) {
  return (draft.exclusiveNodes ?? []).filter((id) => {
    const node = nodes.find(item => item.id === id)
    return node !== undefined && !node.revoked && runsOn(draft.access, id)
  })
}

export type NodeState = 'online' | 'offline' | 'paused' | 'update'
export function nodeState(node: ExecutionNode): { state: NodeState, label: string } {
  if (!node.local && node.status === 'offline')
    return { state: 'offline', label: 'Offline' }
  if (!node.accepting)
    return { state: 'paused', label: 'Not accepting work' }
  if (!node.local && node.executionReady === false)
    return { state: 'update', label: 'Runtime update needed' }
  return { state: 'online', label: 'Online' }
}

/**
 * Packages whose instances give agents something (commands, tools or instructions) with an
 * approved active version, as the server requires to use a grant.
 */
export function grantablePackages(packages: PluginEntry[]) {
  return packages.filter(entry => (entry.status === 'active' || entry.status === 'update') && entry.manifest?.agentAccess)
}

/**
 * Whether an agent can use a grant on this instance. A grant on any other instance is kept
 * but unusable, e.g. until its package is reviewed again.
 */
export function grantableConnection(connection: Pick<PluginConnection, 'pluginId'>, packages: PluginEntry[]) {
  return grantablePackages(packages).some(entry => entry.id === connection.pluginId)
}

export function instanceState(connection: PluginConnection): { tone: 'granted' | 'unavailable', label: string } {
  if (!connection.enabled)
    return { tone: 'unavailable', label: connection.pluginId === 'onepassword' ? 'Account disabled' : 'Disabled' }
  if (connection.status.state === 'needs_review')
    return { tone: 'unavailable', label: 'Needs review' }
  if (['error', 'failed', 'invalid'].includes(connection.status.state))
    return { tone: 'unavailable', label: 'Test failed' }
  return { tone: 'granted', label: 'Active' }
}

export interface Context {
  agentId?: string
  projects: Pick<Project, 'id' | 'name'>[]
  skills: Skill[]
  mcps: McpView[]
  nodes: ExecutionNode[]
  packages: PluginEntry[]
  connections: PluginConnection[]
  // The plugin catalogue could not be loaded: plugin grants cannot be checked.
  pluginsUnavailable?: boolean
  // The nodes could not be loaded: node grants cannot be checked.
  nodesUnavailable?: boolean
  // Projects, skills and MCP connections are not loaded (yet, or the refresh failed).
  workspaceUnavailable?: boolean
}

function listChanges(before: string[] | null, after: string[] | null) {
  if (before === null || after === null) {
    if (before === after)
      return { added: [] as string[], removed: [] as string[], scope: 0 }
    return { added: [], removed: [], scope: 1 }
  }

  return {
    added: after.filter(item => !before.includes(item)),
    removed: before.filter(item => !after.includes(item)),
    scope: 0,
  }
}

function listCount(before: string[] | null, after: string[] | null) {
  const change = listChanges(before, after)
  return change.scope + change.added.length + change.removed.length
}

/** The second model an agent continues on, or null without one. */
export function fallbackOf(draft: Pick<AgentDraft, 'fallback'>) {
  const { fallback } = draft
  return fallback?.provider ? { ...fallback, provider: fallback.provider } : null
}

/**
 * What to save for `choice`. Removing a saved fallback has to be said: the server keeps one
 * that is only left out, for editors that do not know it.
 */
export function chosenFallback(saved: Pick<AgentDraft, 'fallback'>, choice: AgentDraft['fallback'] | null): AgentDraft['fallback'] {
  if (choice)
    return choice
  return fallbackOf(saved)
    ? {
        provider: null,
        model: '',
        reasoning: '',
        speed: '',
      }
    : undefined
}

function sameFallback(left: AgentDraft, right: AgentDraft) {
  const [first, second] = [fallbackOf(left), fallbackOf(right)]
  if (!first || !second)
    return first === second
  return (['provider', 'model', 'reasoning', 'speed'] as const).every(key => first[key] === second[key])
}

/**
 * The coding agents a new fallback can start on. A second one helps most: its accounts do not share
 * the first one's limits. Antigravity only runs with YOLO access.
 */
export function fallbackCandidates(draft: AgentDraft) {
  if (draft.provider === 'acp')
    return []
  return (Object.keys(providers) as AgentDraft['provider'][])
    .filter(provider => provider !== draft.provider && !providers[provider].requiresModel
      && (provider !== 'antigravity' || draft.access.sandbox === 'yolo'))
}

/** Why the chosen fallback could never take over from the first model. */
export function fallbackProblem(draft: AgentDraft) {
  const fallback = fallbackOf(draft)
  if (fallback && (draft.provider === 'acp' || fallback.provider === 'acp'))
    return 'ACP runs stay on one instance. Turn off the fallback model before saving.'
  if (fallback?.provider !== draft.provider)
    return ''
  if (!draft.model || !fallback.model)
    return 'To use the same coding agent as a fallback, choose both models by name.'
  return draft.model === fallback.model ? 'Choose another model for the fallback.' : ''
}

/** The sections whose saved values differ, one entry per changed value. */
export function changes(saved: AgentDraft, draft: AgentDraft) {
  const changed: SectionId[] = []
  const add = (section: SectionId, count: number) => {
    for (let index = 0; index < count; index++)
      changed.push(section)
  }

  for (const key of ['name', 'description', 'instructions'] as const)
    add('identity', Number(saved[key] !== draft[key]))
  for (const key of ['provider', 'model', 'reasoning', 'speed'] as const)
    add('model', Number(saved[key] !== draft[key]))
  add('model', Number(!sameFallback(saved, draft)))
  add('advanced', Number(saved.timeoutMinutes !== draft.timeoutMinutes) + Number((saved.followupMode ?? 'autonomous') !== (draft.followupMode ?? 'autonomous')))
  add('projects', listCount(saved.access.projects, draft.access.projects))
  add('skills', listCount(saved.access.skills, draft.access.skills))
  add('mcps', listCount(saved.access.mcps, draft.access.mcps))
  const savedTools = saved.access.mcpTools ?? {}
  const draftTools = draft.access.mcpTools ?? {}
  const tools = new Set([...Object.keys(savedTools), ...Object.keys(draftTools)])
  // Tool choices are sets: unticking and reticking a tool changes nothing.
  const asSet = (chosen: string[] | undefined) => chosen ? JSON.stringify([...new Set(chosen)].sort()) : null
  for (const connection of tools)
    add('mcps', Number(asSet(savedTools[connection]) !== asSet(draftTools[connection])))
  add('sandbox', Number(saved.access.sandbox !== draft.access.sandbox))
  add('powers', Number(saved.access.installation !== draft.access.installation) + Number(!!saved.access.agentAdministration !== !!draft.access.agentAdministration) + Number(!!saved.access.delegation !== !!draft.access.delegation) + Number(!!saved.access.browser !== !!draft.access.browser))
  add('nodes', Number(backendOf(saved.access) !== backendOf(draft.access)))
  add('nodes', Number(!same(saved.nodePriorities ?? [], draft.nodePriorities ?? [])))
  add('nodes', listCount(saved.access.nodes, draft.access.nodes))
  // Responses omit empty live grants: absent means none.
  add('nodes', listCount(saved.exclusiveNodes ?? [], draft.exclusiveNodes ?? []))
  add('plugins', listCount(saved.plugins ?? [], draft.plugins ?? []))
  return changed
}

export interface ReviewLine {
  kind: 'power' | 'secret' | 'reduction' | 'audience'
  requiresReview?: boolean
  text: string
  section: SectionId
  /** A structured change: what changed, its before → after summary and details shown on demand. */
  title?: string
  change?: string
  details?: string[]
}

export interface ReviewAudience {
  accounts: string[]
  hookRules: string[]
}

function connectionLabel(id: string, context: Context) {
  const connection = context.connections.find(item => item.id === id)
  const pack = context.packages.find(entry => entry.id === connection?.pluginId)
  return `${pack?.manifest?.name ?? 'Plugin'} “${connection?.name ?? 'Removed instance'}”`
}

const sandboxStrictness: Record<AgentAccess['sandbox'], number> = { 'yolo': 0, 'workspace-write': 1, 'read-only': 2 }

/** MCP connections granted before and after whose tools the draft narrows, from all enabled tools or by removing one. */
function restrictedTools(saved: AgentAccess, draft: AgentAccess) {
  const before = saved.mcpTools ?? {}
  const after = draft.mcpTools ?? {}
  return Object.entries(after).filter(([id, tools]) => {
    // A connection granted just now, or removed, is reported as such.
    const kept = (saved.mcps === null || saved.mcps.includes(id)) && (draft.mcps === null || draft.mcps.includes(id))
    const previous = before[id]
    return kept && (previous === undefined || previous.some(tool => !tools.includes(tool)))
  }).map(([id]) => id)
}

/**
 * What saving would grant or take away that deserves a look first: new powers and
 * secrets, and removed access when `runs` says work is affected.
 */
export function nativeReviewNodes(draft: AgentDraft, context: Context) {
  if (backendOf(draft.access) === 'firecracker' || draft.access.nodes === null)
    return []
  return context.nodes.filter(node => node.nativeModeRequest?.mode === 'administrator'
    && draft.access.nodes!.includes(node.id) && !node.nativeReviewedAgents?.includes(context.agentId ?? '')).map(node => node.id)
}

export function reviewLines(saved: AgentDraft, draft: AgentDraft, context: Context, runs = { queued: 0, running: 0 }, audience?: ReviewAudience) {
  const lines: ReviewLine[] = []
  const node = (id: string) => nodeName(context.nodes.find(item => item.id === id), id)
  for (const id of nativeReviewNodes(draft, context)) {
    const reviewed = context.nodes.find(item => item.id === id)
    const consequences = reviewed && isWindowsNode(reviewed)
      ? 'Every admitted conversation receives administrator rights on the real computer. An administrator can read local files and credentials, change services and defeat cooperative limits. Withdrawing access does not clean or restore the machine.'
      : 'Every admitted conversation receives unrestricted passwordless sudo on the real host. Root can read local files and credentials, change services and defeat cooperative limits. Returning to protected does not clean or restore the machine.'
    lines.push({ kind: 'power', section: 'nodes', text: `Added: administrator access to ${node(id)}. ${consequences}` })
  }

  for (const id of listChanges(saved.exclusiveNodes ?? [], draft.exclusiveNodes ?? []).added)
    lines.push({ kind: 'power', section: 'nodes', text: `Added: exclusive reservation on ${node(id)}. This agent will be able to suspend other agents’ conversations on this machine.` })
  if (backendOf(draft.access) !== 'firecracker' && backendOf(saved.access) === 'firecracker')
    lines.push({ kind: 'power', section: 'nodes', text: `Added: native execution. ${nativeHelp}` })
  if (draft.access.installation && !saved.access.installation)
    lines.push({ kind: 'power', section: 'powers', text: 'Added: installation management. This agent can manage projects, skills, MCP connections and conversations. In direct owner chats it can create agents and grant its own permissions, including plugin credentials, to agents used only by the owner and their rules.' })
  if (draft.access.agentAdministration && !saved.access.agentAdministration)
    lines.push({ kind: 'power', section: 'powers', text: 'Added: grant native administrator access. In a conversation written only by you, this agent can also grant passwordless sudo on approved native hosts. Revoking this power leaves earlier grants in place.' })
  if (draft.access.delegation && !saved.access.delegation)
    lines.push({ kind: 'power', section: 'powers', text: 'Added: task delegation. This agent will be able to start conversations that report back to it, on any coding agent and model, as itself or as an agent whose access it covers.' })
  if (draft.access.browser && !saved.access.browser)
    lines.push({ kind: 'power', section: 'powers', text: 'Added: Patchright browser access. This agent will be able to browse websites with an encrypted persistent profile shared across its conversations, and to run JavaScript in those pages, which can read their cookies and web storage.' })
  for (const id of listChanges(saved.plugins ?? [], draft.plugins ?? []).added)
    lines.push({ kind: 'secret', section: 'plugins', text: `Added: ${connectionLabel(id, context)} — effective immediately, including in running conversations.` })

  const removed: string[] = []
  const project = (id: string) => context.projects.find(item => item.id === id)?.name ?? 'removed project'
  const mcp = (id: string) => context.mcps.find(item => item.id === id)?.name ?? 'removed connection'
  const described = (label: string, before: string[] | null, after: string[] | null, name: (id: string) => string) => {
    const change = listChanges(before, after)
    if (change.scope && after !== null)
      removed.push(`all ${label}s (now ${after.length ? after.map(name).join(', ') : 'none'})`)
    for (const id of change.removed)
      removed.push(`${label} ${name(id)}`)
  }

  described('project', saved.access.projects, draft.access.projects, project)
  described('skill', saved.access.skills, draft.access.skills, key => skillLabel(key, context.projects).name)
  described('MCP connection', saved.access.mcps, draft.access.mcps, mcp)
  for (const id of restrictedTools(saved.access, draft.access))
    removed.push(`MCP tools on ${mcp(id)} (now ${draft.access.mcpTools[id]!.length || 'none'} chosen)`)
  described('machine', saved.access.nodes, draft.access.nodes, node)
  for (const id of listChanges(saved.exclusiveNodes ?? [], draft.exclusiveNodes ?? []).removed)
    removed.push(`exclusive reservation on ${node(id)}`)
  for (const id of listChanges(saved.plugins ?? [], draft.plugins ?? []).removed)
    removed.push(connectionLabel(id, context))
  if (saved.access.installation && !draft.access.installation)
    removed.push('installation management')
  if (saved.access.agentAdministration && !draft.access.agentAdministration)
    removed.push('native administrator grants')
  if (saved.access.delegation && !draft.access.delegation)
    removed.push('task delegation')
  if (saved.access.browser && !draft.access.browser)
    removed.push('Patchright browser access')
  if (backendOf(saved.access) !== 'firecracker' && backendOf(draft.access) === 'firecracker')
    removed.push('native execution')
  if (sandboxStrictness[draft.access.sandbox] > sandboxStrictness[saved.access.sandbox]) {
    const mode = sandboxOptions.find(option => option.value === draft.access.sandbox)?.label ?? draft.access.sandbox
    removed.push(`execution mode (now ${mode})`)
  }

  const affected = runs.queued + runs.running
  const work = [
    runs.queued ? `${runs.queued} queued ${runs.queued === 1 ? 'run' : 'runs'}` : '',
    runs.running ? `${runs.running} running ${runs.running === 1 ? 'conversation' : 'conversations'}` : '',
  ].filter(Boolean).join(' and ')
  const consequence = affected ? ` ${work} will not continue with the old access.` : ''
  if (removed.length)
    lines.push({ kind: 'reduction', section: 'projects', text: `Removed: ${removed.join(', ')}.${consequence}` })
  else if (affected)
    lines.push({ kind: 'reduction', section: 'projects', text: `Changed access.${consequence}` })
  if (audience && lines.some(line => line.kind === 'power' || line.kind === 'secret'))
    lines.push(audienceReviewLine(audience, draft.access.installation))

  return lines
}

/** Who the new rights reach, shown after every power or secret the review lists. */
export function audienceReviewLine(audience: ReviewAudience, administration = false): ReviewLine {
  const accounts = audience.accounts.join(', ')
  const rules = audience.hookRules.length ? audience.hookRules.join(', ') : 'none configured'
  return {
    kind: 'audience',
    section: 'people',
    text: administration
      ? `Agent administration requires a direct conversation written only by the owner. Accounts with access to this agent: ${accounts}. Hook rules that can use this agent: ${rules}.`
      : `These new rights apply to: ${accounts}. Hook rules that can use this agent: ${rules}.`,
  }
}

/** A plugin delegation answering as the agent, as `POST /agents/{id}/preview` reports it. */
export type DelegationEffect = import('../../../packages/contracts/generated/typescript/AgentDelegationEffect').AgentDelegationEffect
export type Preview = import('../../../packages/contracts/generated/typescript/AgentPreview').AgentPreview

export function needsReview(lines: ReviewLine[], preview: Preview | null) {
  const runs = preview ? preview.runs.queued + preview.runs.running : 0
  const delegations = preview?.delegations.some(item => item.suspended && !item.alreadySuspended) ?? false
  return lines.some(line => line.kind !== 'reduction' || line.requiresReview) || runs > 0 || delegations
}

export interface Issue {
  section: SectionId
  text: string
}

/**
 * What the owner should check: grants that exist but cannot be used, targets that are gone, and
 * delegations answering as the agent (`agentId`) that wait for reapproval.
 */
export function issues(draft: AgentDraft, context: Context, isMain: boolean, agentId: string | null = null) {
  const found: Issue[] = []
  const access = draft.access
  // Until the workspace lists load, a grant cannot be said to be gone.
  if (!isMain && !context.workspaceUnavailable) {
    for (const id of access.projects ?? []) {
      if (!context.projects.some(project => project.id === id))
        found.push({ section: 'projects', text: 'A selected project no longer exists.' })
    }

    for (const key of access.skills ?? []) {
      if (!context.skills.some(skill => skillKey(skill) === key))
        found.push({ section: 'skills', text: `The skill “${skillLabel(key, context.projects).name}” no longer exists.` })
    }

    for (const connection of context.mcps) {
      if (!connection.enabled && (access.mcps === null || access.mcps.includes(connection.id)))
        found.push({ section: 'mcps', text: `The MCP connection “${connection.name}” is disabled on the installation. The agent keeps it but cannot use it until it is enabled again.` })
    }
  }

  for (const id of context.nodesUnavailable ? [] : access.nodes ?? []) {
    const problem = runProblem(id, access, context.nodes)
    if (problem === 'missing')
      found.push({ section: 'nodes', text: 'A machine this agent can run on no longer exists.' })
    else if (problem === 'backend')
      found.push({ section: 'nodes', text: `${nodeName(context.nodes.find(item => item.id === id), id)} uses another execution backend: this agent cannot run there.` })
  }

  for (const id of context.nodesUnavailable ? [] : draft.exclusiveNodes ?? []) {
    const node = context.nodes.find(item => item.id === id)
    // The current runner exists even when the node list omits it.
    if (!node && id === LOCAL_NODE_ID)
      continue
    if (!node || node.revoked)
      found.push({ section: 'nodes', text: 'An exclusive reservation targets a machine that no longer exists.' })
    else if (!runsOn(access, id))
      found.push({ section: 'nodes', text: `The exclusive reservation on ${nodeName(node, id)} is inactive: this agent cannot run there.` })
  }

  if (context.pluginsUnavailable)
    return found

  for (const id of draft.plugins ?? []) {
    const connection = context.connections.find(item => item.id === id)
    if (!connection)
      found.push({ section: 'plugins', text: 'A granted plugin instance no longer exists.' })
    else if (!grantableConnection(connection, context.packages))
      found.push({ section: 'plugins', text: `${connectionLabel(id, context)} is unavailable: its plugin needs review or no longer gives agents access.` })
    else if (!connection.enabled)
      found.push({ section: 'plugins', text: `${connectionLabel(id, context)} is disabled: the access is kept but cannot be used.` })
  }

  for (const connection of context.connections) {
    if (agentId && connection.agentId === agentId && connection.enabled && connection.status.state === 'needs_review')
      found.push({ section: 'plugins', text: `${connection.name} is suspended until it is reapproved.` })
  }

  return found
}

/** "3 projects · 2 machines · 1Password" for the agents list. */
export function accessSummary(agent: Agent, context: Pick<Context, 'packages' | 'connections'> & { nodes?: ExecutionNode[] }) {
  const { access } = agent
  const plugins = agent.plugins ?? []
  const count = (value: string[] | null | undefined, noun: string, all: string) => value === null || value === undefined
    ? all
    : `${value.length || 'No'} ${noun}${value.length === 1 ? '' : 's'}`
  const parts = [
    agent.id === MAIN_AGENT_ID ? 'All projects' : count(access.projects, 'project', 'All projects'),
    count(access.nodes, 'machine', 'All machines'),
    ...(backendOf(access) === 'native' ? ['Native process'] : []),
  ]
  // Named by package when the catalogue says which; members, who do not see plugins, get a count.
  const packages = new Set<string>()
  let unnamed = 0
  for (const id of plugins) {
    const connection = context.connections.find(item => item.id === id)
    const name = context.packages.find(entry => entry.id === connection?.pluginId)?.manifest?.name
    if (name)
      packages.add(name)
    else
      unnamed++
  }

  parts.push(...packages)
  if (unnamed)
    parts.push(`${unnamed} ${packages.size ? 'other ' : ''}plugin${unnamed === 1 ? '' : 's'}`)
  // Only an effective reservation, which the node list says; without it, none is claimed.
  if (agent.exclusiveNodes?.length && context.nodes && effectiveExclusive({ access, exclusiveNodes: agent.exclusiveNodes }, context.nodes).length)
    parts.push('Exclusive reservation')
  if (access.installation)
    parts.push('Installation management')
  if (access.agentAdministration)
    parts.push('Native administrator grants')
  if (access.delegation)
    parts.push('Task delegation')
  if (access.browser)
    parts.push('Patchright browser')
  return parts.join(' · ')
}

/** Guesses which section a server error belongs to, so the page can point at it. */
export function errorSection(message: string): SectionId | undefined {
  const text = message.toLowerCase()
  const rules: [SectionId, RegExp][] = [
    ['model', /\bacp\b/],
    // "Grant one GitHub instance per agent: its runs use that instance's credentials."
    ['plugins', /plugin|1password|delegation|instance|credential/],
    ['nodes', /node|exclusive|reserv/],
    ['powers', /installation|browser|agent administration/],
    ['mcps', /mcp|tool/],
    ['skills', /skill/],
    ['projects', /project/],
    ['model', /model|provider|reasoning|speed|codex|claude|opencode|antigravity/],
    ['advanced', /time limit|timeout/],
    ['identity', /name|description|instruction/],
  ]
  return rules.find(([, pattern]) => pattern.test(text))?.[0]
}
