<script setup lang="ts">
import type { McpReplacementInput } from '../../../../packages/contracts/generated/typescript/McpReplacementInput'
import type { McpView } from '../../../../packages/contracts/mcp'
import type { AgentAccess, ConnectionHealth, ToolEffect } from '../mcp-tools'
import { twMerge } from 'tailwind-merge'
import {
  computed,
  nextTick,
  onMounted,
  ref,
  watch,
} from 'vue'
import {
  useRoute,
  useRouter,
} from 'vue-router'
import { cancelMcpConnection } from '../../../../packages/contracts/generated/cancelMcpConnection'
import { deleteMcp } from '../../../../packages/contracts/generated/deleteMcp'
import { disconnectMcp } from '../../../../packages/contracts/generated/disconnectMcp'
import { updateMcp } from '../../../../packages/contracts/generated/updateMcp'
import { analytics } from '../analytics'
import {
  api,
  ApiError,
  fenceMcpRefresh,
  forgetDeletedMcp,
  listKnown,
  notify,
  refresh,
  refreshAgentList,
  refreshMcps,
  rememberMcpView,
  state,
} from '../api'
import AgentAvatar from '../components/AgentAvatar.vue'
import Icon from '../components/Icon.vue'
import McpMark from '../components/McpMark.vue'
import MenuButton from '../components/MenuButton.vue'
import Modal from '../components/Modal.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import UiSegments from '../components/UiSegments.vue'
import UiSwitch from '../components/UiSwitch.vue'
import { guardEditorNavigation, useDiscardNavigation } from '../discard-navigation'
import {
  Activity,
  ArrowLeft,
  ChevronRight,
  Copy,
  Globe,
  Info,
  KeyRound,
  LoaderCircle,
  LogIn,
  MoreHorizontal,
  Plus,
  Search,
  Server,
  Shield,
  Terminal,
  Trash2,
  TriangleAlert,
  Wrench,
  X,
} from '../icons'
import {
  captureMcpScope,
  mcpCallbackUrl,
  oauthMessages,
  signIn,
  testConnection,
  useCurrentMcpPage,
} from '../mcp-actions'
import { editedMcpName, formatMcpCommand, scopeWords } from '../mcp-input'
import {
  afterCredentialRemoval,
  agentsWithAccess,
  checkedLabel,
  connectionFix,
  connectionHealth,
  credentialsReason,
  enabledToolCount,
  endpointLabel,
  fixLabel,
  fixSection,
  groupTools,
  isSlackMcpEndpoint,
  MAX_PICKED_TOOLS,
  oauthSettingsRequired,
  toolEffect,
  toolEnabled,
} from '../mcp-tools'
import {
  focusIsUnclaimed,
  focusPageHeading,
  keepFocusOn,
  useEditorSectionReturn,
  useSteadyFocus,
} from '../navigation-focus'
import { useStickySaveBar } from '../sticky-save-bar'
import { iconButton } from '../ui'

type Section = 'server' | 'sign-in' | 'tools' | 'agents' | 'network'

type Auth = McpView['auth']

interface Draft {
  name: string
  transport: McpView['transport']
  url: string
  command: string
  args: string[]
  auth: Auth
  clientId: string
  scopes: string
  allowPrivateNetwork: boolean
  enabled: boolean
  enabledTools: string[] | null
  explicitToolPolicy: boolean
  token: string
  clientSecret: string
  env: { key: string, value: string, saved: boolean }[]
}

const route = useRoute()
const router = useRouter()
const stillOnPage = useCurrentMcpPage()
const id = computed(() => String(route.params.id))
const connection = ref<McpView>()

function observeConnection(item: McpView | undefined) {
  const previous = connection.value
  if (!item || previous?.id !== item.id || item.revision >= previous.revision)
    connection.value = item
}

function rememberMutation(item: McpView) {
  const displayed = connection.value
  if (!displayed)
    return
  return rememberMcpView(displayed.revision > item.revision ? displayed : item)
}

watch(() => state.mcps.find(item => item.id === id.value), observeConnection, { immediate: true, flush: 'sync' })
const loaded = ref(false)
const loadError = ref('')
const agentsError = ref('')
const error = ref('')
const busy = ref('')
const draft = ref<Draft>(blank())
const slackEndpoint = computed(() => isSlackMcpEndpoint(draft.value.url))
const removing = ref<'delete' | 'credentials' | null>(null)
const removalError = ref('')
const { pendingLeave, confirmLeave, resolveLeave } = useDiscardNavigation()
const leaving = ref(false)
const toolQuery = ref('')
const toolFilter = ref<'all' | 'on' | 'off'>('all')
const effectFilter = ref<ToolEffect | 'any'>('any')
const callbackUrl = computed(() => connection.value?.callbackUrl || mcpCallbackUrl())
const oauthSettingsOpen = ref(route.query.oauthSettings === '1')

watch(() => route.query.oauthSettings, (value) => {
  if (value === '1')
    oauthSettingsOpen.value = true
})

const titles: Record<Section, string> = {
  'server': 'Server',
  'sign-in': 'Sign-in',
  'tools': 'Tools',
  'agents': 'Agents',
  'network': 'Network',
}
const section = computed<Section | undefined>(() => {
  const value = String(route.query.section ?? '') as Section
  return value in titles ? value : undefined
})
const {
  editorRoot,
  sectionList,
  editorHeading,
  sectionHeading: heading,
  sectionPanel,
  compactReturn,
} = useEditorSectionReturn(section)
const overview = ref<HTMLElement>()
const saveBar = useStickySaveBar()
const sections = computed<{ group: string, items: Section[] }[]>(() => [
  { group: 'Connection', items: draft.value.transport === 'http' ? ['server', 'sign-in'] : ['server'] },
  { group: 'Access', items: ['tools', 'agents'] },
  ...(draft.value.transport === 'http' ? [{ group: 'Advanced', items: ['network' as const] }] : []),
])

function blank(): Draft {
  return {
    name: '',
    transport: 'http',
    url: '',
    command: '',
    args: [],
    auth: 'none',
    clientId: '',
    scopes: '',
    allowPrivateNetwork: false,
    enabled: true,
    enabledTools: null,
    explicitToolPolicy: false,
    token: '',
    clientSecret: '',
    env: [],
  }
}

function fromConnection(item: McpView): Draft {
  return {
    name: item.name,
    transport: item.transport,
    url: item.url,
    command: item.command,
    args: [...item.args],
    auth: item.auth,
    clientId: item.clientId,
    scopes: item.scopes,
    allowPrivateNetwork: item.allowPrivateNetwork,
    enabled: item.enabled,
    enabledTools: item.enabledTools === null ? null : [...item.enabledTools],
    explicitToolPolicy: item.enabledTools !== null,
    token: '',
    clientSecret: '',
    env: item.envKeys.map(key => ({ key, value: '', saved: true })),
  }
}

// The saved version the draft started from: edits compare with it and save against its
// revision, so a change made elsewhere meanwhile is a conflict, not a silent overwrite.
const base = ref<McpView>()

function reset(to = connection.value) {
  base.value = to
  if (to)
    draft.value = fromConnection(to)
}

const changed = computed(() => {
  const saved = base.value
  if (!saved)
    return []
  const value = draft.value
  const http = value.transport === 'http'
  const stdio = value.transport === 'stdio'
  const list: string[] = []
  const envChanged = stdio && (value.env.some(row => !row.saved || row.value) || saved.envKeys.some(key => !value.env.some(row => row.saved && row.key === key)))
  const argsChanged = value.args.length !== saved.args.length || value.args.some((arg, index) => arg !== saved.args[index])
  const serverChanged = value.name !== saved.name
    || value.transport !== saved.transport
    || (http && value.url !== saved.url)
    || (stdio && (value.command !== saved.command || argsChanged || envChanged))
  if (serverChanged)
    list.push('server')
  if (http && (value.auth !== saved.auth || (value.auth === 'oauth' && (value.clientId !== saved.clientId || value.scopes !== saved.scopes || !!value.clientSecret)) || (value.auth === 'bearer' && !!value.token)))
    list.push('sign-in')
  if (!sameTools(value.enabledTools, saved.enabledTools))
    list.push('tools')
  if (http && value.allowPrivateNetwork !== saved.allowPrivateNetwork)
    list.push('network')
  if (value.enabled !== saved.enabled)
    list.push('availability')
  return list
})
const dirty = computed(() => changed.value.length > 0)

// The server forgets saved credentials when the endpoint's identity changes (same_endpoint).
// Scopes compare as the server stores them: words separated by single spaces.

function credentialEndpoint(value: Pick<Draft, 'transport' | 'url' | 'auth' | 'clientId' | 'scopes'>) {
  if (value.transport !== 'http')
    return ''
  return JSON.stringify([
    value.url.trim(),
    value.auth,
    ...(value.auth === 'oauth' ? [value.clientId.trim(), scopeWords(value.scopes)] : []),
  ])
}

const endpointChanged = computed(() => {
  const saved = base.value
  return !!saved && credentialEndpoint(draft.value) !== credentialEndpoint(saved)
})

function editNetworkAddress(change: Partial<Pick<Draft, 'transport' | 'url'>>) {
  const current = draft.value
  if ((change.transport !== undefined && change.transport !== current.transport)
    || (change.url !== undefined && change.url.trim() !== current.url.trim())) {
    current.allowPrivateNetwork = false
  }

  Object.assign(current, change)
}

const serverUrl = computed({
  get: () => draft.value.url,
  set: url => editNetworkAddress({ url }),
})
const serverTransport = computed({
  get: () => draft.value.transport,
  set: transport => editNetworkAddress({ transport }),
})

watch(() => credentialEndpoint(draft.value), () => {
  // Typed replacements belong to the remote endpoint where they were entered.
  draft.value.token = ''
  draft.value.clientSecret = ''
})
const endpointNotice = computed(() => {
  if (draft.value.transport !== base.value?.transport) {
    return draft.value.transport === 'http'
      ? 'Switching to a remote URL removes the saved environment variables.'
      : 'Switching to a command removes the saved token or sign-in.'
  }

  if (draft.value.auth === 'bearer')
    return 'This change removes the saved token: enter it again before saving.'
  return draft.value.auth === 'oauth'
    ? 'This change removes the saved sign-in and client secret: sign in again after saving.'
    : 'This change removes the saved credentials.'
})

/** Selections compare as sets: « all tools » (null) differs from any list. */
function sameTools(a: string[] | null, b: string[] | null) {
  if (a === null || b === null)
    return a === b
  const set = new Set(a)
  return set.size === new Set(b).size && b.every(name => set.has(name))
}

watch([connection, dirty], ([item]) => {
  if (item) {
    loadError.value = ''
    loaded.value = true
    // A refresh adopts the new version unless the person is editing the one they opened.
    if (base.value?.id !== item.id || !dirty.value)
      reset(item)
  }
}, { immediate: true })

const health = computed<ConnectionHealth>(() => connection.value ? connectionHealth(connection.value) : 'untested')
const fix = computed(() => connection.value ? connectionFix(connection.value) : null)
const healthLabels: Record<ConnectionHealth, string> = {
  'error': 'Connection error',
  'sign-in': 'Sign in required',
  'credentials': 'Credentials required',
  'untested': 'Not tested',
  'connected': 'Connected',
  'off': 'Off',
}
const healthTones: Record<ConnectionHealth, string> = {
  'error': 'bg-coral-soft text-danger',
  'sign-in': 'bg-warning-surface text-warning',
  'credentials': 'bg-warning-surface text-warning',
  'untested': 'bg-hover text-muted',
  'connected': 'bg-[light-dark(#dff3ee,#163a33)] text-success',
  'off': 'bg-hover text-muted',
}
const authLabels: Record<Auth, string> = { oauth: 'OAuth', bearer: 'API token', none: 'No sign-in' }

const enabledCount = computed(() => connection.value ? enabledToolCount({ enabledTools: draft.value.enabledTools, tools: connection.value.tools }) : 0)
const access = computed(() => connection.value
  ? agentsWithAccess(state.agents, { ...connection.value, enabled: draft.value.enabled, enabledTools: draft.value.enabledTools })
  : [])
const accessKnown = computed(() => access.value.length > 0 || listKnown('agents'))
const summaries = computed<Record<Section, string>>(() => ({
  'server': draft.value.transport === 'http' ? 'Remote' : 'Agent VM',
  'sign-in': authLabels[draft.value.auth],
  'tools': connection.value ? `${enabledCount.value} / ${connection.value.tools.length}` : '',
  'agents': accessKnown.value ? String(access.value.length) : '',
  'network': draft.value.allowPrivateNetwork ? 'Private allowed' : 'Public',
}))

// Tools
const annotated = computed(() => connection.value?.tools.some(tool => toolEffect(tool) !== null) ?? false)
const shownTools = computed(() => {
  const text = toolQuery.value.trim().toLowerCase()
  return (connection.value?.tools ?? []).filter((tool) => {
    const on = toolEnabled(draft.value, tool.name)
    if (toolFilter.value === 'on' && !on)
      return false
    if (toolFilter.value === 'off' && on)
      return false
    if (effectFilter.value !== 'any' && toolEffect(tool) !== effectFilter.value)
      return false
    return !text || `${tool.name} ${tool.title ?? ''} ${tool.description ?? ''}`.toLowerCase().includes(text)
  })
})
const catalogueGroups = computed(() => groupTools(connection.value?.tools ?? []))
const showToolGroups = computed(() => catalogueGroups.value.length > 1)
const groups = computed(() => {
  const visible = new Set(shownTools.value.map(tool => tool.name))
  return catalogueGroups.value.map((group) => {
    const tools = group.tools.filter(tool => visible.has(tool.name))
    return { ...group, tools, filtered: tools.length !== group.tools.length }
  }).filter(group => group.tools.length)
})

function accessLabel(entry: AgentAccess) {
  const count = enabledCount.value
  if (entry.fixed)
    return 'Every connection and enabled tool'
  if (entry.tools === null)
    return count === 1 ? 'The enabled tool' : `All ${count} enabled tools`
  return `${entry.tools.length} of ${count} ${count === 1 ? 'tool' : 'tools'}`
}

const effectLabels: Record<ToolEffect, string> = { read: 'Read-only', write: 'Writes', destructive: 'Destructive' }
const effectTones: Record<ToolEffect, string> = {
  read: 'bg-[light-dark(#dff3ee,#163a33)] text-success',
  write: 'bg-warning-surface text-warning',
  destructive: 'bg-coral-soft text-danger',
}

function setPolicy(all: boolean) {
  // Choosing the current policy again keeps the tools picked so far.
  if ((draft.value.enabledTools === null) === all)
    return
  const names = connection.value?.tools.map(tool => tool.name) ?? []
  draft.value.explicitToolPolicy = !all
  // A large catalogue starts from nothing: a connection picks at most MAX_PICKED_TOOLS.
  draft.value.enabledTools = all ? null : names.length <= MAX_PICKED_TOOLS ? names : []
}

const overPicked = computed(() => (draft.value.enabledTools?.length ?? 0) > MAX_PICKED_TOOLS)
const canToggleTools = computed(() => draft.value.enabledTools !== null || (connection.value?.tools.length ?? 0) <= MAX_PICKED_TOOLS)

function setTools(names: string[], on: boolean) {
  if (!canToggleTools.value)
    return
  const catalogue = connection.value?.tools.map(tool => tool.name) ?? []
  const current = draft.value.enabledTools ?? catalogue
  const picked = new Set(on ? [...current, ...names] : current.filter(name => !names.includes(name)))
  if (!draft.value.explicitToolPolicy && picked.size === new Set(catalogue).size && catalogue.every(name => picked.has(name))) {
    draft.value.enabledTools = null
    return
  }

  // Catalogue order first, so turning a tool off and on again is no change.
  draft.value.enabledTools = [...catalogue.filter(name => picked.has(name)), ...[...picked].filter(name => !catalogue.includes(name))]
}

function groupState(names: string[]) {
  const on = names.filter(name => toolEnabled(draft.value, name)).length
  return { checked: on === names.length, indeterminate: on > 0 && on < names.length }
}

// Saving
function payload(): McpReplacementInput {
  const value = draft.value
  const saved = base.value!
  const http = value.transport === 'http'
  const stdio = value.transport === 'stdio'
  const auth = http ? value.auth : 'none'
  // Older forms kept these inactive settings. Keep their saved values during an edit
  // in the same mode so the server's credential identity stays intact.
  const sameMode = value.transport === saved.transport && auth === saved.auth
  const url = value.url.trim()
  const rows = stdio ? value.env.filter(row => row.key.trim()) : []
  if (overPicked.value)
    throw new Error(`Pick at most ${MAX_PICKED_TOOLS} tools, or choose « All tools, including new ones ».`)
  if (stdio) {
    if (new Set(rows.map(row => row.key.trim())).size !== rows.length)
      throw new Error('Environment variable names must be unique.')
    if (rows.some(row => !/^[A-Z_]\w*$/i.test(row.key.trim())))
      throw new Error('Environment variable names use letters, digits and underscores, and cannot start with a digit.')
  }

  const env = stdio ? Object.fromEntries(rows.filter(row => !row.saved || row.value).map(row => [row.key.trim(), row.value])) : {}
  return {
    name: value.name.trim(),
    transport: value.transport,
    url: http && (!sameMode || url !== saved.url.trim()) ? url : sameMode ? saved.url : '',
    command: stdio ? value.command.trim() : '',
    args: stdio ? value.args : [],
    auth,
    clientId: auth === 'oauth' ? value.clientId.trim() : sameMode ? saved.clientId : '',
    scopes: auth === 'oauth' ? scopeWords(value.scopes) : sameMode ? saved.scopes : '',
    allowPrivateNetwork: http ? value.allowPrivateNetwork : false,
    enabled: value.enabled,
    enabledTools: value.enabledTools,
    // A saved key removed and typed again is replaced, not removed after being set.
    removeEnv: stdio ? saved.envKeys.filter(key => !rows.some(row => row.key.trim() === key)) : [],
    ...(Object.keys(env).length ? { env } : {}),
    ...(http && value.auth === 'bearer' && value.token ? { token: value.token } : {}),
    ...(http && value.auth === 'oauth' && value.clientSecret ? { clientSecret: value.clientSecret } : {}),
  }
}

// What is wrong leaves the page once the server works again.
useSteadyFocus(held => held.closest('[data-health-panel]')
  ? () => health.value === 'connected' ? editorHeading.value : undefined
  : undefined)

/** An action disables its control, or takes it away: the keyboard stays there, then goes to the title. */
async function release(held: Element | null) {
  busy.value = ''
  await nextTick()
  if (held !== document.body)
    keepFocusOn(held, editorHeading.value)
}

/**
 * The bar leaves once nothing waits to be saved, and the page stays where it is: the keyboard goes to the
 * open section as a whole, since its heading would be brought back into view when the content changes size.
 */
async function leaveSaveBar(held: Element | null) {
  await nextTick()
  if (held !== document.body && !held?.isConnected && focusIsUnclaimed(document))
    (sectionPanel.value ?? overview.value)?.focus({ preventScroll: true })
}

function discard() {
  const held = document.activeElement
  reset()
  void leaveSaveBar(held)
}

async function save() {
  const saved = base.value
  if (!saved || !dirty.value)
    return
  const held = document.activeElement
  busy.value = 'save'
  error.value = ''
  // Saving resets the state to « not tested »: check again a remote connection that worked.
  // A command is never run implicitly: its test stays an explicit choice.
  const retest = draft.value.enabled && draft.value.transport === 'http' && (saved.state === 'connected' || (draft.value.auth === 'bearer' && !!draft.value.token))
  const sameScope = captureMcpScope()
  try {
    const updated = await updateMcp(api, { id: saved.id, revision: saved.revision, connection: payload() })
    if (!sameScope() || id.value !== updated.id)
      return
    const latest = rememberMutation(updated)
    if (!latest)
      return
    reset(latest)
    await leaveSaveBar(held)
    analytics.track('mcp_server_updated')
    notify('MCP saved')
    await refreshMcps().catch(() => {})
    if (sameScope() && retest && !(updated.auth === 'oauth' && updated.signedIn === false))
      await testConnection(updated.id, updated.revision).catch(error => notify((error as Error).message))
  }
  catch (e) {
    if (sameScope()) {
      error.value = (e as Error).message
      if (e instanceof ApiError && e.status === 409)
        void refreshMcps().catch(() => {})
    }
  }
  finally {
    await release(held)
  }
}

async function act(kind: 'test' | 'connect' | 'cancel') {
  const saved = connection.value
  if (!saved || ((kind === 'test' || kind === 'connect') && dirty.value))
    return
  const held = document.activeElement
  busy.value = kind
  error.value = ''
  try {
    if (kind === 'test') {
      await testConnection(saved.id, saved.revision)
    }
    else if (kind === 'connect') {
      await signIn(saved.id, saved.revision, stillOnPage)
    }
    else {
      await cancelMcpConnection(api, { id: saved.id })
      fenceMcpRefresh()
      await refreshMcps()
      notify('Sign-in cancelled')
    }
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    await release(held)
  }
}

function openRemoval(kind: 'delete' | 'credentials') {
  removalError.value = ''
  removing.value = kind
}

async function confirmRemoval() {
  const saved = connection.value
  if (!saved || !removing.value)
    return
  const held = document.activeElement
  busy.value = 'remove'
  removalError.value = ''
  const sameScope = captureMcpScope()
  try {
    if (removing.value === 'delete') {
      await deleteMcp(api, { id: saved.id })
      analytics.track('mcp_server_deleted')
      if (!sameScope())
        return
      removing.value = null
      forgetDeletedMcp(saved.id)
      notify('MCP deleted')
      if (stillOnPage()) {
        leaving.value = true
        await router.replace('/mcps')
        await nextTick()
        if (focusIsUnclaimed(document))
          focusPageHeading(document.querySelector('main') ?? undefined)
      }

      await refresh().catch(() => {})
    }
    else {
      const removed = await disconnectMcp(api, { id: saved.id })
      if (!sameScope())
        return
      removing.value = null
      if (!connection.value)
        return
      fenceMcpRefresh()
      // Only advance the draft past our own removal. An intervening edit must still conflict.
      const baseline = base.value
      if (baseline?.id === saved.id && id.value === saved.id && removed.revision === baseline.revision + 1) {
        const committed = afterCredentialRemoval(baseline, removed.revision)
        const latest = rememberMutation(committed)
        if (!latest)
          return
        if (dirty.value) {
          base.value = committed
          draft.value.env = draft.value.env.flatMap(row =>
            !row.saved ? [row] : row.value ? [{ ...row, saved: false }] : [])
        }
        else {
          reset(latest)
        }
      }

      notify('Credentials removed')
      await refreshMcps().catch(() => {})
    }
  }
  catch (e) {
    removalError.value = (e as Error).message
  }
  finally {
    await release(held)
  }
}

async function copy(text: string, what: string) {
  try {
    await navigator.clipboard.writeText(text)
    notify(`${what} copied`)
  }
  catch {
    error.value = `Clipboard unavailable. Select the ${what.toLowerCase()} to copy it.`
  }
}

function open(target?: Section, showOAuthSettings = false) {
  if (showOAuthSettings)
    oauthSettingsOpen.value = true
  const query: Record<string, string> = {}
  if (target)
    query.section = target
  if (showOAuthSettings)
    query.oauthSettings = '1'
  void router.push({ query })
}

// Deleting sets `leaving`; any other navigation with unsaved edits asks, even during an action.
guardEditorNavigation(() => dirty.value && !leaving.value, confirmLeave, 'id')

function answerLeave(discard: boolean) {
  if (discard)
    reset()
  resolveLeave(discard)
}

watch([id, () => section.value === 'agents'], () => {
  void refreshAgentList().then(() => {
    agentsError.value = ''
  }, (e) => {
    agentsError.value = (e as Error).message
  })
}, { immediate: true })

// Read again by the workspace too, once the installation answers.
watch(() => state.agents, () => agentsError.value = '')

async function loadConnection() {
  loadError.value = ''
  try {
    await refreshMcps()
    loaded.value = true
  }
  catch (e) {
    if (!connection.value)
      loadError.value = (e as Error).message || 'The connection could not be loaded.'
  }
}

onMounted(() => {
  const message = oauthMessages[String(route.query.oauth ?? '')]
  if (message) {
    notify(message)
    void router.replace({ query: {} })
  }

  void loadConnection()
})

const sectionHelp = computed(() => {
  if (section.value === 'sign-in')
    return draft.value.auth === 'oauth' ? 'You approve access with your account, and tokens refresh on their own.' : undefined
  if (section.value === 'tools') {
    return [
      `Agents with access to ${connection.value?.name} can call only the enabled tools. You can narrow this further per agent.`,
      'With « All tools, including new ones », tools the server adds later are available right away. With « Only the tools I pick », new tools stay off until you enable them here.',
      `You can pick at most ${MAX_PICKED_TOOLS} tools. To give agents more, choose « All tools, including new ones ».`,
    ].join('\n\n')
  }

  if (section.value === 'agents')
    return 'Give another agent access from its page, under MCP & tools.'
  return undefined
})
const signInChoices = computed(() => [
  {
    value: 'oauth' as const,
    icon: LogIn,
    title: 'Sign in',
    detail: 'Approve with your account.',
  },
  {
    value: 'bearer' as const,
    icon: KeyRound,
    title: 'API token',
    detail: 'A token the server gave you.',
  },
  {
    value: 'none' as const,
    icon: Globe,
    title: 'No sign-in',
    detail: 'Public or private-network servers.',
  },
])
const accountState = computed(() => {
  const saved = connection.value
  if (!saved || saved.auth !== 'oauth')
    return ''
  if (saved.state === 'connected' && saved.signedIn !== false)
    return 'Signed in. Tokens refresh on their own.'
  if (saved.state === 'needs-auth')
    return saved.signedIn === true ? 'The provider asks to sign in again.' : 'Sign in is required.'
  if (saved.signedIn === false)
    return 'Not signed in yet.'
  return saved.state === 'error' ? 'Signed in, but the last check failed.' : 'Signed in. Test to check the connection.'
})
</script>

<template>
  <div class="@container mx-auto flex w-full max-w-310 min-w-0 flex-col">
    <header class="mb-6 flex min-w-0 items-center gap-4 @max-[660px]:mb-4 @max-[660px]:flex-wrap @max-[660px]:gap-3">
      <RouterLink
        to="/mcps"
        class="inline-flex min-h-11 shrink-0 items-center gap-1 rounded-lg text-sm text-muted hover:text-ink @max-[660px]:min-w-11 @max-[660px]:justify-center"
        aria-label="Back to MCP servers"
      >
        <span class="hidden @max-[660px]:inline-flex"><Icon :name="ArrowLeft" :size="18" /></span><span class="inline-flex items-center gap-1 @max-[660px]:hidden">MCP servers<Icon :name="ChevronRight" :size="14" /></span>
      </RouterLink>
      <McpMark
        :name="draft.name || connection?.name || '?'"
        :identity="id"
        :size="44"
        :muted="connection && !connection.enabled"
      />
      <div class="min-w-0 flex-1">
        <h1 ref="editorHeading" tabindex="-1" class="truncate text-2xl! leading-tight! tracking-[-0.03em]! @max-[660px]:text-xl!">
          {{ connection?.name ?? 'MCP' }}
        </h1>
        <p v-if="connection" class="mt-1 flex min-w-0 flex-wrap items-center gap-2 text-xs text-muted">
          <span
            class="inline-flex h-5.5 items-center gap-1.5 rounded-full px-2.25 text-2xs font-semibold"
            :class="healthTones[health]"
            role="status"
            data-testid="mcp-state"
          >
            <span class="size-1.75 rounded-full bg-current" />{{ healthLabels[health] }}
          </span>
          <span v-if="connection.checkedAt">{{ checkedLabel(connection.checkedAt) }}</span>
          <span class="@max-[660px]:hidden">· {{ connection.transport === 'stdio' ? 'Runs in the agent VM' : authLabels[connection.auth] }}</span>
        </p>
      </div>
      <div v-if="connection" class="flex shrink-0 items-center gap-2 @max-[660px]:w-full @max-[660px]:flex-wrap">
        <UiButton
          :disabled="!!busy || dirty"
          :title="dirty ? 'Save your changes before testing' : undefined"
          class="@max-[660px]:flex-1 @max-[660px]:px-2.5!"
          @click="act('test')"
        >
          <Icon :name="busy === 'test' ? LoaderCircle : Activity" :size="15" :class="{ 'animate-spin motion-reduce:animate-none': busy === 'test' }" />Test now
        </UiButton>
        <span class="flex h-9 items-center gap-1 rounded-lg border border-line pl-3 text-xs font-semibold whitespace-nowrap @max-[660px]:flex-1 @max-[660px]:justify-between">
          <span>Available to agents</span>
          <UiSwitch v-model="draft.enabled" label="Available to agents" :disabled="!!busy" />
        </span>
        <MenuButton :label="`Actions for ${connection.name}`" :trigger-class="twMerge(iconButton, 'icon-button size-9 border border-line')">
          <template #trigger>
            <Icon :name="MoreHorizontal" :size="18" />
          </template>
          <template #default="{ select }">
            <button
              v-if="connection.auth === 'oauth'"
              class="menu-item"
              role="menuitem"
              :disabled="!!busy || dirty"
              :title="dirty ? 'Save your changes first' : undefined"
              @click="select(() => fix === 'oauth-settings' ? open('sign-in', true) : act('connect'))"
            >
              <Icon :name="LogIn" :size="15" />{{ fix === 'oauth-settings' ? fixLabel(fix) : connection.state === 'connected' ? 'Reconnect account' : 'Sign in' }}
            </button><button class="menu-item" role="menuitem" @click="select(() => openRemoval('credentials'))">
              <Icon :name="KeyRound" :size="15" />Remove credentials
            </button><button class="menu-item text-danger!" role="menuitem" @click="select(() => openRemoval('delete'))">
              <Icon :name="Trash2" :size="15" />Delete MCP
            </button>
          </template>
        </MenuButton>
      </div>
    </header>

    <UiAlert v-if="error || agentsError" class="mb-4">
      {{ error || `The agents could not be read. ${agentsError}` }}
    </UiAlert>

    <UiAlert v-if="loadError && !connection" class="mb-4">
      {{ loadError }}
      <UiButton size="small" class="ml-2" @click="loadConnection">
        Retry
      </UiButton>
    </UiAlert>
    <div v-else-if="loaded && !connection" class="rounded-xl border border-dashed border-line p-6 text-sm text-muted">
      This MCP no longer exists. <RouterLink to="/mcps" class="text-accent hover:underline phone:-my-3.5 phone:py-3.5">
        Back to MCP servers
      </RouterLink>
    </div>

    <div v-else-if="connection" ref="editorRoot" class="@container min-w-0 flex-1">
      <fieldset
        aria-label="Connection settings"
        :disabled="!!busy"
        class="m-0 grid min-w-0 grid-cols-[232px_minmax(0,1fr)] items-start gap-8 border-0 p-0 @max-[660px]:grid-cols-1 @max-[660px]:gap-0"
      >
        <section
          v-if="!section"
          ref="overview"
          tabindex="-1"
          class="grid min-w-0 gap-4 pb-6 outline-none @min-[660px]:col-start-2 @min-[660px]:row-start-1"
          aria-label="Overview"
        >
          <div
            v-if="health !== 'connected'"
            data-health-panel
            class="flex flex-wrap items-start gap-3 rounded-xl px-5 py-4 text-sm"
            :class="health === 'error' ? 'bg-coral-soft text-[light-dark(#8a3520,#ffb4a2)]' : health === 'off' ? 'bg-hover text-muted' : 'bg-warning-surface text-warning'"
            role="status"
          >
            <Icon :name="health === 'error' ? TriangleAlert : health === 'off' ? Info : health === 'credentials' ? KeyRound : LogIn" :size="17" class="mt-0.5 shrink-0" />
            <p class="min-w-0 flex-1 leading-relaxed">
              <template v-if="health === 'off'">
                Turned off: agents keep their selection but cannot call this MCP until it is available again.
              </template>
              <template v-else-if="health === 'sign-in'">
                {{ connection.error || `Sign in so agents can discover and call the tools of ${connection.name}.` }}
              </template>
              <template v-else-if="health === 'untested'">
                Test the connection to discover its tools.
              </template>
              <template v-else-if="health === 'credentials'">
                {{ credentialsReason(connection) }}
              </template>
              <template v-else>
                {{ connection.error || 'The last check failed.' }}
              </template>
              <span v-if="fix !== 'oauth-settings' && health !== 'off' && connection.auth === 'oauth' && !connection.clientId && connection.state !== 'connected'" class="mt-1.5 flex items-center gap-1 text-xs text-muted">
                <button type="button" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="open('sign-in', true)">
                  OAuth settings
                </button>
                <UiHelp about="OAuth settings" text="If the provider stops sign-in, return here and enter its registered client ID in OAuth settings." />
              </span>
            </p>
            <UiButton
              v-if="fix === 'sign-in'"
              size="small"
              variant="primary"
              :disabled="!!busy || dirty"
              @click="act('connect')"
            >
              <Icon :name="LogIn" :size="14" />Sign in
            </UiButton>
            <UiButton
              v-if="connection.state === 'needs-auth' && connection.auth === 'oauth' && (!fix || fix === 'sign-in')"
              size="small"
              :disabled="!!busy"
              @click="act('cancel')"
            >
              Cancel sign-in
            </UiButton>
            <UiButton
              v-if="fix && fix !== 'sign-in'"
              size="small"
              variant="primary"
              @click="open(fixSection(fix), fix === 'oauth-settings')"
            >
              <Icon :name="KeyRound" :size="14" />{{ fixLabel(fix) }}
            </UiButton>
          </div>

          <div class="grid grid-cols-2 overflow-hidden rounded-[18px] border border-line bg-surface">
            <button type="button" class="grid gap-0.5 border-r border-line px-5 py-4 text-left hover:bg-hover" @click="open('tools')">
              <span class="font-heading text-xl font-extrabold">{{ enabledCount }}<span class="text-sm font-semibold text-muted"> / {{ connection.tools.length }}</span></span>
              <span class="text-xs text-muted">tools enabled</span>
            </button>
            <button type="button" class="grid gap-0.5 px-5 py-4 text-left hover:bg-hover" @click="open('agents')">
              <span class="font-heading text-xl font-extrabold">{{ accessKnown ? access.length : '—' }}</span>
              <span class="text-xs text-muted">{{ !accessKnown ? 'agents not known yet' : access.length === 1 ? 'agent with access' : 'agents with access' }}</span>
            </button>
          </div>

          <div class="overflow-hidden rounded-[18px] border border-line bg-surface">
            <div class="flex min-w-0 items-center gap-3 border-b border-line px-5 py-3.5">
              <Icon :name="connection.transport === 'http' ? Server : Terminal" :size="16" class="shrink-0 text-muted" />
              <span class="min-w-0 flex-1">
                <span class="block text-xs text-muted">{{ connection.transport === 'http' ? 'Server URL' : 'Command · runs in the agent VM' }}</span>
                <span class="block truncate font-mono text-xs">{{ connection.transport === 'http' ? connection.url : endpointLabel(connection) }}</span>
              </span>
              <button
                type="button"
                :class="twMerge(iconButton, 'icon-button')"
                :aria-label="connection.transport === 'http' ? 'Copy server URL' : 'Copy command'"
                @click="copy(connection.transport === 'http' ? connection.url : formatMcpCommand(connection.command, connection.args), connection.transport === 'http' ? 'Server URL' : 'Command')"
              >
                <Icon :name="Copy" :size="15" />
              </button>
            </div>
            <button
              v-if="connection.transport === 'http'"
              type="button"
              class="flex w-full min-w-0 items-center gap-3 border-b border-line px-5 py-3.5 text-left hover:bg-hover"
              @click="open('sign-in')"
            >
              <Icon :name="KeyRound" :size="16" class="shrink-0 text-muted" />
              <span class="min-w-0 flex-1">
                <span class="block text-xs text-muted">Sign-in</span>
                <span class="block text-sm">{{ authLabels[connection.auth] }}<template v-if="accountState">
                  · {{ accountState }}
                </template></span>
              </span>
              <Icon :name="ChevronRight" :size="16" class="text-subtle" />
            </button>
            <button type="button" class="flex w-full min-w-0 items-center gap-3 px-5 py-3.5 text-left hover:bg-hover" @click="open('agents')">
              <Icon :name="Wrench" :size="16" class="shrink-0 text-muted" />
              <span class="min-w-0 flex-1">
                <span class="block text-xs text-muted">Agents with access</span>
                <span class="flex min-w-0 items-center gap-2 text-sm">
                  <template v-if="access.length">
                    <span class="flex shrink-0"><AgentAvatar
                      v-for="entry in access.slice(0, 4)"
                      :key="entry.agent.id"
                      :name="entry.agent.name"
                      :identity="entry.agent.id"
                      :size="20"
                      class="-ml-1 ring-2 ring-surface first:ml-0"
                    /></span>
                    <span class="truncate">{{ access.map(entry => entry.agent.name).join(', ') }}</span>
                  </template>
                  <span v-else class="text-muted">{{ accessKnown ? 'No agent yet' : 'Not known yet' }}</span>
                </span>
              </span>
              <Icon :name="ChevronRight" :size="16" class="text-subtle" />
            </button>
          </div>
        </section>

        <nav
          ref="sectionList"
          class="sticky top-0 grid min-w-0 gap-0.5 @min-[660px]:col-start-1 @min-[660px]:row-start-1 @max-[660px]:static @max-[660px]:pb-2"
          :class="section ? '@max-[660px]:hidden' : ''"
          aria-label="MCP sections"
        >
          <button
            type="button"
            class="flex min-h-10 items-center rounded-lg px-3.5 text-sm font-semibold @max-[660px]:hidden"
            :class="!section ? 'bg-soft text-accent' : 'text-muted hover:bg-hover hover:text-ink'"
            :aria-current="!section ? 'page' : undefined"
            data-editor-section="overview"
            @click="open()"
          >
            Overview
          </button>
          <template v-for="group in sections" :key="group.group">
            <p class="mt-4 mb-1 px-3.5 text-xs font-semibold text-muted @max-[660px]:mt-5 @max-[660px]:px-1">
              {{ group.group }}
            </p>
            <button
              v-for="item in group.items"
              :key="item"
              type="button"
              class="flex min-h-10 min-w-0 scroll-my-2 items-center gap-2 rounded-lg px-3.5 text-left text-sm @max-[660px]:min-h-14 @max-[660px]:rounded-none @max-[660px]:border-b @max-[660px]:border-line @max-[660px]:px-1"
              :class="section === item ? 'bg-soft font-semibold text-accent' : 'text-ink hover:bg-hover'"
              :aria-current="section === item ? 'page' : undefined"
              :data-editor-section="item"
              @click="open(item)"
            >
              <span class="min-w-0 flex-1 truncate">{{ titles[item] }}</span>
              <span v-if="changed.includes(item)" class="size-2 shrink-0 rounded-full bg-warning" aria-label="Unsaved" />
              <span class="shrink-0 text-xs text-muted tabular-nums">{{ summaries[item] }}</span>
              <span class="hidden shrink-0 text-muted @max-[660px]:inline-flex"><Icon :name="ChevronRight" :size="16" /></span>
            </button>
          </template>
        </nav>

        <div v-if="section" class="min-w-0 pb-6 @min-[660px]:col-start-2 @min-[660px]:row-start-1">
          <RouterLink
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
              <Icon :name="ArrowLeft" :size="16" />Overview
            </a>
          </RouterLink>

          <section
            ref="sectionPanel"
            tabindex="-1"
            :aria-labelledby="`mcp-section-${section}`"
            class="grid min-w-0 gap-5 outline-none"
          >
            <div class="flex min-w-0 items-center gap-1.5">
              <h2
                :id="`mcp-section-${section}`"
                ref="heading"
                tabindex="-1"
                class="text-xl! font-heading outline-none"
              >
                {{ titles[section] }}
                <small v-if="section === 'tools'" class="ml-2 font-sans text-sm font-medium text-muted">{{ enabledCount }} of {{ connection.tools.length }} enabled</small>
              </h2>
              <UiHelp v-if="sectionHelp" :about="titles[section]" :text="sectionHelp" />
            </div>

            <!-- Server -->
            <template v-if="section === 'server'">
              <label>Name<input :value="draft.name" required @input="draft.name = editedMcpName($event)"></label>
              <UiSegments
                v-model="serverTransport"
                label="Connection type"
                :options="[{ value: 'http', label: 'Remote URL', icon: Server }, { value: 'stdio', label: 'Command in the agent VM', icon: Terminal }]"
                compact
              />
              <label v-if="draft.transport === 'http'">Server URL<input
                v-model="serverUrl"
                type="url"
                required
                placeholder="https://example.com/mcp"
                class="font-mono"
              ></label>
              <p v-if="draft.transport === 'http' && base?.allowPrivateNetwork && draft.url.trim() !== base.url.trim() && !draft.allowPrivateNetwork" class="text-sm text-warning">
                Review <button type="button" class="font-semibold underline" @click="open('network')">
                  Network
                </button> if the new URL requires private access.
              </p>
              <template v-if="draft.transport === 'stdio'">
                <div class="relative">
                  <label>Command<input
                    v-model="draft.command"
                    required
                    placeholder="e.g. npx"
                    class="font-mono"
                  ></label>
                  <UiHelp about="Command" text="Commands run in the agent’s environment." corner />
                  <p class="mt-1 text-xs text-muted">
                    Test starts it in the installation manager’s home directory, outside any VM.
                  </p>
                </div>
                <fieldset class="grid min-w-0 gap-2.5 rounded-xl border border-line p-3.5">
                  <legend class="px-1 text-xs font-medium text-muted">
                    Arguments
                  </legend>
                  <div v-for="(_, index) in draft.args" :key="index" class="grid grid-cols-[minmax(0,1fr)_36px] gap-1.75">
                    <textarea
                      v-model="draft.args[index]"
                      rows="1"
                      class="font-mono"
                      :aria-label="`Argument ${index + 1}`"
                    />
                    <button
                      type="button"
                      :class="twMerge(iconButton, 'icon-button')"
                      :aria-label="`Remove argument ${index + 1}`"
                      @click="draft.args.splice(index, 1)"
                    >
                      <Icon :name="X" :size="15" />
                    </button>
                  </div>
                  <UiButton
                    type="button"
                    size="small"
                    class="justify-self-start"
                    @click="draft.args.push('')"
                  >
                    <Icon :name="Plus" :size="14" /> Add argument
                  </UiButton>
                </fieldset>
                <fieldset class="grid min-w-0 gap-2.5 rounded-xl border border-line p-3.5">
                  <legend class="px-1 text-xs font-medium text-muted">
                    Environment variables
                  </legend>
                  <div v-for="(row, index) in draft.env" :key="index" class="grid grid-cols-[minmax(0,1fr)_36px] gap-1.75 @min-[450px]:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_36px]">
                    <input
                      v-model="row.key"
                      :readonly="row.saved"
                      class="font-mono text-2xs!"
                      :aria-label="`Variable ${index + 1} name`"
                      placeholder="NAME"
                    >
                    <input
                      v-model="row.value"
                      type="password"
                      autocomplete="new-password"
                      class="col-start-1 @min-[450px]:col-start-auto"
                      :aria-label="`Variable ${index + 1} value`"
                      :placeholder="row.saved ? 'Saved · blank to keep' : 'Value'"
                    >
                    <button
                      type="button"
                      :class="twMerge(iconButton, 'icon-button @max-[450px]:row-span-2 @max-[450px]:col-start-2 @max-[450px]:row-start-1')"
                      :aria-label="`Remove variable ${index + 1}`"
                      @click="draft.env.splice(index, 1)"
                    >
                      <Icon :name="X" :size="15" />
                    </button>
                  </div>
                  <UiButton
                    type="button"
                    size="small"
                    class="justify-self-start"
                    @click="draft.env.push({ key: '', value: '', saved: false })"
                  >
                    <Icon :name="Plus" :size="14" />Add variable
                  </UiButton>
                </fieldset>
              </template>
              <p v-if="endpointChanged" class="text-xs text-warning">
                {{ endpointNotice }}
              </p>
            </template>

            <!-- Sign-in -->
            <template v-else-if="section === 'sign-in'">
              <p v-if="endpointChanged" class="text-xs text-warning">
                {{ endpointNotice }}
              </p>
              <div class="grid grid-cols-[repeat(auto-fit,minmax(min(100%,160px),1fr))] gap-2" role="radiogroup" aria-label="How Cairn signs in">
                <button
                  v-for="choice in signInChoices"
                  :key="choice.value"
                  type="button"
                  role="radio"
                  :aria-checked="draft.auth === choice.value"
                  class="grid content-start gap-1 rounded-xl border px-3.5 py-3 text-left"
                  :class="draft.auth === choice.value ? 'border-[color-mix(in_srgb,var(--color-accent)_60%,var(--color-line))] bg-soft text-accent' : 'border-line bg-surface text-ink hover:bg-hover'"
                  @click="draft.auth = choice.value"
                >
                  <span class="flex items-center gap-1.5 text-[13px] font-semibold"><Icon :name="choice.icon" :size="14" />{{ choice.title }}</span>
                  <span class="text-2xs leading-snug text-muted">{{ choice.detail }}</span>
                </button>
              </div>
              <label v-if="draft.auth === 'bearer'">API token<input
                v-model="draft.token"
                type="password"
                autocomplete="new-password"
                :placeholder="connection.hasToken && !endpointChanged ? 'Saved · leave blank to keep' : 'Paste the token'"
              ></label>
              <template v-if="draft.auth === 'oauth'">
                <div class="flex flex-wrap items-center justify-between gap-3 rounded-[18px] border border-line bg-surface px-5 py-4">
                  <span class="min-w-0">
                    <span class="block text-sm font-semibold">Account</span>
                    <span class="block text-xs text-muted">{{ connection.auth === 'oauth' ? accountState : 'Save, then sign in.' }}</span>
                  </span>
                  <UiButton
                    :variant="connection.state === 'connected' ? 'default' : 'primary'"
                    size="small"
                    :disabled="!!busy || dirty || connection.auth !== 'oauth' || oauthSettingsRequired(connection)"
                    :title="dirty ? 'Save your changes first' : undefined"
                    @click="act('connect')"
                  >
                    <Icon :name="LogIn" :size="14" />{{ connection.state === 'connected' ? 'Reconnect' : 'Sign in' }}
                  </UiButton>
                  <p v-if="fix === 'oauth-settings'" class="w-full text-xs text-warning">
                    {{ connection.error }}
                  </p>
                  <p v-else-if="connection.auth === 'oauth' && !connection.clientId && connection.state !== 'connected'" class="flex w-full items-center gap-1 text-xs text-muted">
                    <button type="button" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="oauthSettingsOpen = true">
                      OAuth settings
                    </button>
                    <UiHelp about="OAuth settings" text="If the provider stops sign-in, enter its registered client ID in OAuth settings." />
                  </p>
                </div>
                <details
                  class="rounded-xl border border-line px-4 py-3"
                  :open="oauthSettingsOpen || !!draft.clientId || !!draft.scopes"
                  @toggle="oauthSettingsOpen = ($event.target as HTMLDetailsElement).open"
                >
                  <summary class="cursor-pointer text-[13px] font-semibold text-muted">
                    OAuth client and scopes <span class="font-normal text-muted">· {{ slackEndpoint ? 'Slack Client ID and scopes required' : 'automatic when supported' }}</span>
                  </summary>
                  <div class="mt-3 grid gap-4">
                    <div class="relative">
                      <label>Client ID<input v-model="draft.clientId" :placeholder="slackEndpoint ? 'Registered Slack app Client ID' : 'Automatic when supported'"></label>
                      <p v-if="slackEndpoint" class="mt-1 text-xs text-muted">
                        Use a Slack app with MCP and PKCE enabled.
                      </p>
                      <UiHelp
                        v-else
                        about="Client ID"
                        text="If the provider refuses the automatic client, enter the client ID it issued."
                        corner
                      />
                    </div>
                    <label>Client secret<input
                      v-model="draft.clientSecret"
                      type="password"
                      autocomplete="new-password"
                      :placeholder="connection.hasClientSecret && !endpointChanged ? 'Saved · leave blank to keep' : 'Only if your provider requires it'"
                    ></label>
                    <label>Scopes<input v-model="draft.scopes" placeholder="Space-separated scopes approved for your app"></label>
                    <label v-if="callbackUrl">Callback URL
                      <span class="copy-field flex items-center rounded-lg border border-line pr-1.25"><input readonly :value="callbackUrl"><button
                        type="button"
                        :class="twMerge(iconButton, 'icon-button')"
                        aria-label="Copy callback URL"
                        @click="copy(callbackUrl, 'Callback URL')"
                      ><Icon :name="Copy" :size="15" /></button></span>
                    </label>
                  </div>
                </details>
              </template>
              <div class="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-dashed border-line px-5 py-4 text-xs text-muted">
                <span class="flex items-center gap-1">Saved credentials<UiHelp about="Saved credentials" text="Saved tokens and secrets stay encrypted on this installation." /></span>
                <UiButton size="small" :disabled="!!busy" @click="openRemoval('credentials')">
                  <Icon :name="KeyRound" :size="14" />Remove credentials
                </UiButton>
              </div>
            </template>

            <!-- Tools -->
            <template v-else-if="section === 'tools'">
              <div class="grid grid-cols-[repeat(auto-fit,minmax(min(100%,200px),1fr))] gap-2.5" role="radiogroup" aria-label="Tool access">
                <button
                  v-for="choice in [{ all: true, title: 'All tools, including new ones', detail: 'New tools are on.' }, { all: false, title: 'Only the tools I pick', detail: 'New tools are off.' }]"
                  :key="String(choice.all)"
                  type="button"
                  role="radio"
                  :aria-checked="(draft.enabledTools === null) === choice.all"
                  class="flex gap-3 rounded-xl border px-4 py-3.5 text-left"
                  :class="(draft.enabledTools === null) === choice.all ? 'border-[color-mix(in_srgb,var(--color-accent)_60%,var(--color-line))] bg-soft' : 'border-line bg-surface hover:bg-hover'"
                  @click="setPolicy(choice.all)"
                >
                  <span class="mt-0.5 size-4 shrink-0 rounded-full border-[1.5px] border-control" :class="(draft.enabledTools === null) === choice.all ? 'border-[5px]! border-accent!' : ''" />
                  <span><span class="block text-[13px] font-semibold">{{ choice.title }}</span><span class="mt-0.5 block text-2xs leading-snug text-muted">{{ choice.detail }}</span></span>
                </button>
              </div>

              <p
                v-if="draft.enabledTools !== null && (overPicked || connection.tools.length > MAX_PICKED_TOOLS)"
                class="rounded-xl px-4 py-3 text-xs leading-relaxed"
                :class="overPicked ? 'bg-coral-soft text-danger' : 'bg-soft text-accent'"
                role="status"
              >
                {{ draft.enabledTools.length }} of at most {{ MAX_PICKED_TOOLS }} tools picked.
              </p>
              <p v-if="!canToggleTools" class="text-xs text-muted">
                Choose « Only the tools I pick » to select up to {{ MAX_PICKED_TOOLS }} tools.
              </p>
              <div v-if="connection.tools.length" class="flex flex-wrap items-center gap-2">
                <label class="search-field flex h-9 min-w-50 flex-1 flex-row items-center gap-2 rounded-lg border border-line bg-raised px-3 text-subtle">
                  <Icon :name="Search" :size="15" /><input
                    v-model="toolQuery"
                    class="min-w-0 flex-1 bg-transparent text-sm text-ink outline-none"
                    aria-label="Search tools"
                    :placeholder="`Search ${connection.tools.length} tools`"
                  >
                </label>
                <UiSegments
                  v-model="toolFilter"
                  label="Show tools"
                  :options="[{ value: 'all', label: 'All' }, { value: 'on', label: 'Enabled', count: enabledCount }, { value: 'off', label: 'Off', count: connection.tools.length - enabledCount }]"
                  compact
                />
                <select
                  v-if="annotated || effectFilter !== 'any'"
                  v-model="effectFilter"
                  aria-label="Effect"
                  class="h-9 w-auto py-0!"
                >
                  <option value="any">
                    Any effect
                  </option>
                  <option value="read">
                    Read-only
                  </option>
                  <option value="write">
                    Writes
                  </option>
                  <option value="destructive">
                    Destructive
                  </option>
                </select>
              </div>

              <div v-if="!connection.tools.length" class="grid justify-items-start gap-3 rounded-xl border border-dashed border-line p-6 text-sm text-muted">
                No tools yet. Test the connection to discover them.
                <UiButton
                  size="small"
                  :disabled="!!busy || dirty"
                  :title="dirty ? 'Save your changes before testing' : undefined"
                  @click="act('test')"
                >
                  <Icon :name="Activity" :size="14" />Test now
                </UiButton>
              </div>
              <p v-else-if="!shownTools.length" class="text-sm text-muted">
                No matching tools.
              </p>
              <div v-else class="overflow-hidden rounded-[18px] border border-line bg-surface">
                <component
                  :is="showToolGroups ? 'details' : 'div'"
                  v-for="group in groups"
                  :key="`${group.key}:${group.label}`"
                  :open="showToolGroups ? true : undefined"
                  class="mcp-tool-group border-b border-line last:border-b-0"
                >
                  <summary v-if="showToolGroups" class="flex cursor-pointer list-none items-center gap-3 bg-inset px-4 py-2.5 text-[13px] font-bold [&::-webkit-details-marker]:hidden">
                    <input
                      type="checkbox"
                      :checked="groupState(group.tools.map(tool => tool.name)).checked"
                      :indeterminate="groupState(group.tools.map(tool => tool.name)).indeterminate"
                      :aria-label="group.filtered ? `All matching ${group.label} tools` : `All ${group.label} tools`"
                      :disabled="!canToggleTools"
                      class="size-4"
                      @click.stop
                      @change="setTools(group.tools.map(tool => tool.name), ($event.target as HTMLInputElement).checked)"
                    >
                    {{ group.label }}
                    <span class="text-xs font-medium text-muted">{{ group.tools.filter(tool => toolEnabled(draft, tool.name)).length }} of {{ group.tools.length }}</span>
                    <span v-if="group.filtered" class="text-xs font-medium text-muted">Matching tools</span>
                    <Icon :name="ChevronRight" :size="16" class="ml-auto text-subtle transition-transform [details[open]_&]:rotate-90" />
                  </summary>
                  <label v-for="tool in group.tools" :key="tool.name" class="mcp-tool grid cursor-pointer grid-cols-[16px_minmax(0,1fr)_auto] items-start gap-3.5 border-t border-line px-4 py-3 font-normal text-ink first:border-t-0 hover:bg-hover [summary+&]:border-t">
                    <input
                      type="checkbox"
                      class="mt-0.5 size-4"
                      :checked="toolEnabled(draft, tool.name)"
                      :disabled="!canToggleTools"
                      @change="setTools([tool.name], ($event.target as HTMLInputElement).checked)"
                    >
                    <span class="min-w-0">
                      <span class="flex min-w-0 flex-wrap items-baseline gap-x-2">
                        <strong class="text-[13px]">{{ tool.title || tool.name }}</strong>
                        <code v-if="tool.title" class="truncate text-2xs text-muted">{{ tool.name }}</code>
                      </span>
                      <span class="mt-0.5 block wrap-anywhere text-xs leading-relaxed text-muted">{{ tool.description || 'No description provided.' }}</span>
                    </span>
                    <span v-if="toolEffect(tool)" class="rounded-md px-1.75 py-0.5 text-3xs font-semibold whitespace-nowrap" :class="effectTones[toolEffect(tool)!]">{{ effectLabels[toolEffect(tool)!] }}</span>
                  </label>
                </component>
              </div>
            </template>

            <!-- Agents -->
            <template v-else-if="section === 'agents'">
              <p v-if="!connection.enabled || !draft.enabled" class="rounded-xl bg-hover px-5 py-3.5 text-sm text-muted">
                Turned off: agents keep their selection but cannot call this MCP until it is available again.
              </p>
              <div class="overflow-hidden rounded-[18px] border border-line bg-surface">
                <div v-for="entry in access" :key="entry.agent.id" class="flex min-w-0 items-center gap-3 border-b border-line px-5 py-3.5 last:border-b-0">
                  <AgentAvatar :name="entry.agent.name" :identity="entry.agent.id" :size="32" />
                  <span class="min-w-0 flex-1">
                    <span class="block truncate text-sm font-semibold">{{ entry.agent.name }}</span>
                    <span class="block text-xs text-muted">
                      {{ accessLabel(entry) }}
                    </span>
                  </span>
                  <span v-if="entry.fixed" class="rounded-full bg-hover px-2.5 py-1 text-2xs font-semibold text-muted">Always</span>
                  <RouterLink
                    v-else
                    :to="{ path: `/agents/${entry.agent.id}`, query: { section: 'mcps' } }"
                    :aria-label="`Edit access for ${entry.agent.name}`"
                    class="inline-flex min-h-9 shrink-0 items-center gap-1 text-xs font-semibold text-accent hover:underline phone:min-h-11"
                  >
                    Edit access<Icon :name="ChevronRight" :size="14" />
                  </RouterLink>
                </div>
                <p v-if="!access.length" class="px-5 py-4 text-sm text-muted">
                  {{ accessKnown ? 'No agent can use this MCP yet.' : 'The agents are not known yet.' }}
                </p>
              </div>
              <p class="flex items-start gap-2 text-xs leading-relaxed text-muted">
                Access is set on each agent’s page.
                <RouterLink to="/agents" class="shrink-0 font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5">
                  Agents
                </RouterLink>
              </p>
            </template>

            <!-- Network -->
            <template v-else-if="section === 'network'">
              <div class="flex items-center justify-between gap-4 rounded-[18px] border border-line bg-surface px-5 py-4">
                <span class="min-w-0">
                  <span class="flex items-center gap-2 text-sm font-semibold"><Icon :name="Shield" :size="15" />Allow private network<UiHelp about="Allow private network" text="Lets this server and its OAuth provider use plain HTTP or internal addresses. Use only for trusted self-hosted services." /></span>
                  <span class="mt-1 block text-xs leading-relaxed text-muted">Only for servers you trust.</span>
                </span>
                <UiSwitch v-model="draft.allowPrivateNetwork" label="Allow private network" />
              </div>
            </template>
          </section>
        </div>
      </fieldset>
    </div>

    <div
      v-if="connection && dirty"
      ref="saveBar"
      class="sticky bottom-0 z-10 -mx-2 mt-4 flex flex-wrap items-center gap-3 rounded-t-xl border border-b-0 border-line bg-raised px-5 py-3.5 shadow-lift phone:-mx-1 phone:px-4 phone:pb-[max(14px,env(safe-area-inset-bottom))]"
      role="region"
      aria-label="Unsaved changes"
    >
      <p class="flex min-w-0 flex-1 items-center gap-2 text-sm">
        <span class="size-2 rounded-full bg-warning" />{{ changed.length }} unsaved {{ changed.length === 1 ? 'change' : 'changes' }}
      </p>
      <div class="flex shrink-0 gap-2 phone:w-full phone:justify-end">
        <UiButton :disabled="!!busy" @click="discard">
          Discard
        </UiButton>
        <UiButton variant="primary" :disabled="!!busy || !draft.name.trim()" @click="save">
          <Icon
            v-if="busy === 'save'"
            :name="LoaderCircle"
            :size="15"
            class="animate-spin motion-reduce:animate-none"
          />Save
        </UiButton>
      </div>
    </div>

    <Modal v-if="removing && connection" :title="removing === 'delete' ? `Delete ${connection.name}?` : 'Remove credentials?'" @close="!busy && (removing = null, removalError = '')">
      <div class="grid gap-4 px-6.5 py-6 phone:p-5">
        <UiAlert v-if="removalError" class="my-0">
          {{ removalError }}
        </UiAlert>
        <p class="text-sm leading-relaxed">
          {{ removing === 'delete' ? 'Agents lose access to this MCP and their selections of it are removed.' : 'Saved tokens and environment secrets are deleted. The connection settings stay.' }}
          {{ connection.transport === 'http' ? 'Active runs lose access to this remote server immediately.' : 'Commands already running keep their environment until the run ends.' }}
        </p>
      </div>
      <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
        <UiButton :disabled="!!busy" @click="removing = null; removalError = ''">
          Cancel
        </UiButton>
        <UiButton variant="danger" :disabled="!!busy" @click="confirmRemoval">
          <Icon :name="removing === 'delete' ? Trash2 : KeyRound" :size="15" />{{ removing === 'delete' ? 'Delete MCP' : 'Remove credentials' }}
        </UiButton>
      </footer>
    </Modal>
    <Modal v-if="pendingLeave" title="Discard unsaved changes?" @close="answerLeave(false)">
      <div class="px-6.5 py-6 phone:p-5">
        <p class="text-sm">
          {{ changed.length }} unsaved {{ changed.length === 1 ? 'change' : 'changes' }} to this MCP will be lost.
        </p>
      </div>
      <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
        <UiButton @click="answerLeave(false)">
          Keep editing
        </UiButton>
        <UiButton variant="danger" @click="answerLeave(true)">
          Discard changes
        </UiButton>
      </footer>
    </Modal>
  </div>
</template>
