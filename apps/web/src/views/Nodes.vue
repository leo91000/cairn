<script setup lang="ts">
import type { NodeConfiguration } from '../../../../packages/contracts/generated/typescript/NodeConfiguration'
import type { StaleDiskCleanup } from '../../../../packages/contracts/generated/typescript/StaleDiskCleanup'
import type {
  ExecutionNode,
  NativeCaller,
  NodeEnrollment,
  NodeRuntimeSettings,
  RunnerObservation,
  UnreadyObservations,
} from '../../../../packages/contracts/nodes'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { createNodeEnrollment } from '../../../../packages/contracts/generated/createNodeEnrollment'
import { deleteStaleDisks } from '../../../../packages/contracts/generated/deleteStaleDisks'
import { getNodeRuntimeSettings } from '../../../../packages/contracts/generated/getNodeRuntimeSettings'
import { getStaleDiskCleanup } from '../../../../packages/contracts/generated/getStaleDiskCleanup'
import { listNativeCallers } from '../../../../packages/contracts/generated/listNativeCallers'
import { listNodes } from '../../../../packages/contracts/generated/listNodes'
import { releaseNodeReservation } from '../../../../packages/contracts/generated/releaseNodeReservation'
import { revokeNode } from '../../../../packages/contracts/generated/revokeNode'
import { saveNodeRuntimeSettings } from '../../../../packages/contracts/generated/saveNodeRuntimeSettings'
import { updateNode } from '../../../../packages/contracts/generated/updateNode'
import {
  diskCapacity,
  fleetClock,
  fleetSummary,
  formatMiB,
  observeRunner,
  observeUnready,
} from '../../../../packages/contracts/nodes'
import { isWindowsNode, nodeBackend } from '../agent-access'
import { analytics } from '../analytics'
import {
  api,
  ApiError,
  apiOnce,
  listKnown,
  notify,
  refresh,
  state,
} from '../api'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import MachineCard from '../components/MachineCard.vue'
import Modal from '../components/Modal.vue'
import NodeDetail from '../components/NodeDetail.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import VirtualSelect from '../components/VirtualSelect.vue'
import { Plus, Settings2 } from '../icons'
import { machineOrder } from '../machine-work'
import { useBusyFocus, useSteadyFocus } from '../navigation-focus'
import { shareSpaceRead } from '../space-status'

const nodes = ref<ExecutionNode[]>([])
const share = shareSpaceRead('nodes')
const nativeCallers = ref<NativeCaller[]>([])
const enrollmentBackend = ref<'firecracker' | 'native'>('firecracker')
const enrollmentOs = ref<'linux' | 'windows'>('linux')
// A Windows machine only runs native environments.
const requestedBackend = computed(() => enrollmentOs.value === 'windows' ? 'native' : enrollmentBackend.value)

// Stops before deleting while a conversation disk is mounted and keeps the unit until the rest is gone, so it can be rerun.
// Both runtimes share the gateway to Cairn; the last one on the machine removes it.
const nativeUninstallCommand = `sudo sh -c 'if [ -e /etc/systemd/system/cairn-native-node.service ]; then systemctl disable --now cairn-native-node || exit; fi; pool_unit=$(systemd-escape --path --suffix=mount /var/lib/cairn-native/state/native-data) || exit; pool_fragment=/etc/systemd/system/$pool_unit; loop_fragment=/etc/systemd/system/cairn-native-data-loop.service; pool_persistence() { [ -e "$loop_fragment" ] || [ -L "$loop_fragment" ] || [ -L /etc/systemd/system/local-fs.target.wants/cairn-native-data-loop.service ] || { [ -f "$pool_fragment" ] && { grep -Fqx "Description=Cairn native data pool (XFS, reflink, project quotas)" "$pool_fragment"; [ "$?" -ne 1 ]; }; }; }; if pool_persistence; then echo "Retire the migrated pool units before uninstalling. See docs/NATIVE-NODES.md (Updates and removal)." >&2; exit 1; fi; mounts=$(findmnt -rno TARGET) || { echo "findmnt could not list mounts." >&2; exit 1; }; printf "%s\\n" "$mounts" | grep ^/var/lib/cairn-native/; match=$?; if [ "$match" -ne 1 ]; then echo "Mount safety could not be confirmed. Run sudo systemctl start cairn-native-node to release owned conversation disks, then retry." >&2; exit 1; fi; cairn_policy() { grep -Fqx "# Cairn native administrator; protected units retain NoNewPrivileges." "$1" || return $?; grep -Fqx "cairn-workload ALL=(ALL:ALL) NOPASSWD: ALL" "$1"; }; for policy in /etc/sudoers.d/cairn-native-*; do [ -e "$policy" ] || [ -L "$policy" ] || continue; case "$policy" in */cairn-native-*[!0-9]*|*/cairn-native-) continue ;; esac; if [ -L "$policy" ] || [ ! -f "$policy" ]; then echo "Unrecognized native sudo policy: host-owner review required." >&2; exit 1; fi; if cairn_policy "$policy"; then rm -f -- "$policy" || exit; else policy_status=$?; [ "$policy_status" -eq 1 ] || exit "$policy_status"; fi; done; rm -rf /opt/cairn-native /var/lib/cairn-native && { userdel cairn-workload || ! id cairn-workload >/dev/null 2>&1; } && rm -f /etc/systemd/system/cairn-native-node.service && systemctl daemon-reload && { if [ ! -e /var/lib/cairn-node ]; then systemctl disable --now cairn-node-gateway 2>/dev/null; rm -rf /etc/systemd/system/cairn-node-gateway.service /opt/cairn-gateway /var/lib/cairn-gateway; systemctl daemon-reload; fi; }'`
// The node a guided backend switch replaces, while the new runtime's enrollment is pending.
const replacing = ref<ExecutionNode | null>(null)
// Once the replacement connects and its setup steps end, retiring the previous node is offered.
let replacement: { previous: string, next: string } | null = null
const retiring = ref<{ previous: ExecutionNode, next: ExecutionNode } | null>(null)
const uninstallCommands = {
  firecracker: `sudo systemctl disable --now cairn-node; sudo docker rm -f cairn-execution-node; sudo rm -rf /etc/systemd/system/cairn-node.service /opt/cairn-node /var/lib/cairn-node; sudo sh -c 'if [ ! -e /var/lib/cairn-native ]; then systemctl disable --now cairn-node-gateway 2>/dev/null; rm -rf /etc/systemd/system/cairn-node-gateway.service /opt/cairn-gateway /var/lib/cairn-gateway; systemctl daemon-reload; fi'`,
  native: nativeUninstallCommand,
}
// `rd` accepts the long paths that conversations leave behind, unlike Windows PowerShell's Remove-Item.
const windowsUninstallCommand = String.raw`Stop-Service CairnNode -ErrorAction Stop; Remove-LocalGroupMember -SID S-1-5-32-544 -Member 'NT SERVICE\CairnNode'; sc.exe delete CairnNode; cmd /c rd /s /q "\\?\$env:ProgramData\Cairn"`

function uninstallCommand(node: ExecutionNode) {
  return isWindowsNode(node) ? windowsUninstallCommand : uninstallCommands[nodeBackend(node)]
}

const mountedHelp = 'If a conversation disk is still mounted, the command lists it and stops before deleting anything: start cairn-native-node so its recovery releases owned disks, then run the command again.'
const grantHelp = [
  'Chosen agents may run their conversations on this machine. A tag or capability never grants access by itself.',
  'You can change this later on each agent’s page.',
].join('\n\n')

const backendNames = { firecracker: 'Firecracker VM', native: 'native process' }
const enrollmentHelp = computed(() => {
  const name = replacing.value?.name
  return [
    name
      ? `Install the ${backendNames[enrollmentBackend.value]} runtime on the machine running ${name}. It appears here beside ${name}; once it connects and is set up, Cairn offers to revoke ${name}. Conversations keep their execution backend, and each agent’s backend is chosen on its page.`
      : 'Connect a trusted Linux or Windows machine, then choose its execution backend and authorized agents.',
    'Cairn introduces the machine to the manager: no manager address, certificate or open port is needed. They connect directly when the networks allow it. Otherwise their traffic, including conversation disks, passes through Cairn’s servers encrypted end to end, so Cairn cannot read it.',
  ].join('\n\n')
})
const editing = ref<ExecutionNode | null>(null)
const tags = ref('')
const name = ref('')
const managerUrl = ref('')
// Ceilings are edited in GiB and stored in MiB.
const memoryGiB = ref(0)
const diskGiB = ref(0)
const adding = ref(false)
const enrollment = ref<NodeEnrollment | null>(null)
const enrollmentCommand = computed(() => {
  const origin = enrollment.value?.managerUrl
  return origin && enrollment.value?.os !== 'windows' ? `sudo cairn node-enroll '${origin.replaceAll('\'', '\'\\\'\'')}' /var/lib/cairn-node/data/node` : ''
})
// Machines known when the code was created, to recognise the newly connected one.
const error = ref('')
const busy = ref(false)
const recovery = ref<NodeRuntimeSettings | null>(null)
const revoking = ref<ExecutionNode | null>(null)
const grantingId = ref<string | null>(null)
// The page keeps polling: grants made meanwhile, as from an agent page in another window, show up
// in the "Who can use it?" step and are kept.
const granting = computed({
  get: () => nodes.value.find(node => node.id === grantingId.value) ?? null,
  set: (node: ExecutionNode | null) => {
    grantingId.value = node?.id ?? null
  },
})
const cleaning = ref<ExecutionNode | null>(null)
const granted = ref<string[]>([])
const showRevoked = ref(false)
// The machine shown in the side panel, followed through polling by its id.
const openedId = ref<string | null>(null)
const machinesHeading = ref<HTMLElement>()
const loaded = ref(false)
// A failed inventory refresh concerns the page, not the machine whose panel is open; the next success clears it.
const refreshError = ref('')
// Trusted people load separately; their failure concerns native configuration, not the inventory.
const callersError = ref('')
// Action dialogs show their own errors; adding a machine also shows refresh failures, as it waits on refreshes.
const shownError = computed(() => error.value || refreshError.value)
const errorNodeId = ref<string | null>(null)
// Behind dialogs and panels, the page names the machine an action error concerns.
const pageError = computed(() => {
  const machine = errorNodeId.value && nodes.value.find(node => node.id === errorNodeId.value)
  const action = error.value && machine ? `${machine.name}: ${error.value}` : error.value
  return [action, refreshError.value, callersError.value].filter(Boolean).join(' · ')
})
const opened = computed(() => nodes.value.find(node => node.id === openedId.value) ?? null)
const active = computed(() => nodes.value.filter(node => !node.revoked))
const revoked = computed(() => nodes.value.filter(node => node.revoked))
const visible = computed(() => showRevoked.value ? nodes.value : active.value)
// When the built-in runner's contact last changed, as seen by this device: an unchanged contact means it went stale.
const runner = ref<RunnerObservation | null>(null)
const clock = computed(() => fleetClock(nodes.value, runner.value))
// How long each machine has stayed unready without a reported error, across successful listings.
const unready = ref<UnreadyObservations>({})
const summary = computed(() => fleetSummary(nodes.value, Date.now(), clock.value, runner.value, unready.value))
const fleetLine = computed(() => {
  const {
    connected,
    machines,
    usedSlots,
    totalSlots,
  } = summary.value
  const parts = [connected === machines ? `${machines} connected` : `${connected} of ${machines} connected`]
  if (totalSlots)
    parts.push(`${usedSlots} of ${totalSlots} slots in use`)
  return parts.join(' · ')
})
let timer: ReturnType<typeof setInterval> | undefined
let disposed = false

useBusyFocus(() => busy.value)
// A machine that changes place keeps the keyboard; one that leaves the list hands it to the list's title.
const machineList = ref<HTMLElement>()
useSteadyFocus(held => machineList.value?.contains(held) ? () => machinesHeading.value : undefined)

// A machine that leaves the listing while its panel is open closes it; focus returns to the list.
watch(opened, async (now, before) => {
  if (!before || now || openedId.value !== before.id)
    return
  openedId.value = null
  await nextTick()
  if (!document.activeElement || document.activeElement === document.body)
    machinesHeading.value?.focus()
})

// A dialog opens on a clean slate: errors from earlier actions are not its own.
watch(() => [adding.value, editing.value?.id, grantingId.value, cleaning.value?.id, revoking.value?.id, retiring.value?.previous.id, recovery.value !== null], (current, previous) => {
  if (current.some((value, index) => value && !previous?.[index])) {
    error.value = ''
    errorNodeId.value = null
  }
})
// The newly enrolled native node whose "Who can use it?" step follows its configuration.
let grantAfterConfigure: string | null = null

// Polls and post-action refreshes can overlap: an answer older than one already applied is dropped.
// Slow answers still apply when nothing newer arrived first, so slow listings keep the page current.
let started = 0
let applied = 0
let failed = 0
// Read after each listing, and possibly slower than the next one: they keep their own order.
let callersAnswered = 0

async function load() {
  const request = ++started
  try {
    const listed = await listNodes(api, {})
    if (disposed || request < applied)
      return
    applied = request
    nodes.value = machineOrder(listed)
    share(listed)
    runner.value = observeRunner(nodes.value, runner.value)
    unready.value = observeUnready(nodes.value, unready.value, Date.now(), fleetClock(nodes.value, runner.value), runner.value)
    loaded.value = true
    // An older answer does not hide a newer listing's failure.
    if (request > failed)
      refreshError.value = ''
  }
  catch (e) {
    if (!disposed && request > applied) {
      refreshError.value = (e as Error).message
      share(undefined)
      failed = request
    }

    return
  }

  if (nodes.value.some(node => node.capabilities.backend === 'native')) {
    try {
      const callers = await listNativeCallers(api, {})
      if (!disposed && request > callersAnswered) {
        callersAnswered = request
        nativeCallers.value = callers
        callersError.value = ''
      }
    }
    catch (e) {
      if (!disposed && request > callersAnswered) {
        callersAnswered = request
        callersError.value = `Trusted people could not be loaded: ${(e as Error).message}`
      }
    }
  }
  else {
    callersError.value = ''
  }

  if (disposed || !enrollment.value)
    return
  const invitation = enrollment.value
  const connected = nodes.value.find(node => !node.local && !node.revoked
    && nodeBackend(node) === (invitation.backend ?? 'firecracker')
    && node.id === invitation.nodeId)
  if (connected) {
    enrollment.value = null
    adding.value = false
    notify(`${connected.name} is connected`)
    if (replacing.value) {
      replacement = { previous: replacing.value.id, next: connected.id }
      replacing.value = null
    }

    // A native machine is configured first (trusted people), then the same add-only step follows.
    if (connected.capabilities.backend === 'native') {
      grantAfterConfigure = connected.id
      edit(connected)
    }
    else {
      grant(connected)
    }
  }
}

onMounted(() => {
  void load()
  timer = setInterval(load, 10_000)
})
onBeforeUnmount(() => {
  disposed = true
  clearInterval(timer)
})

// `nodeId` names the machine an action concerns, so its panel shows only its own errors.
async function action(operation: () => Promise<void>, nodeId: string | null = null) {
  if (busy.value)
    return
  busy.value = true
  error.value = ''
  errorNodeId.value = null
  try {
    await operation()
    await load()
  }
  catch (e) {
    error.value = (e as Error).message
    errorNodeId.value = nodeId
  }
  finally {
    busy.value = false
  }
}

function enroll() {
  return action(async () => {
    enrollment.value = await createNodeEnrollment(api, {
      name: name.value,
      managerUrl: managerUrl.value.trim() || null,
      backend: requestedBackend.value,
      os: enrollmentOs.value,
    })
    analytics.track('node_token_created', { backend: requestedBackend.value, os: enrollmentOs.value })
  })
}

function addMachine() {
  replacing.value = null
  adding.value = true
}

// Another runtime enrolls as a new node, so its grants and checkpoints never mix with the old ones.
function switchBackend(node: ExecutionNode) {
  replacing.value = node
  enrollmentBackend.value = nodeBackend(node) === 'native' ? 'firecracker' : 'native'
  enrollmentOs.value = 'linux'
  name.value = node.name
  enrollment.value = null
  error.value = ''
  adding.value = true
}

// Reopening a machine starts clean: its earlier error was seen. Other machines' errors stay on the page.
function openNode(node: ExecutionNode) {
  if (errorNodeId.value === node.id) {
    error.value = ''
    errorNodeId.value = null
  }

  openedId.value = node.id
}

// The switch continues in its own steps; the panel would show the node being replaced.
// The panel closes first, so it returns focus to the row before the next dialog opens.
async function switchFromPanel(node: ExecutionNode) {
  openedId.value = null
  await nextTick()
  switchBackend(node)
}

// The last step of a guided switch, once the replacement's setup is done or skipped.
function offerRetirement(node: string) {
  if (replacement?.next !== node)
    return
  const previous = nodes.value.find(item => item.id === replacement!.previous && !item.revoked)
  const next = nodes.value.find(item => item.id === node)
  replacement = null
  if (previous && next)
    retiring.value = { previous, next }
}

function retire() {
  const pair = retiring.value
  if (!pair)
    return
  return action(async () => {
    const result = await revokeNode(api, { nodeId: pair.previous.id, releasePlacements: true, discardWorkingFiles: true })
    analytics.track('node_deleted')
    retiring.value = null
    const released = result.releasedPlacements ?? 0
    notify(released ? `${pair.previous.name} revoked; ${released} ${released === 1 ? 'conversation returns' : 'conversations return'} to automatic placement` : `${pair.previous.name} revoked`)
  }, pair.previous.id)
}

function edit(node: ExecutionNode) {
  editing.value = JSON.parse(JSON.stringify(node))
  if (editing.value && node.capabilities.backend === 'native') {
    editing.value.nativeEnabled ??= false
    editing.value.nativeAccounts ??= []
  }

  tags.value = node.tags.join(', ')
  memoryGiB.value = +(node.limits.memoryMiB / 1024).toFixed(2)
  diskGiB.value = +(node.limits.diskMiB / 1024).toFixed(2)
}

function save() {
  const node = editing.value
  if (!node)
    return
  const limits = { cpu: node.limits.cpu, memoryMiB: Math.round(memoryGiB.value * 1024), diskMiB: Math.round(diskGiB.value * 1024) }
  return action(async () => {
    const configuration: NodeConfiguration = {
      revision: node.revision,
      name: node.name,
      tags: tags.value.split(',').map(tag => tag.trim()).filter(Boolean),
      limits,
      slots: node.slots ?? null,
      accepting: node.accepting,
      nativeEnabled: node.capabilities.backend === 'native' ? node.nativeEnabled : null,
      nativeAccounts: node.capabilities.backend === 'native' ? node.nativeAccounts : null,
      browserGpuDisabled: node.capabilities.backend === 'native' ? node.browserGpuDisabled : null,
      confirmNativeAdministration: node.capabilities.backend === 'native' && node.nativeModeRequest?.mode === 'administrator',
    }
    await updateNode(api, { nodeId: node.id, node: configuration })
    editing.value = null
    notify('Machine saved')
    if (grantAfterConfigure === node.id) {
      grantAfterConfigure = null
      grant(node)
    }
  }, node.id)
}

function closeEditor() {
  const node = editing.value
  editing.value = null
  const pending = grantAfterConfigure
  grantAfterConfigure = null
  if (node && pending === node.id)
    offerRetirement(node.id)
}

function closeGrants() {
  const node = granting.value
  granting.value = null
  if (node)
    offerRetirement(node.id)
}

// The last step of adding a machine: nothing is granted unless the owner picks agents here.
function grant(node: ExecutionNode) {
  granting.value = node
  granted.value = []
}

function releaseExclusive(node: ExecutionNode) {
  const reservation = node.exclusiveReservation
  if (!reservation)
    return
  return action(async () => {
    await releaseNodeReservation(api, { reservationId: reservation.id })
    notify('Exclusive release requested; suspended work resumes after confirmation')
  }, node.id)
}

function saveGrants() {
  const node = granting.value
  if (!node)
    return
  // `add` only grants the chosen agents: finishing never revokes one allowed meanwhile.
  const agentIds = granted.value.filter(agentId => !allowed(agentId) && !mismatch(agentId))
  return action(async () => {
    if (agentIds.length) {
      await api(`/nodes/${node.id}/agents`, { method: 'PUT', body: JSON.stringify({ agentIds, add: true, ...(node.nativeModeRequest?.mode === 'administrator' ? { confirmNativeAdministration: true } : {}) }) })
    }

    granting.value = null
    notify(`${node.name} is ready`)
    await refresh()
    offerRetirement(node.id)
  }, node.id)
}

const cleanup = ref<StaleDiskCleanup | null>(null)
const checkingCleanup = ref(false)
const reconnecting = ref(false)
const cleanupSummary = computed(() => {
  const result = cleanup.value
  if (!result)
    return 'Starting cleanup…'
  const counts = [`Freed ${formatMiB(result.freedMiB)}`, `${result.freed} deleted`, `${result.failed} refused`]
  if (result.retrying)
    counts.push(`${result.retrying} queued for retry`)
  return counts.join(' · ')
})
let cleanupController: AbortController | undefined
onBeforeUnmount(() => cleanupController?.abort())

let cleanupOpener: HTMLElement | undefined
let cleanupNodeId = ''

function askCleanup(node: ExecutionNode) {
  cleanupOpener = document.activeElement instanceof HTMLElement ? document.activeElement : undefined
  cleanupNodeId = node.id
  cleaning.value = node
}

/** A refresh may take the button away while its disks are freed: focus then stays on the machine it was about. */
function cleanupReturnFocus() {
  if (cleanupOpener?.isConnected)
    return undefined

  const place = opened.value ? '[data-machine-panel]' : `[data-node-id="${CSS.escape(cleanupNodeId)}"]`
  return document.querySelector<HTMLElement>(place) ?? machinesHeading.value
}

function closeCleanup() {
  cleanupController?.abort()
  checkingCleanup.value = false
  cleaning.value = null
}

async function freeStaleDisks() {
  const node = cleaning.value
  if (!node || busy.value || checkingCleanup.value)
    return

  const installation = state.installationId
  const account = state.accountId
  cleanupController = new AbortController()
  const { signal } = cleanupController
  const current = () => !signal.aborted && installation === state.installationId && account === state.accountId
  const query = { nodeId: node.id, operationId: crypto.randomUUID() }

  function request<T>(path: string, options: RequestInit) {
    return apiOnce<T>(path, { ...options, signal })
  }

  checkingCleanup.value = true
  cleanup.value = null
  reconnecting.value = false
  error.value = ''
  let starting = true
  let missing = 0
  try {
    while (current()) {
      try {
        const result = starting
          ? await deleteStaleDisks(apiOnce, { ...query, confirm: true })
          : await getStaleDiskCleanup(request, query)
        if (!current())
          return
        // An older installation can still return the synchronous summary.
        if (!result.operationId) {
          notify(`Freed ${formatMiB(result.freedMiB)} · ${result.failed} unconfirmed`)
          cleaning.value = null
          void load()
          return
        }

        if (result.operationId !== query.operationId)
          throw new ApiError('Unexpected cleanup operation.', 409)
        cleanup.value = result
        reconnecting.value = false
        if (result.pending === 0) {
          analytics.track('node_disks_cleaned', { freed: result.freed, refused: result.failed, retrying: result.retrying })
          notify(cleanupSummary.value)
          await new Promise(resolve => setTimeout(resolve, 1800))
          if (current()) {
            cleaning.value = null
            void load()
          }

          return
        }
      }
      catch (cause) {
        if (!current())
          return
        // The manager may have committed the batch before losing the response.
        // Recover by its client-generated ID, never by repeating the deletion.
        if (cause instanceof ApiError) {
          const awaitingCommit = !starting && cause.status === 404 && !cleanup.value && ++missing <= 3
          const unavailable = [0, 429, 502, 504].includes(cause.status)
            || (cause.status === 503 && (!starting || !cause.explained || cause.message.startsWith('Installation ')))
          if (!awaitingCommit && !unavailable)
            throw cause
        }

        reconnecting.value = true
      }

      starting = false
      await new Promise(resolve => setTimeout(resolve, reconnecting.value ? 2000 : 800))
    }
  }
  catch (cause) {
    error.value = (cause as Error).message || 'Could not confirm cleanup. Refresh the machine to check its disks.'
    errorNodeId.value = node.id
  }
  finally {
    if (signal === cleanupController?.signal) {
      checkingCleanup.value = false
      reconnecting.value = false
    }
  }
}

/** Why an agent cannot run on the node being granted: the server only accepts agents of its backend. */
function mismatch(agentId: string) {
  const agent = state.agents.find(item => item.id === agentId)
  const native = granting.value?.capabilities.backend === 'native'
  if (!agent || agent.access?.backend === 'auto' || (agent.access?.backend === 'native') === native)
    return ''
  return native ? 'Runs in a Firecracker VM: set it to native execution on its page first' : 'Uses native execution: only native machines can run it'
}

function allNodes(agentId: string) {
  if (granting.value?.nativeModeRequest?.mode === 'administrator' && !granting.value.nativeReviewedAgents?.includes(agentId))
    return false
  return (!mismatch(agentId) && state.agents.some(agent => agent.id === agentId && agent.access?.nodes === null))
    || (granting.value?.agents?.some(agent => agent.id === agentId && agent.allNodes) ?? false)
}

/** Already allowed on the node being granted, from its latest data, or on every node. */
function allowed(agentId: string) {
  if (granting.value?.nativeModeRequest?.mode === 'administrator' && !granting.value.nativeReviewedAgents?.includes(agentId))
    return false
  return allNodes(agentId) || (granting.value?.agents?.some(agent => agent.id === agentId) ?? false)
}

function agentNames(ids: string[]) {
  return ids.map(id => state.agents.find(agent => agent.id === id)?.name ?? (listKnown('agents') ? 'Removed agent' : 'an agent not known yet')).join(', ')
}

function configureRecovery() {
  return action(async () => {
    recovery.value = await getNodeRuntimeSettings(api, {})
  })
}

function saveRecovery() {
  const settings = recovery.value
  if (!settings)
    return
  return action(async () => {
    await saveNodeRuntimeSettings(api, settings)
    analytics.track('node_updated')
    recovery.value = null
  })
}

function revoke() {
  const node = revoking.value
  if (!node)
    return
  return action(async () => {
    await revokeNode(api, { nodeId: node.id, releasePlacements: false, discardWorkingFiles: true })
    analytics.track('node_deleted')
    // The revoked row leaves the list: once the panel is gone, the dialog returns focus to the list.
    if (openedId.value === node.id) {
      openedId.value = null
      await nextTick()
    }

    revoking.value = null
  }, node.id)
}
</script>

<template>
  <div>
    <header class="page-heading mb-[27px] flex flex-wrap items-center justify-between gap-x-5 gap-y-3 phone:mb-[21px]">
      <div class="min-w-0 flex-1 basis-60">
        <h1>Machines</h1>
        <p class="mt-2 text-sm! text-muted">
          <span class="phone:hidden">Where your agents work. </span><span v-if="loaded" data-testid="fleet-summary">{{ fleetLine }}<strong v-if="summary.attention" class="font-semibold text-danger phone:whitespace-nowrap"> · {{ summary.attention }} {{ summary.attention === 1 ? 'needs' : 'need' }} attention</strong></span>
        </p>
      </div>
      <div class="flex flex-wrap items-center gap-2.5 phone:w-full">
        <UiButton class="phone:flex-1" @click="configureRecovery">
          <Icon :name="Settings2" :size="16" />Runtime settings
        </UiButton>
        <UiButton variant="primary" class="phone:flex-1" @click="addMachine">
          <Icon :name="Plus" :size="17" />Add a machine
        </UiButton>
      </div>
    </header>
    <UiAlert v-if="pageError && !adding" class="mb-4">
      {{ pageError }}
    </UiAlert>
    <Modal
      v-if="adding"
      sheet
      :title="replacing ? `Switch ${replacing.name} to ${backendNames[enrollmentBackend]}` : 'Add a machine'"
      @close="adding = false"
    >
      <section class="node-form">
        <div class="flex items-start gap-1">
          <p class="text-sm text-muted">
            {{ replacing ? `Install the ${backendNames[enrollmentBackend]} runtime on ${replacing.name}. You revoke the old one after.` : 'Connect a trusted Linux or Windows machine.' }}
          </p>
          <UiHelp class="-my-0.5" :about="replacing ? 'Switching the runtime' : 'Adding a machine'" :text="enrollmentHelp" />
        </div>
        <UiAlert v-if="shownError">
          {{ shownError }}
        </UiAlert>
        <form class="mt-3 grid gap-3" @submit.prevent="enroll">
          <VirtualSelect
            v-if="!replacing"
            v-model="enrollmentOs"
            label="Operating system"
            :options="[
              { value: 'linux', label: 'Linux' },
              { value: 'windows', label: 'Windows' },
            ]"
          />
          <div v-if="enrollmentOs === 'windows'" class="flex items-start gap-1">
            <p class="text-sm text-power">
              For people you trust only: agents get administrator rights on the computer, without a VM.
            </p>
            <UiHelp class="-my-0.5" about="Windows" text="Windows only offers Native administrator: agents run directly on the computer. There is no protected mode. Requires Windows 10 (1809 or later), Windows 11 or Windows Server 2019 or later, on x86-64. Cairn’s managed browser and Antigravity are not available there yet." />
          </div>
          <VirtualSelect
            v-if="!replacing && enrollmentOs === 'linux'"
            v-model="enrollmentBackend"
            label="Execution backend"
            :options="[
              { value: 'firecracker', label: 'Firecracker VM' },
              { value: 'native', label: 'Native process · trusted people only' },
            ]"
          />
          <div v-if="enrollmentOs === 'linux' && enrollmentBackend === 'native'" class="flex items-start gap-1">
            <p class="text-sm text-muted">
              Weaker isolation than a VM. Linux x86-64 with systemd.
            </p>
            <UiHelp class="-my-0.5" about="Native process" text="Shares the host GPU through its installed drivers. Uses weaker isolation than a VM; heavy work can slow your desktop. Requires Linux x86-64 with systemd and a project-quota filesystem." />
          </div>
          <label>Machine name<input
            v-model="name"
            class="mt-1 block"
            maxlength="100"
            required
          ></label>
          <details class="text-sm" :open="managerUrl !== ''">
            <summary class="cursor-pointer text-muted">
              Connect directly instead
            </summary>
            <div class="relative mt-2">
              <label class="block">Direct manager address<input
                v-model="managerUrl"
                type="url"
                placeholder="https://manager.vpn.example:4310"
                aria-describedby="node-manager-address-help"
              ></label>
              <UiHelp
                id="node-manager-address-help"
                about="Direct manager address"
                corner
                text="Optional. A LAN or VPN address keeps machine traffic off Cairn’s servers even when the networks prevent a direct connection. Use HTTPS with a certificate trusted by the machine; HTTP is allowed only on loopback for local tests. This is the manager’s address, not the beacon app’s address."
              />
            </div>
          </details>
          <UiButton type="submit" :disabled="busy">
            Create enrollment code
          </UiButton>
        </form>
        <div v-if="enrollment" class="mt-4 grid gap-2">
          <template v-if="enrollment.installCommand">
            <p v-if="enrollment.os === 'windows'">
              <strong>1.</strong> On the Windows computer, open PowerShell with “Run as administrator” and run:
            </p>
            <p v-else>
              <strong>1.</strong> On the Linux machine ({{ enrollment.backend === 'native' ? 'x86-64 with Python 3, curl, systemd, and e2fsprogs' : 'x86-64 with KVM, Docker, curl and systemd' }}), run:
            </p>
            <code class="block break-all select-all" aria-label="Machine installation command">{{ enrollment.installCommand }}</code>
            <p><strong>2.</strong> When prompted, enter this single-use code. It expires {{ new Date(enrollment.expiresAt).toLocaleString() }}.</p>
          </template>
          <template v-else>
            <p>Assisted installation is unavailable: the manager has no pinned image for machines. Set <code>CAIRN_NODE_IMAGE</code> on the manager to the deployed image with its digest (<code>image@sha256:…</code>) and create a new code.</p>
            <template v-if="enrollmentCommand">
              <p>Meanwhile, on a machine with the matching <code>cairn</code> binary, run:</p>
              <code class="block break-all select-all" aria-label="Machine enrollment command">{{ enrollmentCommand }}</code>
              <p>Paste this single-use code, press Enter, then Ctrl+D to finish standard input. It expires {{ new Date(enrollment.expiresAt).toLocaleString() }}:</p>
            </template>
          </template>
          <code class="block break-all select-all" aria-label="Single-use enrollment code">{{ enrollment.code }}</code>
          <div class="flex items-start gap-1">
            <p class="text-sm text-muted">
              <strong>3.</strong> This page continues once it connects.
            </p>
            <UiHelp class="-my-0.5" about="Step 3" :text="enrollment.backend === 'native' ? 'This page detects the machine once it connects, opens its configuration to enable native execution and choose trusted people, then asks which agents may use it.' : 'This page detects the machine once it connects and asks which agents may use it, as the last step.'" />
          </div>
          <div>
            <UiButton variant="default" @click="enrollment = null">
              Hide code
            </UiButton>
          </div>
        </div>
      </section>
    </Modal>
    <section aria-labelledby="machines-heading">
      <h2
        id="machines-heading"
        ref="machinesHeading"
        class="sr-only focus:not-sr-only focus:mb-3! focus:text-sm! focus:font-semibold!"
        tabindex="-1"
      >
        Your machines
      </h2>
      <ul
        v-if="visible.length"
        ref="machineList"
        aria-label="Machines"
        class="grid grid-cols-1 gap-4"
      >
        <li v-for="node in visible" :key="node.id" class="min-w-0">
          <MachineCard
            :node="node"
            :clock="clock"
            :runner="runner"
            :unready="unready"
            :selected="node.id === openedId"
            @open="openNode(node)"
            @clean="askCleanup(node)"
          />
        </li>
      </ul>
      <p v-else-if="!loaded && !shownError" class="py-6 text-muted" role="status">
        Loading machines…
      </p>
      <Empty
        v-else-if="loaded"
        :title="revoked.length ? 'No active machine' : 'No machine yet'"
        :description="revoked.length ? 'Revoked machines are hidden.' : 'Add one to run your agents’ conversations on it.'"
      />
    </section>
    <UiButton
      v-if="revoked.length"
      class="mt-4"
      size="small"
      variant="default"
      @click="showRevoked = !showRevoked"
    >
      {{ showRevoked ? 'Hide revoked machines' : `Show revoked machines (${revoked.length})` }}
    </UiButton>
    <NodeDetail
      v-if="opened"
      :key="opened.id"
      :node="opened"
      :clock="clock"
      :runner="runner"
      :unready="unready"
      :return-focus="visible.some(node => node.id === opened!.id) ? undefined : machinesHeading"
      :busy="busy"
      :error="errorNodeId === opened.id ? error : ''"
      :refresh-error="refreshError"
      @close="openedId = null"
      @changed="load"
      @configure="edit(opened)"
      @grant="grant(opened)"
      @clean="askCleanup(opened)"
      @release="releaseExclusive(opened)"
      @switch="switchFromPanel(opened)"
      @revoke="revoking = opened"
    />
    <Modal
      v-if="recovery"
      sheet
      title="Machine runtime delays"
      @close="recovery = null"
    >
      <form class="node-form" @submit.prevent="saveRecovery">
        <div class="relative min-w-0">
          <fieldset class="form-section">
            <legend>Timing &amp; capacity</legend><div class="form-grid">
              <label>Pause after disconnection (seconds)<input
                v-model.number="recovery.disconnectTimeoutSeconds"
                class="mt-1 block"
                type="number"
                min="10"
                max="300"
                required
              ></label>
              <label>Shutdown preparation limit (seconds)<input
                v-model.number="recovery.shutdownTimeoutSeconds"
                class="mt-1 block"
                type="number"
                min="30"
                max="300"
                required
              ></label>
            </div>
          </fieldset>
          <UiHelp
            class="rounded-full bg-raised"
            about="Timing & capacity"
            text="How long a machine may continue after losing contact, and how long it has to stop. Working files stay on their machine."
            corner
          />
        </div>
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <UiButton type="submit" :disabled="busy">
          Save
        </UiButton>
      </form>
    </Modal>
    <Modal
      v-if="granting"
      sheet
      :title="`Who can use “${granting.name}”?`"
      @close="closeGrants"
    >
      <form class="node-form" @submit.prevent="saveGrants">
        <div class="flex items-center gap-1">
          <h3 class="text-[13px]! font-semibold">
            Agents
          </h3>
          <UiHelp about="Agents" :text="grantHelp" />
        </div>
        <p v-if="granting.nativeModeRequest?.mode === 'administrator'" class="text-power">
          Granting access here gives these agents {{ isWindowsNode(granting) ? 'administrator rights' : 'unrestricted passwordless sudo' }} on the real host. Every trusted person may direct them to administer this machine. {{ isWindowsNode(granting) ? 'An administrator' : 'Root' }} can read local credentials and defeat cooperative limits. Saving confirms this access.
        </p>
        <ResourceListStatus kind="agents" />
        <label v-for="agent in state.agents" :key="agent.id" class="access-row">
          <input
            v-if="mismatch(agent.id)"
            type="checkbox"
            disabled
          >
          <input
            v-else-if="allowed(agent.id)"
            type="checkbox"
            checked
            disabled
          >
          <input
            v-else
            v-model="granted"
            type="checkbox"
            :value="agent.id"
          >
          <span class="min-w-0">{{ agent.name }}<span v-if="mismatch(agent.id)" class="block text-xs text-muted">{{ mismatch(agent.id) }}</span><span v-else-if="allNodes(agent.id)" class="block text-xs text-muted">Allowed on all machines</span><span v-else-if="allowed(agent.id)" class="block text-xs text-muted">Already allowed on this machine</span></span>
        </label>
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <div class="flex justify-end gap-2.5">
          <UiButton :disabled="busy" @click="closeGrants">
            Later
          </UiButton>
          <UiButton type="submit" variant="primary" :disabled="busy">
            Finish
          </UiButton>
        </div>
      </form>
    </Modal>
    <Modal
      v-if="cleaning"
      sheet
      :title="`Free old disks on ${cleaning.name}`"
      :return-focus="cleanupReturnFocus"
      @close="closeCleanup"
    >
      <div
        v-if="checkingCleanup"
        class="node-form"
        role="status"
        aria-live="polite"
      >
        <p v-if="cleanup" class="font-medium">
          {{ cleanup.pending ? `Processed ${cleanup.total - cleanup.pending} of ${cleanup.total} disks` : 'Cleanup complete' }}
        </p>
        <progress
          v-if="cleanup?.total"
          class="w-full"
          aria-label="Disks processed"
          :value="cleanup.total - cleanup.pending"
          :max="cleanup.total"
        />
        <p>{{ cleanupSummary }}</p>
        <p v-if="reconnecting" class="text-sm text-muted">
          Reconnecting to check progress. You don’t need to submit again.
        </p>
      </div>
      <div v-else class="node-form">
        <div class="flex items-start gap-1">
          <p>These disks belong to conversations that were deleted or now run on another machine. Deleting them is permanent.</p>
          <UiHelp about="Old disks" text="Disks in use are kept. Cleanup retries when the machine reconnects." />
        </div>
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <div>
          <UiButton variant="danger" :disabled="busy" @click="freeStaleDisks">
            Delete {{ formatMiB(cleaning.staleDisks?.diskMiB || 0) }}
          </UiButton>
        </div>
      </div>
    </Modal>
    <Modal
      v-if="editing"
      sheet
      title="Configure machine"
      @close="closeEditor"
    >
      <form class="node-form" @submit.prevent="save">
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <label>Name<input
          v-model="editing.name"
          class="mt-1 block w-full"
          maxlength="100"
          required
        ></label>
        <label>Tags, separated by commas<input v-model="tags" class="mt-1 block w-full"></label>
        <fieldset v-if="editing.capabilities.backend === 'native'" class="form-section">
          <legend>Native execution</legend>
          <div class="mb-3 flex items-start gap-1">
            <p class="mb-0!">
              Only selected agents and people may run here.
            </p>
            <UiHelp class="-my-0.5" about="Native execution" text="Only selected native agents and trusted people may run here. Disabling native execution or removing a person stops affected work after its lease expires." />
          </div>
          <p v-if="editing.nativeModeRequest?.mode === 'administrator'" class="text-power">
            Every trusted person selected here may direct unrestricted host administration through admitted agents. Saving confirms this access.
          </p>
          <label class="access-row"><input v-model="editing.nativeEnabled" type="checkbox">Enable native execution</label>
          <template v-if="nativeCallers.length">
            <p id="native-trusted-people" class="mt-4 mb-2!">
              Trusted people
            </p>
            <div class="grid gap-2" role="group" aria-labelledby="native-trusted-people">
              <label v-for="person in nativeCallers" :key="person.id" class="access-row"><input v-model="editing.nativeAccounts" type="checkbox" :value="person.id"><span class="min-w-0 break-all">{{ person.email }}</span></label>
            </div>
          </template>
          <UiAlert v-if="callersError">
            {{ callersError }}
          </UiAlert>
          <p v-if="!nativeCallers.length" class="text-sm text-muted">
            No current people are available. Refresh the installation connection before granting access.
          </p>
          <div class="mt-4 flex items-center gap-1">
            <label class="access-row min-w-0 flex-1"><input
              v-model="editing.browserGpuDisabled"
              type="checkbox"
              :true-value="false"
              :false-value="true"
              aria-describedby="browser-gpu-help"
            >Use the graphics card for agent browsers</label>
            <UiHelp id="browser-gpu-help" about="Use the graphics card for agent browsers" text="Makes 3D pages much lighter on the processor. Without a usable card, browsers keep software rendering. Turn this off if a page displays incorrectly." />
          </div>
        </fieldset>
        <div class="relative min-w-0">
          <fieldset class="form-section">
            <legend>Slots and shared budgets</legend><div class="form-grid">
              <label>Execution slots<input
                v-model.number="editing.slots"
                class="mt-1 block"
                type="number"
                min="1"
                max="4096"
                required
              ></label>
              <label>Shared CPU budget<input
                v-model.number="editing.limits.cpu"
                class="mt-1 block"
                type="number"
                min="1"
                :max="editing.capabilities.cpu"
                required
              ></label>
              <label>Shared RAM budget (GiB)<input
                v-model.number="memoryGiB"
                class="mt-1 block"
                type="number"
                min="0.125"
                step="any"
                :max="editing.capabilities.memoryMiB / 1024"
                required
              ></label>
              <label>Shared disk budget (GiB)<input
                v-model.number="diskGiB"
                class="mt-1 block"
                type="number"
                min="0.125"
                step="any"
                :max="diskCapacity(editing) / 1024"
                required
              ></label>
            </div>
          </fieldset>
          <UiHelp
            class="rounded-full bg-raised"
            about="Slots and shared budgets"
            text="All slots share these budgets. Resources are used on demand."
            corner
          />
        </div>
        <p class="text-sm text-muted">
          Detected on this machine: {{ editing.capabilities.cpu }} CPU · {{ formatMiB(editing.capabilities.memoryMiB) }} RAM · {{ formatMiB(diskCapacity(editing)) }} disk ({{ formatMiB(editing.capabilities.diskMiB) }} free).
        </p>
        <label class="access-row"><input v-model="editing.accepting" type="checkbox">Accept new work</label>
        <section class="form-section grid gap-1.5 text-sm" aria-label="Agents">
          <div class="flex items-center gap-1">
            <h3 class="text-[13px]! font-semibold">
              Agents <span class="text-xs font-normal text-muted">read-only</span>
            </h3>
            <UiHelp about="Agents" text="Access is set on each agent’s page." />
          </div>
          <p>{{ editing.agents?.length ? `${editing.agents.length} ${editing.agents.length === 1 ? 'agent can' : 'agents can'} run here: ${editing.agents.map(agent => agent.name).join(', ')}` : 'No agent can run here yet.' }}</p>
          <p v-if="editing.exclusiveAgents?.length">
            {{ editing.exclusiveAgents.length }} can reserve it exclusively: {{ agentNames(editing.exclusiveAgents) }}
          </p>
          <p class="text-xs">
            <RouterLink to="/agents" class="text-accent hover:underline phone:-my-3.5 phone:py-3.5">
              Manage access from the agents ›
            </RouterLink>
          </p>
        </section>
        <UiButton type="submit" :disabled="busy">
          Save
        </UiButton>
      </form>
    </Modal>
    <Modal
      v-if="revoking"
      sheet
      title="Revoke machine"
      :return-focus="opened ? undefined : machinesHeading"
      @close="revoking = null"
    >
      <div class="node-form">
        <p>{{ revoking.name }} will immediately lose access to the master, and agents lose their permission to use it.</p>
        <p>The working files of every conversation on this machine will be lost. Their history, attachments and artifacts are kept.</p>
        <p>Their environments expire. The next message starts an empty environment on an authorized machine. Conversations fixed to this machine wait until their placement changes.</p>
        <div class="flex items-start gap-1">
          <p>Files stored on the machine are not deleted. To uninstall it, run on the machine{{ isWindowsNode(revoking) ? ', in PowerShell opened as administrator' : '' }}:</p>
          <UiHelp v-if="revoking.capabilities.backend === 'native' && !isWindowsNode(revoking)" about="Uninstalling the machine" :text="mountedHelp" />
        </div>
        <code class="block break-all select-all">{{ uninstallCommand(revoking) }}</code>
        <p class="text-sm text-muted">
          Removing these directories also deletes the local conversation disks kept on that machine.
        </p>
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <div>
          <UiButton variant="danger" :disabled="busy" @click="revoke">
            Revoke machine
          </UiButton>
        </div>
      </div>
    </Modal>
    <Modal
      v-if="retiring"
      sheet
      :title="`Retire the previous ${backendNames[nodeBackend(retiring.previous)]} runtime?`"
      @close="retiring = null"
    >
      <div class="node-form">
        <div class="flex items-start gap-1">
          <p>{{ retiring.next.name }} is ready. Revoke its previous {{ backendNames[nodeBackend(retiring.previous)] }} runtime to finish the switch.</p>
          <UiHelp about="Finishing the switch" :text="`${retiring.next.name} now runs with the ${backendNames[nodeBackend(retiring.next)]} runtime. Revoke ${retiring.previous.name}, its previous ${backendNames[nodeBackend(retiring.previous)]} runtime, to finish the switch: it loses access to the master, and agents lose their permission to use it.`" />
        </div>
        <p v-if="retiring.previous.agents?.some(agent => !agent.allNodes)">
          Agents allowed on the previous runtime: {{ retiring.previous.agents.filter(agent => !agent.allNodes).map(agent => agent.name).join(', ') }}. To run them on the new one, set them to {{ backendNames[nodeBackend(retiring.next)] }} on their page and allow it.
          <RouterLink to="/agents" class="text-accent hover:underline phone:-my-3.5 phone:py-3.5">
            Open agents ›
          </RouterLink>
        </p>
        <p>Conversations fixed to or preferring the previous runtime return to automatic placement. Conversations keep their execution backend: their next environments start on other {{ backendNames[nodeBackend(retiring.previous)] }} machines.</p>
        <p>The working files of every conversation on the previous runtime will be lost. Their history, attachments and artifacts are kept.</p>
        <p>Their environments expire. The next message starts an empty environment.</p>
        <div class="flex items-start gap-1">
          <p>Then uninstall the previous runtime on the machine:</p>
          <UiHelp v-if="nodeBackend(retiring.previous) === 'native' && !isWindowsNode(retiring.previous)" about="Uninstalling the previous runtime" :text="mountedHelp" />
        </div>
        <code class="block break-all select-all" aria-label="Previous runtime uninstall command">{{ uninstallCommand(retiring.previous) }}</code>
        <p class="text-sm text-muted">
          Removing these directories also deletes the local conversation disks kept for the previous runtime.
        </p>
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <div class="flex flex-wrap justify-end gap-2.5">
          <UiButton :disabled="busy" @click="retiring = null">
            Keep both for now
          </UiButton>
          <UiButton variant="danger" :disabled="busy" @click="retire">
            Revoke previous runtime
          </UiButton>
        </div>
      </div>
    </Modal>
  </div>
</template>

<style scoped>
.node-form { display: grid; gap: 20px; padding: 24px; }
.node-form label:not(.access-row) { display: grid; gap: 6px; font-size: 12px; color: var(--color-muted); }
.node-form input:not([type=checkbox]) { width: 100%; min-width: 0; color: var(--color-ink); }
.node-form code { border: 1px solid var(--color-line); padding: 14px; background: var(--color-inset); border-radius: 10px; font-size: 12px; }
.form-section { border-top: 1px solid var(--color-line); padding-top: 16px; }
.form-section legend { font-size: 13px; font-weight: 600; padding-right: 10px; }
.form-section p { color: var(--color-muted); font-size: 12px; margin-bottom: 12px; }
.form-grid { display: grid; grid-template-columns: repeat(2,minmax(0,1fr)); gap: 16px; }
.access-row { display: flex; flex-direction: row; align-items: center; gap: 12px; border: 1px solid var(--color-line); background: var(--color-inset); border-radius: 10px; padding: 14px; font-size: 13px; color: var(--color-ink); }
.access-row input { width: 16px; height: 16px; flex-shrink: 0; margin: 0; }
@media (max-width: 640px) { .node-form { padding: 20px; } .form-grid { grid-template-columns: 1fr; } }
</style>
