<script setup lang="ts">
import type { ProbeMcpOutput } from '../../../../packages/contracts/generated/typescript/ProbeMcpOutput'
import type { McpInput, McpView } from '../../../../packages/contracts/mcp'
import type { PendingMcpCreate } from '../mcp-actions'
import type { McpDraft, McpVariable } from '../mcp-input'
import { twMerge } from 'tailwind-merge'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  reactive,
  ref,
  watch,
} from 'vue'
import { useRouter } from 'vue-router'
import { createMcp } from '../../../../packages/contracts/generated/createMcp'
import { probeMcp } from '../../../../packages/contracts/generated/probeMcp'
import {
  api,
  ApiError,
  captureMcpRemovals,
  notify,
  refreshMcps,
  rememberMcpView,
  state,
} from '../api'
import {
  Braces,
  Check,
  Copy,
  Globe,
  KeyRound,
  LoaderCircle,
  LogIn,
  Plus,
  Shield,
  Terminal,
  TriangleAlert,
  X,
} from '../icons'
import {
  captureMcpScope,
  mcpCallbackUrl,
  mcpCreateCheckKey,
  mcpCreateNeedsCheck,
  MissingRevisionTest,
  pendingMcpCreates,
  setMcpCreateNeedsCheck,
  signIn,
  testConnection,
  useCurrentMcpPage,
} from '../mcp-actions'
import {
  commandLookupEnvironment,
  commandLookupVariable,
  commandProgram,
  editedMcpName,
  hasDuplicateEnvironment,
  hasEndpointPlaceholders,
  limitMcpName,
  looksPrivate,
  parseMcpInput,
  scopeWords,
} from '../mcp-input'
import { isSlackMcpEndpoint } from '../mcp-tools'
import { iconButton } from '../ui'
import Icon from './Icon.vue'
import McpMark from './McpMark.vue'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiSwitch from './UiSwitch.vue'

type Auth = McpInput['auth']

const emit = defineEmits<{ close: [] }>()
const router = useRouter()
const stillOnAddPage = useCurrentMcpPage()

const callbackUrl = computed(() => mcpCallbackUrl())

const text = ref('')
const parsed = computed(() => parseMcpInput(text.value))
const single = computed(() => parsed.value.kind === 'url' || parsed.value.kind === 'command' ? parsed.value.draft : null)
const slackEndpoint = computed(() => isSlackMcpEndpoint(single.value?.url ?? ''))
const unresolvedSingle = computed(() => single.value !== null && hasEndpointPlaceholders(single.value))

const name = ref('')
const nameEdited = ref(false)
const auth = ref<Auth>('none')
const authChosen = ref(false)
const token = ref('')
const clientId = ref('')
const clientSecret = ref('')
const scopes = ref('')
const privateUrl = ref('')
const allowPrivate = computed({
  get: () => single.value?.transport === 'http' && single.value.url === privateUrl.value,
  set: allowed => privateUrl.value = allowed && single.value?.transport === 'http' ? single.value.url : '',
})

// Variables of a command: `pasted` rows come from the command line, the others were added here.
type EditableEnvironmentVariable = McpVariable & { pasted: boolean }

const env = ref<EditableEnvironmentVariable[]>([])

const probe = ref<ProbeMcpOutput | null>(null)
// Detection waits at most this long before the person may add with the sign-in they chose.
const SLOW_PROBE_MS = 8000
const slowProbe = ref(false)
let slowTimer: ReturnType<typeof setTimeout> | undefined
// The last answer about private access, kept while a new probe runs so its switch stays visible.
const lastNetworkProbe = ref<ProbeMcpOutput | null>(null)
const probing = ref(false)
let probeTimer: ReturnType<typeof setTimeout> | undefined
let probeSequence = 0

// A pasted configuration: each server keeps its own values and detected sign-in.
const drafts = ref<McpDraft[]>([])
const chosen = ref<string[]>([])
const detected = reactive(new Map<string, ProbeMcpOutput | 'probing' | 'unavailable'>())
const submittedConfigProbes = reactive(new Map<string, ProbeMcpOutput | null>())
const configProbes = new Map<string, number>()
let configSequence = 0
const configProbeQueue: (() => Promise<void>)[] = []
let activeConfigProbes = 0
const slowConfig = ref(false)
let slowConfigTimer: ReturnType<typeof setTimeout> | undefined
const configNetworkProbes = reactive(new Map<string, ProbeMcpOutput>())
const configClientIds = reactive(new Map<string, string>())
const configAnonymous = reactive(new Set<string>())
// Private network access each pasted server was explicitly granted, by key.
const privateAllowed = reactive(new Map<string, boolean>())
const createCheckKey = mcpCreateCheckKey()
const sameCreateScope = captureMcpScope()

const unconfirmedCreations = reactive(pendingMcpCreates(createCheckKey))
const reopenedCreations = new Set(unconfirmedCreations.keys())
const recoverable = computed(() => [...unconfirmedCreations.values()]
  .filter(entry => entry.rejected || reopenedCreations.has(entry.input.creationId)))
const creationIds = reactive(new Map<string, string>())
const plannedStanzas = reactive(new Set<string>())
const acknowledgedStanzas = reactive(new Map<string, { id: string, endpoint: string }>())
const sentCreationIds = reactive(new Set(unconfirmedCreations.keys()))
const interruptedSingles = reactive(new Set<string>())
const checkPreviousSingle = computed(() => single.value !== null
  && (interruptedSingles.has(creationKey(single.value)) || hasUnconfirmedAlias(single.value)))

const busy = ref('')
const error = ref('')
const recoveringCreation = mcpCreateNeedsCheck(createCheckKey)
const needsListCheck = ref(recoveringCreation)
const confirmAfterCheck = ref(recoveringCreation && !unconfirmedCreations.size)

async function checkMcpList() {
  busy.value = 'Checking the MCP list…'
  error.value = ''
  try {
    await refreshMcps()
    if (sameCreateScope()) {
      needsListCheck.value = false
    }
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    busy.value = ''
  }
}

function confirmListChecked() {
  confirmAfterCheck.value = false
  setMcpCreateNeedsCheck(createCheckKey, false)
}

onMounted(() => {
  if (needsListCheck.value)
    void checkMcpList()
})

function sameEndpoint(server: McpDraft, item: McpView) {
  return endpointKey(server) === endpointKey(item)
}

function existing(server: McpDraft): McpView | undefined {
  return state.mcps.find(item => sameEndpoint(server, item))
}

function endpointKey(server: Pick<McpDraft, 'transport' | 'url' | 'command' | 'args'>) {
  return JSON.stringify(server.transport === 'http' ? ['http', server.url] : ['stdio', server.command, ...server.args])
}

function creationKey(server: McpDraft) {
  return JSON.stringify([server.key, endpointKey(server)])
}

function pendingRequest(server: McpDraft) {
  const id = creationIds.get(creationKey(server))
  return id ? unconfirmedCreations.get(id) : undefined
}

function hasUnconfirmedAlias(server: McpDraft) {
  const ownId = creationIds.get(creationKey(server))
  const endpoint = endpointKey(server)
  return [...unconfirmedCreations].some(([id, entry]) => id !== ownId && entry.endpoint === endpoint)
}

function canImport(server: McpDraft) {
  return !alreadyAdded(server) && !hasUnconfirmedAlias(server) && !unsupported(server)
}

function alreadyAdded(server: McpDraft) {
  const key = creationKey(server)
  if (acknowledgedStanzas.has(key))
    return true
  const creationId = creationIds.get(key)
  if (creationId && sentCreationIds.has(creationId))
    return false

  const acknowledged = [...acknowledgedStanzas.values()]
  if (state.mcps.some(item => sameEndpoint(server, item) && !acknowledged.some(added => added.id === item.id)))
    return true
  return !plannedStanzas.has(key) && acknowledged.some(added => added.endpoint === endpointKey(server))
}

function existingDuplicate(server: McpDraft) {
  return creationIds.has(creationKey(server)) ? undefined : existing(server)
}

async function inspect(url: string, allowPrivateNetwork: boolean) {
  if (!sameCreateScope())
    throw new DOMException('Installation changed.', 'AbortError')
  return probeMcp(api, { url, allowPrivateNetwork })
}

function scheduleProbe() {
  clearTimeout(probeTimer)
  probe.value = null
  const server = single.value
  const sequence = ++probeSequence
  if (!server || server.transport !== 'http' || unresolvedSingle.value) {
    probing.value = false
    return
  }

  probing.value = true
  slowProbe.value = false
  clearTimeout(slowTimer)
  slowTimer = setTimeout(() => slowProbe.value = true, SLOW_PROBE_MS)
  probeTimer = setTimeout(async () => {
    try {
      const result = await inspect(server.url, allowPrivate.value)
      // An uncertain create must be retried with the fields already submitted.
      const id = creationIds.get(creationKey(server))
      if (sequence !== probeSequence || !sameCreateScope() || (id && unconfirmedCreations.has(id)))
        return
      probe.value = result
      lastNetworkProbe.value = result
      const detected = detectedAuth(result)
      if (detected && !authChosen.value)
        auth.value = detected
      if (result.name && !nameEdited.value)
        name.value = limitMcpName(result.name)
    }
    catch {
      // Detection is a convenience: the person can still choose and save.
    }
    finally {
      if (sequence === probeSequence)
        probing.value = false
    }
  }, 450)
}

watch(() => parsed.value.kind, (kind) => {
  if (kind !== 'empty')
    return
  name.value = ''
  nameEdited.value = false
  env.value = env.value.filter(variable => !variable.pasted)
})

// A token or OAuth client belongs to the exact URL for which it was entered.
watch(() => single.value?.transport === 'http' ? single.value.url : '', () => {
  auth.value = 'none'
  authChosen.value = false
  token.value = ''
  clientId.value = ''
  clientSecret.value = ''
  scopes.value = ''
})

let previousCommand: McpDraft | undefined
watch([() => JSON.stringify(single.value), () => parsed.value.kind], ([, kind], [previous]) => {
  const server = single.value
  const previousServer = JSON.parse(previous) as McpDraft | null
  if (previousServer) {
    const previousKey = creationKey(previousServer)
    const previousId = creationIds.get(previousKey)
    if (previousId && sentCreationIds.has(previousId) && (!server || previousKey !== creationKey(server)))
      interruptedSingles.add(previousKey)
  }

  lastNetworkProbe.value = null
  if (!server) {
    if (kind !== 'invalid')
      previousCommand = undefined
    // Nothing to probe any more: an earlier URL must not be probed after all.
    allowPrivate.value = false
    scheduleProbe()
    return
  }

  if (!nameEdited.value)
    name.value = server.name
  if (server.transport === 'stdio') {
    // Keep typed replacements for the same program and keep hand-added rows.
    const manual = env.value.filter(variable => !variable.pasted)
    const manualByKey = new Map(manual.map(variable => [variable.key.trim(), variable]))
    const typed = new Map(env.value.filter(variable => variable.pasted).map(variable => [variable.key.trim(), variable]))
    const lastValid = previousCommand
    const sameProgram = lastValid && commandProgram(lastValid) === commandProgram(server)
    const previousVariables = sameProgram
      ? lastValid.env.filter(({ key }) => lastValid.environmentPlaceholders?.[key] === server.environmentPlaceholders?.[key])
      : []
    const pastedValues = new Map(previousVariables.map(variable => [variable.key, variable]))
    const borrowed = new Set<McpVariable>()
    const merged = [
      ...server.env.map((variable) => {
        const previousValue = pastedValues.get(variable.key)
        const manualValue = manualByKey.get(variable.key)
        if (variable.missing && manualValue) {
          borrowed.add(manualValue)
          return { ...manualValue, key: variable.key }
        }

        const keep = (previousValue?.value === variable.value && previousValue.missing === variable.missing)
        const value = keep ? typed.get(variable.key)?.value ?? variable.value : variable.value
        return { ...variable, value, pasted: true }
      }),
      ...manual.filter(variable => !borrowed.has(variable)),
    ]
    // Reconciliation can restore a removed lookup row even when the pasted assignment is unchanged.
    env.value = sameProgram && commandLookupEnvironment(env.value) !== commandLookupEnvironment(merged)
      ? resetPastedEnvironment(merged, server.env)
      : merged
    previousCommand = server
  }
  else {
    previousCommand = undefined
  }

  if (!allowPrivate.value)
    privateUrl.value = ''
  scheduleProbe()
})

watch(allowPrivate, () => {
  if (single.value?.transport === 'http')
    scheduleProbe()
})

watch(() => parsed.value.kind === 'config' ? JSON.stringify(parsed.value.drafts) : '', (key) => {
  // A new parse or leaving config mode invalidates every probe still running for the previous one.
  configProbes.clear()
  configProbeQueue.length = 0
  detected.clear()
  privateAllowed.clear()
  configClientIds.clear()
  configAnonymous.clear()
  configNetworkProbes.clear()
  if (!key || parsed.value.kind !== 'config') {
    drafts.value = []
    chosen.value = []
    return
  }

  drafts.value = parsed.value.drafts.map(server => ({ ...server, env: server.env.map(variable => ({ ...variable })) }))
  chosen.value = drafts.value.filter(canImport).map(server => server.key)
  for (const server of drafts.value.filter(item => item.transport === 'http'))
    detectConfig(server)
})

function runQueuedConfigProbe() {
  // Keep the remaining relay slots available for saves and unrelated installation traffic.
  if (activeConfigProbes >= 4)
    return
  const next = configProbeQueue.shift()
  if (!next)
    return
  activeConfigProbes++
  void next().finally(() => {
    activeConfigProbes--
    runQueuedConfigProbe()
  })
}

/** Probes a pasted server, without private network access until the person grants it. */
function detectConfig(server: McpDraft) {
  // Probes never send credentials: a server with a token is still checked for private access.
  if (!canImport(server) || submittedConfigProbes.has(creationKey(server)))
    return
  detected.set(server.key, 'probing')
  // The 8 s window counts from the latest probe, e.g. one started by allowing private access.
  slowConfig.value = false
  clearTimeout(slowConfigTimer)
  slowConfigTimer = setTimeout(() => slowConfig.value = true, SLOW_PROBE_MS)
  // Only the latest probe of a server counts, e.g. after private access was allowed.
  const sequence = ++configSequence
  configProbes.set(server.key, sequence)
  const allowed = privateAllowed.get(server.key) === true
  const latest = () => sameCreateScope() && configProbes.get(server.key) === sequence
    && !submittedConfigProbes.has(creationKey(server))
  configProbeQueue.push(async () => {
    if (!latest())
      return
    try {
      const result = await inspect(server.url, allowed)
      if (latest()) {
        detected.set(server.key, result)
        // Kept while the server is probed again, so its private-network switch stays in place.
        configNetworkProbes.set(server.key, result)
      }
    }
    catch {
      if (latest())
        detected.set(server.key, 'unavailable')
    }
  })
  runQueuedConfigProbe()
}

/** Servers that need changes in the pasted configuration before they can be added. */
function unsupported(server: McpDraft) {
  return server.invalidUrl || server.invalidArguments || server.invalidEnvironment || server.invalidHeaders || server.unsupportedHeaders.length > 0 || server.legacySse || hasEndpointPlaceholders(server) || hasDuplicateEnvironment(server.env)
}

/** Finished probe answer for a pasted server, if any. */
function probeOf(server: McpDraft): ProbeMcpOutput | null {
  const key = creationKey(server)
  if (submittedConfigProbes.has(key))
    return submittedConfigProbes.get(key) ?? null
  const detection = detected.get(server.key)
  return typeof detection === 'object' ? detection : null
}

function detectedAuth(result: ProbeMcpOutput | null) {
  // A known sign-in requirement survives failures in the anonymous MCP check.
  if (result && !result.skipped && (result.auth !== 'none' || (result.reachable && !result.error)))
    return result.auth
}

function configProbeFailed(server: McpDraft) {
  if (detected.get(server.key) === 'unavailable')
    return true
  const result = probeOf(server)
  if ((server.token || server.tokenMissing || usesAnonymousImport(server)) && privateOAuthOnly(result))
    return false
  return result !== null && !result.skipped && (!result.reachable || !!result.error)
}

function privateOAuthOnly(result: ProbeMcpOutput | null) {
  return result?.endpointPrivateNetwork === false
    && result.error === 'Private network access is disabled for this connection.'
}

function configProbingFor(server: McpDraft) {
  return !submittedConfigProbes.has(creationKey(server)) && detected.get(server.key) === 'probing'
}

/** A token is needed: the configuration left a placeholder, or the server asks for one. */
function needsToken(server: McpDraft) {
  const detection = probeOf(server)
  return server.tokenMissing || detectedAuth(detection) === 'bearer'
}

function probeNeedsPrivate(result: ProbeMcpOutput | null | undefined, mayUseOAuth: boolean) {
  if (!result?.privateNetwork)
    return false
  return mayUseOAuth || (result.endpointPrivateNetwork ?? result.toolCount == null)
}

function configNetworkProbe(server: McpDraft) {
  return submittedConfigProbes.has(creationKey(server))
    ? probeOf(server)
    : probeOf(server) ?? configNetworkProbes.get(server.key)
}

function offersAnonymousImport(server: McpDraft) {
  const result = configNetworkProbe(server)
  if (!result || result.toolCount == null || server.token || server.tokenMissing)
    return false

  const auth = detectedAuth(result)
  const privateOAuth = result.privateNetwork && result.endpointPrivateNetwork === false
  return auth !== 'bearer' && (auth === 'oauth' || privateOAuth || result.registrationPrivateNetwork === true)
}

function usesAnonymousImport(server: McpDraft) {
  return configAnonymous.has(server.key) && offersAnonymousImport(server)
}

function needsPrivate(server: McpDraft) {
  const result = configNetworkProbe(server)
  const found = detectedAuth(result ?? null)
  const mayUseOAuth = !server.token && !server.tokenMissing && found !== 'bearer' && !usesAnonymousImport(server)
  return server.transport === 'http' && (looksPrivate(server.url)
    || probeNeedsPrivate(result, mayUseOAuth)
    || (mayUseOAuth && result?.registrationPrivateNetwork === true && !configClientIds.get(server.key)?.trim())
    || privateAllowed.get(server.key) === true)
}

function requiresPrivateForImport(server: McpDraft) {
  return needsPrivate(server) && !privateAllowed.get(server.key)
}

function allowPrivateFor(server: McpDraft, allowed: boolean) {
  privateAllowed.set(server.key, allowed)
  detectConfig(server)
}

onBeforeUnmount(() => {
  clearTimeout(probeTimer)
  clearTimeout(slowTimer)
  clearTimeout(slowConfigTimer)
  configProbeQueue.length = 0
  configProbes.clear()
})

const mayUseOAuth = computed(() => !authChosen.value || auth.value === 'oauth')
const privateRegistration = computed(() => auth.value === 'oauth' && !clientId.value.trim()
  && (probe.value ?? lastNetworkProbe.value)?.registrationPrivateNetwork === true)
const privateAddress = computed(() => {
  const server = single.value
  if (server?.transport !== 'http')
    return false
  return looksPrivate(server.url) || allowPrivate.value || privateRegistration.value
    || probeNeedsPrivate(probe.value ?? lastNetworkProbe.value, mayUseOAuth.value)
})
const host = computed(() => {
  try {
    return single.value ? new URL(single.value.url).host : ''
  }
  catch {
    return ''
  }
})

const detection = computed(() => {
  const server = single.value
  if (!server)
    return null
  if (server.transport === 'stdio') {
    return {
      icon: Terminal,
      title: 'Command',
      detail: 'runs in the agent VM',
      tone: 'text-muted',
    }
  }

  if (probing.value) {
    return {
      icon: LoaderCircle,
      title: 'Remote server',
      detail: slowProbe.value ? `${host.value} is slow to answer · you can add it with the sign-in you choose` : `checking ${host.value}…`,
      tone: 'text-muted',
      spin: true,
    }
  }

  const result = probe.value
  if (!result) {
    return {
      icon: Globe,
      title: 'Remote server',
      detail: host.value,
      tone: 'text-muted',
    }
  }

  if (result.skipped) {
    return {
      icon: Globe,
      title: 'Remote server',
      detail: 'Test after adding this URL',
      tone: 'text-muted',
    }
  }

  if (!mayUseOAuth.value && privateOAuthOnly(result)) {
    return {
      icon: Globe,
      title: 'Remote server',
      detail: 'OAuth sign-in needs private network access',
      tone: 'text-muted',
    }
  }

  if (!result.reachable || result.error) {
    return {
      icon: TriangleAlert,
      title: 'Remote server',
      detail: result.error || `${host.value} did not answer`,
      tone: 'text-warning',
    }
  }

  const asks = result.auth === 'oauth' ? 'asks for OAuth sign-in' : result.auth === 'bearer' ? 'asks for a token' : 'no sign-in asked'
  const tools = result.toolCount === null ? '' : ` · ${result.toolCount} ${result.toolCount === 1 ? 'tool' : 'tools'}`
  return {
    icon: Check,
    title: 'Remote server',
    detail: `${host.value} answered · ${asks}${tools}`,
    tone: 'text-success',
  }
})

const choices = computed(() => [
  {
    value: 'oauth' as const,
    icon: LogIn,
    title: 'Sign in',
    detail: `Approve access on ${name.value || 'the provider'}. Tokens refresh on their own.`,
  },
  {
    value: 'bearer' as const,
    icon: KeyRound,
    title: 'API token',
    detail: 'Paste a token the server gave you.',
  },
  {
    value: 'none' as const,
    icon: Globe,
    title: 'No sign-in',
    detail: 'Public or private-network servers.',
  },
])

const requiredVariableKeys = computed(() => new Set(Object.keys(single.value?.environmentPlaceholders ?? {})))
const requiredRows = computed(() => {
  const keys = new Set(requiredVariableKeys.value)
  return new Set(env.value.flatMap((row, index) => keys.delete(row.key.trim()) ? [index] : []))
})
const missingSingle = computed(() => {
  const entered = new Set(env.value.filter(variable => variable.value).map(variable => variable.key.trim()))
  const required = [...requiredVariableKeys.value].filter(key => !entered.has(key)).length
  const rest = env.value.filter((variable) => {
    const key = variable.key.trim()
    return key && variable.missing && !variable.value && !requiredVariableKeys.value.has(key)
  }).length
  return required + rest
})
const duplicateSingle = computed(() => hasDuplicateEnvironment(env.value))

function resetPastedEnvironment(rows: EditableEnvironmentVariable[], sourceRows: McpVariable[], keep?: EditableEnvironmentVariable) {
  const raw = new Map(sourceRows.map(row => [row.key, row]))
  return rows.map((row) => {
    if (row === keep || !row.pasted)
      return row
    const source = raw.get(row.key.trim())
    return { ...row, value: source?.value ?? '', missing: source?.missing ?? (row.missing || !!row.value) }
  })
}

// Required values can be entered in either order. The first entry lasts until the field loses focus.
const initialEnvironmentEdits = new WeakSet<EventTarget>()

function beginEnvironmentEdit(event: FocusEvent, initial: boolean) {
  if (event.target && initial)
    initialEnvironmentEdits.add(event.target)
}

function endEnvironmentEdit(event: FocusEvent) {
  if (event.target)
    initialEnvironmentEdits.delete(event.target)
}

function editCommandEnvironment(index: number, patch?: Partial<McpVariable>, initial = false) {
  const previous = env.value[index]
  if (!previous)
    return
  const replacement = patch ? { ...previous, ...patch } : undefined
  const rows = [...env.value]
  rows.splice(index, 1, ...(replacement ? [replacement] : []))

  const changed = !replacement || replacement.key.trim() !== previous.key.trim() || replacement.value !== previous.value
  const lookup = commandLookupVariable(previous.key) || commandLookupVariable(replacement?.key ?? '')
  if (!changed || !lookup || initial) {
    env.value = rows
    return
  }

  env.value = resetPastedEnvironment(rows, single.value?.env ?? [], replacement)
}

function editImportedEnvironment(server: McpDraft, variable: McpVariable, input: HTMLInputElement) {
  if (server.transport === 'stdio' && !initialEnvironmentEdits.has(input) && variable.value !== input.value && commandLookupVariable(variable.key)) {
    for (const row of server.env) {
      if (row !== variable && row.missing)
        row.value = ''
    }
  }

  variable.value = input.value
}

const selectedDrafts = computed(() => drafts.value.filter(server => chosen.value.includes(server.key) && canImport(server)))
const testsCommands = computed(() => single.value?.transport === 'stdio' || selectedDrafts.value.some(server => server.transport === 'stdio'))

function configMissing(server: McpDraft) {
  return server.env.filter(variable => variable.missing && !variable.value).length
    + (needsToken(server) && !server.token ? 1 : 0)
}

const missingConfig = computed(() => selectedDrafts.value.reduce((count, server) => count + configMissing(server), 0))
// The detected sign-in decides what is saved for each server: wait for it.
const probingConfig = computed(() => selectedDrafts.value.some(configProbingFor))
const privateConfig = computed(() => selectedDrafts.value.filter(requiresPrivateForImport).length)

const blocked = computed(() => {
  if (needsListCheck.value || confirmAfterCheck.value || checkPreviousSingle.value)
    return true
  if (single.value && pendingRequest(single.value))
    return false
  const kind = parsed.value.kind
  if (kind === 'config')
    return selectedDrafts.value.length === 0 || missingConfig.value > 0 || privateConfig.value > 0 || (probingConfig.value && !slowConfig.value) || selectedDrafts.value.some(server => !server.name.trim())
  if (kind !== 'url' && kind !== 'command')
    return true
  if (unresolvedSingle.value)
    return true
  if (!name.value.trim())
    return true
  if (kind === 'url' && auth.value === 'bearer' && !token.value)
    return true
  if (kind === 'url' && privateAddress.value && !allowPrivate.value)
    return true
  // The detected sign-in decides what is saved: wait for it.
  if (kind === 'url' && probing.value && !slowProbe.value)
    return true
  return kind === 'command' && (missingSingle.value > 0 || duplicateSingle.value)
})

const submitLabel = computed(() => {
  if (parsed.value.kind === 'config')
    return selectedDrafts.value.length > 1 ? `Add ${selectedDrafts.value.length} MCPs` : 'Add MCP'
  const selectedAuth = (single.value && pendingRequest(single.value)?.input.auth) || auth.value
  return parsed.value.kind === 'url' && selectedAuth === 'oauth' ? 'Add and sign in' : 'Add and test'
})

const footerHint = computed(() => {
  if (needsListCheck.value)
    return 'Check the MCP list before adding another connection. An earlier request may have been saved.'
  if (confirmAfterCheck.value)
    return 'An earlier request may still be pending. Review the MCP list before trying again.'
  if (checkPreviousSingle.value)
    return 'The previous request may have saved this connection. Close the form and check the MCP list.'
  if ((single.value && pendingRequest(single.value)) || selectedDrafts.value.some(pendingRequest))
    return 'Retries use the settings from the first request. Edit the connection after it is saved.'
  const kind = parsed.value.kind
  if (kind === 'config') {
    if (!selectedDrafts.value.length)
      return 'Select a server that is ready to import.'
    if (missingConfig.value)
      return `Fill in ${missingConfig.value} ${missingConfig.value === 1 ? 'value' : 'values'} to continue.`
    if (privateConfig.value)
      return 'Allow private network access for the servers that need it, or leave them out.'
    if (probingConfig.value)
      return slowConfig.value ? 'Some servers are slow to answer: they are added without a detected sign-in.' : 'Checking how each server signs in…'
    return 'Each server is tested right after it is added.'
  }

  if (unresolvedSingle.value)
    return 'Replace the placeholders in the URL or command.'
  if (kind === 'url' && auth.value === 'oauth')
    return `${name.value || 'The provider'} opens to approve access, then you come back here.`
  if (kind === 'command' && duplicateSingle.value)
    return 'Use a unique name for each environment variable.'
  if (kind === 'command')
    return ''
  if (kind === 'url')
    return 'Cairn tests the connection right after adding it.'
  return 'Agents with access to all MCPs can use new connections.'
})

function chooseAuth(value: Auth) {
  auth.value = value
  authChosen.value = true
}

function input(server: McpDraft, fields: Partial<McpInput>): McpInput & { creationId: string } {
  const variables = server.env.filter(variable => variable.key.trim())
  const key = creationKey(server)
  const creationId = creationIds.get(key) ?? crypto.randomUUID()
  creationIds.set(key, creationId)
  return {
    name: limitMcpName(server.name.trim()),
    transport: server.transport,
    url: server.url,
    command: server.command,
    args: server.args,
    auth: 'none',
    clientId: '',
    scopes: '',
    allowPrivateNetwork: server.transport === 'http' && privateAllowed.get(server.key) === true,
    enabled: true,
    enabledTools: null,
    removeEnv: [],
    ...(variables.length ? { env: Object.fromEntries(variables.map(variable => [variable.key.trim(), variable.value])) } : {}),
    ...fields,
    creationId,
  }
}

async function createConnection(endpoint: string, input: McpInput & { creationId: string }, retryLegacy = false) {
  if (!sameCreateScope())
    throw new DOMException('Installation changed.', 'AbortError')
  const { creationId } = input
  const wasRemoved = captureMcpRemovals()
  const original = unconfirmedCreations.get(creationId)?.input ?? input
  const { creationId: _legacyOmitted, ...legacyInput } = original

  function resumeDetection() {
    const key = [...creationIds].find(([, id]) => id === creationId)?.[0]
    if (!key || !sameCreateScope())
      return
    submittedConfigProbes.delete(key)
    if (single.value && creationKey(single.value) === key)
      scheduleProbe()
    const server = drafts.value.find(item => item.transport === 'http' && creationKey(item) === key)
    if (server)
      detectConfig(server)
  }

  function acknowledge(created: McpView, guardsRevision: boolean) {
    clearUnconfirmed(creationId)
    if (sameCreateScope()) {
      if (wasRemoved(created.id)) {
        retireCreation(creationId)
        throw new Error('This MCP was deleted after it was added.')
      }

      rememberMcpView(created, { allowInsert: true })
    }

    return {
      created,
      guardsRevision,
      creationId,
      wasRemoved,
    }
  }

  const uncertain = 'The previous request may have saved this connection. Check the MCP list before adding it again.'
  if (unconfirmedCreations.get(creationId)?.legacy && !retryLegacy)
    throw new Error(uncertain)
  const first = retryLegacy || !sentCreationIds.has(creationId)
  sentCreationIds.add(creationId)
  if (!unconfirmedCreations.has(creationId))
    unconfirmedCreations.set(creationId, { endpoint, input, legacy: false })
  setMcpCreateNeedsCheck(createCheckKey, true)
  try {
    return acknowledge(await createMcp(api, original), true)
  }
  catch (error) {
    if (error instanceof ApiError && error.status === 409
      && error.message.startsWith('This connection was already created and ')) {
      retireCreation(creationId)
      if (sameCreateScope())
        await refreshMcps().catch(() => {})
      throw error
    }

    if (!(error instanceof ApiError && error.status === 400 && error.explained))
      throw error
    if (!error.message.startsWith('unknown field `creationId`')) {
      if (first) {
        sentCreationIds.delete(creationId)
        clearUnconfirmed(creationId)
        resumeDetection()
      }
      else {
        unconfirmedCreations.get(creationId)!.rejected = true
      }

      throw error
    }

    // An earlier request may have committed, including before an installation rollback.
    if (!first) {
      unconfirmedCreations.get(creationId)!.legacy = true
      throw new Error(uncertain)
    }

    if (!sameCreateScope())
      throw new DOMException('Installation changed.', 'AbortError')
    // Even a newly upgraded manager could duplicate an unresolved write without a receipt.
    unconfirmedCreations.get(creationId)!.legacy = true
    try {
      return acknowledge(await createMcp(api, legacyInput), false)
    }
    catch (legacyError) {
      // The create operation reports decode and settings validation failures before it writes.
      if (legacyError instanceof ApiError && legacyError.status === 400 && legacyError.explained) {
        sentCreationIds.delete(creationId)
        clearUnconfirmed(creationId)
        resumeDetection()
      }

      throw legacyError
    }
  }
}

function clearUnconfirmed(id: string) {
  unconfirmedCreations.delete(id)
  if (!unconfirmedCreations.size)
    setMcpCreateNeedsCheck(createCheckKey, false)
}

function retireCreation(id: string) {
  clearUnconfirmed(id)
  sentCreationIds.delete(id)
  for (const [key, creationId] of creationIds) {
    if (creationId !== id)
      continue
    creationIds.delete(key)
    submittedConfigProbes.delete(key)
    interruptedSingles.delete(key)
  }
}

function legacyEndpointListed(entry: PendingMcpCreate) {
  return state.mcps.some(item => endpointKey(item) === entry.endpoint)
}

async function discardRejected(entry: PendingMcpCreate) {
  if (!sameCreateScope() || busy.value || !entry.rejected)
    return
  busy.value = 'Checking the MCP list…'
  try {
    await refreshMcps()
    if (!sameCreateScope())
      return
    retireCreation(entry.input.creationId)
    error.value = ''
  }
  catch (e) {
    if (sameCreateScope())
      error.value = (e as Error).message
  }
  finally {
    busy.value = ''
  }
}

async function retryPending(entry: PendingMcpCreate) {
  if (busy.value || needsListCheck.value || (entry.legacy && legacyEndpointListed(entry)))
    return
  busy.value = 'Retrying the previous request…'
  error.value = ''
  try {
    if (entry.legacy) {
      await refreshMcps()
      if (legacyEndpointListed(entry))
        return
    }

    if (!sameCreateScope())
      return
    const { created, wasRemoved } = await createConnection(entry.endpoint, entry.input, entry.legacy)
    await refreshMcps().catch(() => {})
    if (!sameCreateScope())
      return
    notify('Connection saved.')
    await openCreatedConnection(created.id, wasRemoved)
  }
  catch (e) {
    if (sameCreateScope())
      error.value = (e as Error).message
  }
  finally {
    busy.value = ''
  }
}

async function openCreatedConnection(id: string, wasRemoved: (id: string) => boolean) {
  if (!stillOnAddPage() || !sameCreateScope())
    return
  if (wasRemoved(id)) {
    error.value = 'This MCP was deleted after it was added.'
    return
  }

  emit('close')
  await router.push(`/mcps/${id}`)
}

async function addSingle() {
  // Only a command takes environment variables: a URL pasted after one never carries them.
  const server = { ...single.value!, name: name.value, env: single.value!.transport === 'stdio' ? env.value : [] }
  const http = server.transport === 'http'
  const {
    created,
    guardsRevision,
    creationId,
    wasRemoved,
  } = await createConnection(endpointKey(server), input(server, http
    ? {
        auth: auth.value,
        allowPrivateNetwork: allowPrivate.value,
        ...(auth.value === 'bearer' ? { token: token.value } : {}),
        ...(auth.value === 'oauth' ? { clientId: clientId.value.trim(), scopes: scopeWords(scopes.value), ...(clientSecret.value ? { clientSecret: clientSecret.value } : {}) } : {}),
      }
    : {}))
  // The connection exists from here: never offer to create it again, even if refreshing fails.
  if (!sameCreateScope())
    return
  await refreshMcps().catch(() => {})
  if (!sameCreateScope())
    return
  if (wasRemoved(created.id)) {
    retireCreation(creationId)
    throw new Error('This MCP was deleted after it was added.')
  }

  if (created.replayedCreation) {
    notify('Connection already saved.')
    await openCreatedConnection(created.id, wasRemoved)
    return
  }

  if (!guardsRevision) {
    notify(created.auth === 'oauth'
      ? 'Connection saved. Select Sign in from the connection page.'
      : 'Connection saved. Select Test to check it on this installation.')
    await openCreatedConnection(created.id, wasRemoved)
    return
  }

  if (created.auth === 'oauth') {
    if (!stillOnAddPage()) {
      notify('Connection saved.')
      return
    }

    busy.value = 'Opening sign-in…'
    try {
      if (!await signIn(created.id, created.revision, stillOnAddPage))
        await openCreatedConnection(created.id, wasRemoved)
    }
    catch (e) {
      // The connection exists: continue on its page rather than offering to create it again.
      if (!sameCreateScope())
        return
      notify((e as Error).message)
      await openCreatedConnection(created.id, wasRemoved)
    }

    return
  }

  busy.value = 'Testing…'
  try {
    await testConnection(created.id, created.revision)
  }
  catch (e) {
    if (sameCreateScope())
      notify((e as Error).message)
  }
  finally {
    await openCreatedConnection(created.id, wasRemoved)
  }
}

async function addConfig() {
  // Keep the selected rows, and snapshot each request only when it is sent.
  const requests = selectedDrafts.value
  for (const server of requests)
    plannedStanzas.add(creationKey(server))

  const added: string[] = []
  let manualTest = false
  try {
    for (const server of requests) {
      if (!sameCreateScope())
        return
      if (!canImport(server))
        continue
      const detection = probeOf(server)
      if (!pendingRequest(server)) {
        if (requiresPrivateForImport(server))
          throw new Error(`${server.name} needs private network access before it can be added.`)
        if (configMissing(server) > 0)
          throw new Error(`Fill in the missing values for ${server.name} before adding it.`)
      }

      const authKind = server.token ? 'bearer' : usesAnonymousImport(server) ? 'none' : detectedAuth(detection) ?? 'none'
      const payload = input(server, {
        auth: authKind,
        ...(authKind === 'bearer' ? { token: server.token } : {}),
        ...(authKind === 'oauth' ? { clientId: configClientIds.get(server.key)?.trim() ?? '' } : {}),
      })
      if (server.transport === 'http')
        submittedConfigProbes.set(creationKey(server), detection)
      const { created, guardsRevision } = await createConnection(endpointKey(server), payload)
      if (!sameCreateScope())
        return
      if (!created.replayedCreation)
        added.push(created.id)
      acknowledgedStanzas.set(creationKey(server), { id: created.id, endpoint: endpointKey(server) })
      // A retry after a failure must not create this server again.
      chosen.value = chosen.value.filter(item => item !== server.key)
      if (!created.replayedCreation && created.auth !== 'oauth') {
        if (guardsRevision) {
          busy.value = `Testing ${payload.name}…`
          try {
            await testConnection(created.id, created.revision)
          }
          catch (error) {
            if (error instanceof MissingRevisionTest)
              manualTest = true
          }
        }
        else {
          manualTest = true
        }
      }
    }
  }
  finally {
    if (sameCreateScope())
      await refreshMcps().catch(() => {})
  }

  if (!sameCreateScope())
    return
  const summary = added.length ? `${added.length} ${added.length === 1 ? 'MCP' : 'MCPs'} added` : 'Selected connections were already saved.'
  notify(manualTest ? `${summary}. Select Test to check them on this installation.` : summary)
  emit('close')
}

async function submit() {
  if (blocked.value || busy.value)
    return
  error.value = ''
  busy.value = 'Adding…'
  try {
    if (parsed.value.kind === 'config')
      await addConfig()
    else
      await addSingle()
  }
  catch (e) {
    if (sameCreateScope())
      error.value = (e as Error).message
  }
  finally {
    busy.value = ''
  }
}

function toggle(key: string) {
  chosen.value = chosen.value.includes(key) ? chosen.value.filter(item => item !== key) : [...chosen.value, key]
}

async function copyCallback() {
  try {
    await navigator.clipboard.writeText(callbackUrl.value)
    notify('Callback URL copied')
  }
  catch {
    error.value = 'Clipboard unavailable. Select the callback URL to copy it.'
  }
}

function endpoint(server: McpDraft) {
  return server.transport === 'http' ? server.url : [server.command, ...server.args].join(' ')
}
</script>

<template>
  <Modal title="Add MCP" wide @close="!busy && emit('close')">
    <form @submit.prevent="submit">
      <fieldset :disabled="!!busy" aria-label="MCP connection" class="modal-body m-0 grid min-w-0 gap-5 border-0 px-6.5 py-6 phone:p-5">
        <UiAlert v-if="error" class="my-0">
          {{ error }}
        </UiAlert>
        <div v-if="recoverable.length" class="grid gap-3 rounded-xl border border-line p-3.5 text-sm">
          <div v-for="entry in recoverable" :key="entry.input.creationId" class="grid gap-2">
            <p><strong>{{ entry.input.name }}</strong> · Creation response lost</p>
            <template v-if="entry.rejected">
              <p class="text-muted">
                The manager rejected the previous settings. Check the MCP list before entering corrected settings.
              </p>
              <UiButton type="button" class="justify-self-start" @click="discardRejected(entry)">
                Check list and discard request
              </UiButton>
            </template>
            <template v-else-if="entry.legacy && !needsListCheck && legacyEndpointListed(entry)">
              <p class="text-muted">
                The MCP list already has a connection at this endpoint.
              </p>
              <UiButton type="button" class="justify-self-start" @click="retireCreation(entry.input.creationId)">
                Dismiss recovery
              </UiButton>
            </template>
            <template v-else>
              <p class="text-muted">
                {{ entry.legacy ? 'Check the MCP list before retrying. The first request may still complete, and retrying can create a second connection.' : 'Retry with the original settings to recover the connection without making a duplicate.' }}
              </p>
              <UiButton
                type="button"
                class="justify-self-start"
                :disabled="needsListCheck"
                @click="retryPending(entry)"
              >
                {{ entry.legacy ? 'Retry after checking the list' : 'Retry previous request' }}
              </UiButton>
            </template>
          </div>
        </div>
        <div class="grid gap-3">
          <label class="mcp-paste rounded-xl border-[1.5px] border-[color-mix(in_srgb,var(--color-accent)_55%,var(--color-line))] bg-inset px-3.5 pt-3 pb-1 shadow-[0_0_0_4px_color-mix(in_srgb,var(--color-accent)_10%,transparent)]">
            <span class="text-3xs font-bold uppercase tracking-[.12em] text-subtle">Server URL, command or JSON config</span>
            <textarea
              v-model="text"
              aria-label="Server URL, command or JSON config"
              class="field-sizing-content max-h-60 min-h-8 resize-none border-0! bg-transparent! p-0! font-mono text-[13px]! leading-relaxed shadow-none!"
              spellcheck="false"
              autocomplete="off"
              autofocus
              placeholder="https://mcp.example.com/mcp"
              @keydown.enter.exact="parsed.kind !== 'config' && !text.trimStart().startsWith('{') && ($event.preventDefault(), submit())"
            />
          </label>
          <p v-if="parsed.kind === 'empty'" class="flex flex-wrap items-center gap-1.5 text-xs text-muted">
            Try
            <button type="button" class="rounded-md bg-hover px-2 py-0.5 font-mono text-2xs text-ink" @click="text = 'https://mcp.linear.app/mcp'">
              https://mcp.linear.app/mcp
            </button>
            <button type="button" class="rounded-md bg-hover px-2 py-0.5 font-mono text-2xs text-ink" @click="text = 'npx -y @playwright/mcp@latest'">
              npx -y @playwright/mcp@latest
            </button>
            or paste an <span class="font-mono">mcpServers</span> block from Claude, Cursor or VS Code.
          </p>
          <p v-else-if="parsed.kind === 'invalid'" class="flex items-center gap-2 text-xs text-warning" role="status">
            <Icon :name="TriangleAlert" :size="14" />{{ parsed.message }}
          </p>
          <p
            v-else-if="detection"
            class="flex min-w-0 items-center gap-2.5 text-[12.5px]"
            role="status"
            data-testid="mcp-detection"
          >
            <span class="grid size-7.5 shrink-0 place-items-center rounded-lg bg-soft text-accent"><Icon :name="detection.icon" :size="15" :class="{ 'animate-spin motion-reduce:animate-none': detection.spin }" /></span>
            <span class="min-w-0"><strong class="font-semibold">{{ detection.title }}</strong> <span :class="detection.tone">· {{ detection.detail }}</span></span>
          </p>
          <p
            v-else-if="parsed.kind === 'config'"
            class="flex items-center gap-2.5 text-[12.5px]"
            role="status"
            data-testid="mcp-detection"
          >
            <span class="grid size-7.5 shrink-0 place-items-center rounded-lg bg-soft text-accent"><Icon :name="Braces" :size="15" /></span>
            <span><strong class="font-semibold">Client configuration</strong> <span class="text-muted">· {{ parsed.drafts.length }} {{ parsed.drafts.length === 1 ? 'server' : 'servers' }} found{{ parsed.skipped.length ? `, ${parsed.skipped.length} without a URL or command` : '' }}</span></span>
          </p>
        </div>

        <template v-if="single">
          <p v-if="existingDuplicate(single)" class="flex items-center gap-2 rounded-xl bg-warning-surface px-4 py-3 text-xs text-warning" role="status">
            <Icon :name="TriangleAlert" :size="14" class="shrink-0" />{{ existingDuplicate(single)!.name }} already uses this {{ single.transport === 'http' ? 'URL' : 'command' }}. Adding it again creates a second connection.
          </p>
          <div v-if="privateAddress" class="grid gap-2.5 rounded-xl bg-warning-surface px-4 py-3 text-xs leading-relaxed text-warning">
            <p class="flex gap-2.5">
              <Icon :name="Shield" :size="16" class="mt-px shrink-0" />
              <span v-if="privateRegistration"><strong>Automatic OAuth registration needs private network access.</strong> Allow access if you trust the provider, or enter a registered client ID under OAuth settings.</span>
              <span v-else><strong>The server or its sign-in provider uses a private network address or plain HTTP.</strong> Enable access if you trust this server.</span>
            </p>
            <div class="flex items-center justify-between gap-3 pl-6.5 font-semibold text-ink">
              Allow private network
              <UiSwitch v-model="allowPrivate" label="Allow private network" />
            </div>
          </div>
          <label>
            <span class="flex justify-between gap-3">Name<small class="m-0! text-subtle">{{ probe?.name && !nameEdited ? 'From the server · you can rename it' : '' }}</small></span>
            <span class="flex items-center gap-2.5 rounded-[7px] border border-control bg-inset pl-3 focus-within:border-accent">
              <McpMark :name="name || '?'" :identity="name" :size="22" />
              <input
                :value="name"
                aria-label="Name"
                class="border-0! bg-transparent! pl-0! shadow-none!"
                required
                @input="name = editedMcpName($event); nameEdited = true"
              >
            </span>
          </label>

          <fieldset v-if="single.transport === 'http'" class="grid gap-2 border-0 p-0">
            <legend class="mb-2 text-xs font-medium text-muted">
              How Cairn signs in
            </legend>
            <div class="grid grid-cols-3 gap-2 phone:grid-cols-1" role="radiogroup" aria-label="How Cairn signs in">
              <button
                v-for="choice in choices"
                :key="choice.value"
                type="button"
                role="radio"
                :aria-checked="auth === choice.value"
                class="grid content-start gap-1 rounded-xl border px-3 py-2.5 text-left phone:flex phone:items-center phone:gap-2.5"
                :class="auth === choice.value ? 'border-[color-mix(in_srgb,var(--color-accent)_60%,var(--color-line))] bg-soft text-accent' : 'border-line bg-raised text-ink hover:bg-hover'"
                @click="chooseAuth(choice.value)"
              >
                <span class="flex items-center gap-1.5 text-[12.5px] font-semibold">
                  <Icon :name="choice.icon" :size="14" />{{ choice.title }}
                  <span v-if="detectedAuth(probe) === choice.value" class="ml-auto rounded-[5px] bg-[light-dark(#dff3ee,#163a33)] px-1.5 py-0.5 text-micro font-bold uppercase tracking-[.06em] text-success">Detected</span>
                </span>
                <span class="text-2xs leading-snug text-muted phone:hidden">{{ choice.detail }}</span>
              </button>
            </div>
          </fieldset>
          <label v-if="single.transport === 'http' && auth === 'bearer'">
            API token
            <input
              v-model="token"
              type="password"
              autocomplete="new-password"
              placeholder="Paste the token"
            >
          </label>
          <details v-if="single.transport === 'http' && auth === 'oauth'" class="group rounded-xl border border-line px-3.5 py-2.5">
            <summary class="cursor-pointer text-[12.5px] font-semibold text-muted">
              OAuth client and scopes <span class="font-normal text-subtle">· {{ slackEndpoint ? 'Slack Client ID and scopes required' : 'automatic when supported' }}</span>
            </summary>
            <div class="mt-3 grid gap-4">
              <div class="grid gap-1">
                <label>Client ID<input v-model="clientId" :placeholder="slackEndpoint ? 'Registered Slack app Client ID' : 'Automatic when supported'"></label>
                <small v-if="slackEndpoint" class="text-2xs text-muted">Use a Slack app with MCP and PKCE enabled.</small>
                <small v-else class="text-2xs text-muted">If the provider refuses the automatic client, enter the client ID it issued.</small>
              </div>
              <label>Client secret<input
                v-model="clientSecret"
                type="password"
                autocomplete="new-password"
                placeholder="Only if your provider requires it"
              ></label>
              <label>Scopes<input v-model="scopes" placeholder="Space-separated scopes approved for your app"></label>
              <label v-if="callbackUrl">Callback URL
                <span class="copy-field flex items-center rounded-lg border border-line pr-1.25"><input readonly :value="callbackUrl"><button
                  type="button"
                  :class="twMerge(iconButton, 'icon-button')"
                  aria-label="Copy callback URL"
                  @click="copyCallback"
                ><Icon :name="Copy" :size="15" /></button></span>
              </label>
            </div>
          </details>

          <fieldset v-if="single.transport === 'stdio'" class="grid min-w-0 gap-2.5 rounded-xl border border-line p-3.5">
            <legend class="px-1 text-xs font-medium text-muted">
              Environment variables
            </legend>
            <p v-if="requiredVariableKeys.size" class="text-xs text-muted">
              Edit the pasted command to remove a required variable.
            </p>
            <div v-for="(row, index) in env" :key="index" class="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_36px] gap-1.75 phone:grid-cols-[minmax(0,1fr)_36px]">
              <input
                :value="row.key"
                :disabled="requiredRows.has(index)"
                class="font-mono text-2xs!"
                :aria-label="`Variable ${index + 1} name`"
                placeholder="NAME"
                @input="editCommandEnvironment(index, { key: ($event.target as HTMLInputElement).value })"
              >
              <input
                :value="row.value"
                type="password"
                autocomplete="new-password"
                class="phone:col-start-1"
                :class="(row.missing || requiredRows.has(index)) && !row.value ? 'border-warning!' : ''"
                :aria-label="`Variable ${index + 1} value`"
                :placeholder="row.missing || requiredRows.has(index) ? 'Paste the value · stored encrypted' : 'Value'"
                @focus="beginEnvironmentEdit($event, !row.value && (row.missing || requiredRows.has(index)))"
                @blur="endEnvironmentEdit"
                @input="editCommandEnvironment(index, { value: ($event.target as HTMLInputElement).value }, initialEnvironmentEdits.has($event.target!))"
              >
              <button
                type="button"
                :disabled="requiredRows.has(index)"
                :class="twMerge(iconButton, 'icon-button phone:row-span-2 phone:col-start-2 phone:row-start-1')"
                :aria-label="`Remove variable ${index + 1}`"
                @click="editCommandEnvironment(index)"
              >
                <Icon :name="X" :size="15" />
              </button>
            </div>
            <UiButton
              type="button"
              size="small"
              class="justify-self-start"
              @click="env.push({ key: '', value: '', missing: false, pasted: false })"
            >
              <Icon :name="Plus" :size="14" />Add variable
            </UiButton>
          </fieldset>
        </template>

        <div v-else-if="parsed.kind === 'config'" class="overflow-hidden rounded-xl border border-line">
          <div
            v-for="server in drafts"
            :key="server.key"
            class="grid grid-cols-[18px_32px_minmax(0,1fr)_auto] items-center gap-3 border-b border-line px-3.5 py-3 last:border-b-0"
            :class="canImport(server) ? '' : 'opacity-55'"
          >
            <input
              type="checkbox"
              class="size-4.25"
              :checked="chosen.includes(server.key) && canImport(server)"
              :disabled="!canImport(server)"
              :aria-label="`Add ${server.name}`"
              @change="toggle(server.key)"
            >
            <McpMark :name="server.name" :identity="server.name" :size="32" />
            <span class="min-w-0">
              <input
                :value="server.name"
                class="h-auto! border-0! bg-transparent! p-0! text-[13px]! font-semibold shadow-none!"
                :disabled="!canImport(server)"
                :aria-label="`Name of ${server.key || 'server'}`"
                @input="server.name = editedMcpName($event)"
              >
              <span class="mt-0.5 block truncate font-mono text-2xs text-muted">{{ endpoint(server) }}</span>
            </span>
            <span class="text-2xs font-semibold">
              <span v-if="alreadyAdded(server)" class="rounded-full bg-hover px-2 py-0.75 text-muted">Already added</span>
              <span v-else-if="hasUnconfirmedAlias(server)" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning">Check MCP list</span>
              <span v-else-if="server.legacySse" class="rounded-full bg-hover px-2 py-0.75 text-muted" title="Cairn connects to Streamable HTTP servers; this one uses the legacy SSE transport.">SSE not supported</span>
              <span v-else-if="hasEndpointPlaceholders(server)" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning">Placeholders</span>
              <span v-else-if="hasDuplicateEnvironment(server.env)" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning">Duplicate variables</span>
              <span v-else-if="server.invalidArguments" class="rounded-full bg-hover px-2 py-0.75 text-muted">Arguments must be an array of strings</span>
              <span v-else-if="server.invalidUrl" class="rounded-full bg-hover px-2 py-0.75 text-muted">Enter an HTTP(S) URL without embedded credentials or a fragment</span>
              <span v-else-if="server.invalidEnvironment" class="rounded-full bg-hover px-2 py-0.75 text-muted">Environment must be a name-value object</span>
              <span v-else-if="server.invalidHeaders" class="rounded-full bg-hover px-2 py-0.75 text-muted">Headers must be a name-value object</span>
              <span v-else-if="unsupported(server)" class="rounded-full bg-hover px-2 py-0.75 text-muted" :title="`Cairn can only send an Authorization: Bearer header, not ${server.unsupportedHeaders.join(', ')}.`">Headers not supported</span>
              <span v-else-if="requiresPrivateForImport(server)" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning">Allow private</span>
              <span v-else-if="server.env.some(variable => variable.missing && !variable.value) || (needsToken(server) && !server.token)" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning">{{ server.env.filter(variable => variable.missing && !variable.value).length + (needsToken(server) && !server.token ? 1 : 0) }} to fill</span>
              <span v-else-if="configProbingFor(server)" class="text-muted">Checking…</span>
              <span v-else-if="detected.get(server.key) === 'unavailable'" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning">Check unavailable</span>
              <span v-else-if="probeOf(server)?.skipped" class="text-muted">Test after adding</span>
              <span v-else-if="!server.token && !usesAnonymousImport(server) && detectedAuth(probeOf(server)) === 'oauth'" class="rounded-full bg-soft px-2 py-0.75 text-accent">Sign in after</span>
              <span v-else-if="configProbeFailed(server)" class="rounded-full bg-warning-surface px-2 py-0.75 text-warning" :title="probeOf(server)?.error || undefined">Unreachable</span>
              <span v-else class="rounded-full bg-[light-dark(#dff3ee,#163a33)] px-2 py-0.75 text-success">Ready</span>
            </span>
            <p v-if="!alreadyAdded(server) && hasEndpointPlaceholders(server)" class="col-span-2 col-start-3 text-2xs text-muted">
              Replace URL or command placeholders in the pasted JSON.
            </p>
            <p v-else-if="!alreadyAdded(server) && hasDuplicateEnvironment(server.env)" class="col-span-2 col-start-3 text-2xs text-muted">
              Use a unique name for each environment variable in the pasted JSON.
            </p>
            <template v-if="canImport(server)">
              <p
                v-if="configProbeFailed(server) && !requiresPrivateForImport(server)"
                class="col-span-2 col-start-3 m-0 text-2xs text-warning phone:col-span-3 phone:col-start-2"
              >
                {{ probeOf(server)?.error || 'Could not verify this server’s sign-in.' }}
              </p>
              <div v-for="variable in server.env.filter(item => item.missing)" :key="variable.key" class="col-span-2 col-start-3 flex min-w-0 items-center gap-2 phone:col-span-3 phone:col-start-2 phone:flex-col phone:items-stretch">
                <span class="shrink-0 font-mono text-2xs">{{ variable.key }}</span>
                <input
                  :value="variable.value"
                  type="password"
                  autocomplete="new-password"
                  class="py-2!"
                  :aria-label="`${variable.key} for ${server.name}`"
                  placeholder="Paste the value · stored encrypted"
                  @focus="beginEnvironmentEdit($event, !variable.value)"
                  @blur="endEnvironmentEdit"
                  @input="editImportedEnvironment(server, variable, ($event.target as HTMLInputElement))"
                >
              </div>
              <div v-if="needsToken(server)" class="col-span-2 col-start-3 flex min-w-0 items-center gap-2 phone:col-span-3 phone:col-start-2 phone:flex-col phone:items-stretch">
                <span class="shrink-0 font-mono text-2xs">Bearer token</span>
                <input
                  v-model="server.token"
                  type="password"
                  autocomplete="new-password"
                  class="py-2!"
                  :aria-label="`Token for ${server.name}`"
                  placeholder="Paste the token · stored encrypted"
                >
              </div>
              <div v-if="offersAnonymousImport(server)" class="col-span-2 col-start-3 flex items-center justify-between gap-2 text-xs phone:col-span-3 phone:col-start-2">
                Use without signing in
                <UiSwitch :model-value="usesAnonymousImport(server)" :label="`Use ${server.name} without signing in`" @update:model-value="$event ? configAnonymous.add(server.key) : configAnonymous.delete(server.key)" />
              </div>
              <label v-if="probeOf(server)?.registrationPrivateNetwork && !needsToken(server) && !server.token && !usesAnonymousImport(server)" class="col-span-2 col-start-3 min-w-0 phone:col-span-3 phone:col-start-2">
                Registered client ID
                <input
                  :value="configClientIds.get(server.key)"
                  :aria-label="`Client ID for ${server.name}`"
                  placeholder="Bypass private OAuth registration"
                  @input="configClientIds.set(server.key, ($event.target as HTMLInputElement).value)"
                >
              </label>
              <div v-if="needsPrivate(server)" class="col-span-2 col-start-3 flex min-w-0 items-center justify-between gap-2 rounded-lg bg-warning-surface px-3 py-2 text-2xs text-warning phone:col-span-3 phone:col-start-2">
                <span class="flex items-center gap-1.5"><Icon :name="Shield" :size="13" />Private address or plain HTTP</span>
                <UiSwitch :model-value="privateAllowed.get(server.key) === true" :label="`Allow private network for ${server.name}`" @update:model-value="allowPrivateFor(server, $event)" />
              </div>
            </template>
          </div>
        </div>
        <p v-if="parsed.kind === 'config'" class="flex gap-2.5 rounded-xl bg-soft px-4 py-3 text-xs leading-relaxed text-accent">
          <Icon :name="Shield" :size="15" class="mt-px shrink-0" />Cairn encrypts environment values and bearer tokens on this installation. Fill in placeholders such as &lt;YOUR_TOKEN&gt; before adding.
        </p>
      </fieldset>
      <footer class="modal-actions sticky bottom-0 flex items-center justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
        <div class="mr-auto text-xs text-muted phone:w-full">
          <p v-if="busy || footerHint">
            {{ busy || footerHint }}
          </p>
          <p v-if="testsCommands">
            Command tests run in the installation manager’s home directory.
          </p>
        </div>
        <UiButton type="button" :disabled="!!busy" @click="emit('close')">
          Cancel
        </UiButton>
        <UiButton
          v-if="needsListCheck && !busy"
          variant="primary"
          type="button"
          @click="checkMcpList"
        >
          Check MCP list
        </UiButton>
        <UiButton
          v-else-if="confirmAfterCheck && !busy"
          variant="primary"
          type="button"
          @click="confirmListChecked"
        >
          I checked the MCP list
        </UiButton>
        <UiButton
          v-else
          variant="primary"
          type="submit"
          :disabled="blocked || !!busy"
        >
          <Icon
            v-if="busy"
            :name="LoaderCircle"
            :size="15"
            class="animate-spin motion-reduce:animate-none"
          />{{ submitLabel }}
        </UiButton>
      </footer>
    </form>
  </Modal>
</template>
