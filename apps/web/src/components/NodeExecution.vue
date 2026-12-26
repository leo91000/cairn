<script setup lang="ts">
import type { ConversationExecution } from '../../../../packages/contracts/contracts'
import type { ExecutionNode } from '../../../../packages/contracts/nodes'
import type { Placement } from '../placement'
import {
  computed,
  nextTick,
  onUnmounted,
  ref,
  watch,
} from 'vue'
import { configureConversationPlacement } from '../../../../packages/contracts/generated/configureConversationPlacement'
import { moveConversationToNode } from '../../../../packages/contracts/generated/moveConversationToNode'
import {
  formatBytes,
  LOCAL_NODE_ID,
  nativeModeLabel,
} from '../../../../packages/contracts/nodes'
import { analytics } from '../analytics'
import { api } from '../api'
import {
  Check,
  LoaderCircle,
  Server,
  TriangleAlert,
  X,
} from '../icons'
import { loadPlacement } from '../placement'
import BackendMigration from './BackendMigration.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import UiSegments from './UiSegments.vue'
import VirtualSelect from './VirtualSelect.vue'

type Mode = 'automatic' | 'preferred' | 'fixed'

const props = withDefaults(defineProps<{
  run: ConversationExecution
  /** `attention` shows the chip only while the node needs attention or is changing; routine sync stays in the menu. */
  variant?: 'chip' | 'attention' | 'panel'
  /** The visible control that takes focus when neither the opener nor the chip can. */
  fallbackFocus?: () => HTMLElement | undefined
}>(), { variant: 'chip' })
// Lets hosts drop the row around the chip while it renders nothing.
const emit = defineEmits<{ relevance: [relevant: boolean] }>()
const nodes = ref<ExecutionNode[]>([])
const nodeOptions = computed(() => nodes.value.map(node => ({ value: node.id, label: node.name })))
const labels: Record<string, string> = {
  'waiting-for-node': 'Waiting for a compatible machine',
  'updating': 'Updating the machine',
}
const storageLabels: Record<string, string> = {
  'disk-space': 'Paused until disk space is available',
  'storage-observation': 'Paused until storage can be checked; resumes automatically',
}
const storageShort: Record<string, string> = {
  'disk-space': 'Disk full',
  'storage-observation': 'Checking storage',
}
const modes: { value: Mode, label: string }[] = [{ value: 'automatic', label: 'Automatic' }, { value: 'preferred', label: 'Prefer a machine' }, { value: 'fixed', label: 'Fix to a machine' }]
const modeHelp: Record<Mode, string> = { automatic: 'Any free machine.', preferred: 'Falls back to another machine.', fixed: 'Waits for this machine.' }
const placementHelp = [
  'Automatic: picks an authorized machine with a free slot and shared resource headroom.',
  'Prefer a machine: uses this machine when it is available, otherwise fails over to another.',
  'Fix to a machine: waits for this machine; no automatic failover.',
].join('\n\n')
const node = computed(() => nodes.value.find(node => node.id === props.run.nodeId))
const privilegeError = ref('')
const privilegeNotice = computed(() => {
  if (node.value?.nativeModeStatus === 'failed')
    return 'Machine privilege change failed; current privileges are unconfirmed. New placements are blocked.'
  if (node.value?.nativeModeStatus === 'pending')
    return 'Machine privilege change in progress; current privileges are unconfirmed. New placements are blocked.'
  if (node.value?.nativeModeStatus === 'applied')
    return `Confirmed machine mode: ${nativeModeLabel(node.value.nativeModeObserved?.mode ?? node.value.nativeModeRequest?.mode ?? 'protected')}`
  return ''
})
const nodeName = computed(() => node.value?.name || (props.run.nodeId === LOCAL_NODE_ID ? 'Master runner' : 'Unknown machine'))
const selection = ref('')
const mode = ref<Mode>('automatic')
const savedPlacement = ref({ mode: 'automatic' as Mode, selection: '' })
const destination = ref('')
const busy = ref(false)
const loaded = ref(false)
const error = ref('')
const saved = ref('')
const open = ref(false)
const moving = ref(false)
const chip = ref<HTMLButtonElement>()
// Where focus returns when the panel was opened from elsewhere, such as the conversation menu.
const opener = ref<HTMLElement>()
const panel = ref<HTMLElement>()
const host = ref<HTMLElement>()
const position = ref<Record<string, string>>({ left: '16px', top: '80px', maxHeight: 'calc(100dvh - 96px)' })
const sheet = ref(false)
// With only the master runner there is nothing to choose, so stay out of the way unless something happens.
const relevant = computed(() => (!!props.run.nodeId && props.run.nodeId !== LOCAL_NODE_ID)
  || props.run.storage?.mode === 'vm-image'
  || nodes.value.some(candidate => !candidate.local)
  || !!error.value
  || (props.run.status === 'running' && !!props.run.suspendedByExclusive)
  || !!(props.run.nodeState || props.run.capacityWaitUntil))
watch(relevant, value => emit('relevance', value), { immediate: true })
const destinations = computed(() => nodes.value.filter(candidate => candidate.id !== props.run.nodeId))
const destinationOptions = computed(() => destinations.value.map(node => ({ value: node.id, label: `${node.name} · ${node.capabilities.backend === 'native' ? 'Native' : 'Firecracker VM'}` })))
const canMove = computed(() => !busy.value && !!destination.value && destination.value !== props.run.nodeId)
const changed = computed(() => mode.value !== savedPlacement.value.mode || (mode.value !== 'automatic' && selection.value !== savedPlacement.value.selection))
const localBytes = computed(() => props.run.storage?.localBytes)
// The chip carries one state: the most serious thing going on.
const status = computed((): { tone: 'warn' | 'busy' | 'ok' | 'idle', label: string } => {
  const run = props.run
  const waiting = run.storage?.waitingFor
  if (waiting)
    return { tone: 'warn', label: storageShort[waiting] || waiting }
  // The attention chip names the node's own cause: the header already names a suspension.
  if (run.status === 'running' && run.suspendedByExclusive && props.variant === 'chip')
    return { tone: 'busy', label: 'Suspended for exclusive work' }
  if (run.nodeState)
    return { tone: 'busy', label: labels[run.nodeState] || run.nodeState }
  if (run.capacityWaitUntil)
    return { tone: 'warn', label: 'Waiting for capacity' }
  return { tone: 'idle', label: 'Local disk' }
})
// Failures, waits and node changes interrupt the work; local disk usage is routine.
// An exclusive suspension is the conversation's own status, which the header already names.
const attention = computed(() => {
  const run = props.run
  return relevant.value && !!(run.storage?.waitingFor || run.capacityWaitUntil || run.nodeState)
})
// A chip whose panel is open stays until it closes, so focus can return to it.
// The first placement answered, or failed: either way the node's state is known for now.
const settled = computed(() => loaded.value || !!error.value)
const showChip = computed(() => props.variant === 'chip' || (props.variant === 'attention' && attention.value) || (open.value && !opener.value && !host.value))
// A focused chip that goes away hands focus on instead of dropping it to the page.
watch(showChip, async (shown) => {
  if (shown || !chip.value || document.activeElement !== chip.value)
    return
  await nextTick()
  props.fallbackFocus?.()?.focus()
})
const chipTone = {
  warn: 'border-warning/40 bg-warning-surface text-warning',
  busy: 'border-line bg-inset text-accent',
  ok: 'border-line bg-inset text-muted',
  idle: 'border-line bg-inset text-muted',
}

function applyPlacement(value: Placement) {
  nodes.value = value.nodes
  mode.value = value.pinnedNodeId ? 'fixed' : value.preferredNodeId ? 'preferred' : 'automatic'
  selection.value = value.pinnedNodeId || value.preferredNodeId || props.run.nodeId || ''
  savedPlacement.value = { mode: mode.value, selection: selection.value }
  loaded.value = true
}

watch(() => props.run.chatId, async (chatId, _, onCleanup) => {
  let cancelled = false
  onCleanup(() => {
    cancelled = true
  })
  error.value = ''
  saved.value = ''
  loaded.value = false
  open.value = false
  moving.value = false
  try {
    const value = await loadPlacement(chatId)
    if (cancelled)
      return
    applyPlacement(value)
    destination.value = destinations.value[0]?.id || ''
  }
  catch (e) {
    if (!cancelled)
      error.value = e instanceof Error ? e.message : 'Unable to load placement'
  }
}, { immediate: true })

watch([open, () => props.run.chatId, () => props.run.executionBackend], ([isOpen, chatId, backend], _, onCleanup) => {
  if (!isOpen || backend !== 'native')
    return
  let cancelled = false
  let timer: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => {
    cancelled = true
    if (timer)
      clearTimeout(timer)
  })

  async function refreshPrivileges() {
    try {
      const value = await loadPlacement(chatId)
      if (!cancelled) {
        // Refresh observation without overwriting an unsaved placement choice.
        nodes.value = value.nodes
        privilegeError.value = ''
      }
    }
    catch {
      if (!cancelled)
        privilegeError.value = 'Unable to confirm the machine’s current privilege state.'
    }

    if (!cancelled)
      timer = setTimeout(refreshPrivileges, 3000)
  }

  void refreshPrivileges()
})

async function request(operation: () => Promise<void>) {
  busy.value = true
  error.value = ''
  saved.value = ''
  try {
    await operation()
  }
  catch (e) { error.value = e instanceof Error ? e.message : 'Unable to update placement' }
  finally { busy.value = false }
}

function savePreference() {
  // Saving disables the whole fieldset. Keep Escape inside the embedded panel.
  if (host.value)
    panel.value?.focus({ preventScroll: true })

  const desired = { mode: mode.value, selection: selection.value }
  return request(async () => {
    await configureConversationPlacement(api, { chatId: props.run.chatId, selection: { pinnedNodeId: mode.value === 'fixed' ? selection.value : null, preferredNodeId: mode.value === 'preferred' ? selection.value : null } })
    savedPlacement.value = desired
    saved.value = 'Preference saved. It applies the next time this conversation starts or recovers.'
  })
}

function move() {
  return request(async () => {
    await moveConversationToNode(api, {
      chatId: props.run.chatId,
      nodeId: destination.value,
      discardWorkingFiles: !props.run.environmentExpired,
    })
    analytics.track('conversation_node_changed')
    moving.value = false
    saved.value = 'Move requested.'
  })
}

function close(returnFocus = false) {
  if (panel.value instanceof HTMLDialogElement)
    panel.value.close()
  open.value = false
  if (returnFocus) {
    // A window crossing a breakpoint can hide the opener or the chip: focus the first one still shown.
    const chipStays = props.variant === 'chip' || (props.variant === 'attention' && attention.value)
    const target = [opener.value, chipStays ? chip.value : undefined].find(element => element?.isConnected && element.getClientRects().length)
      ?? props.fallbackFocus?.()
    target?.focus()
  }

  opener.value = undefined
}

function toggle() {
  if (open.value)
    close(true)
  else
    void show()
}

/** Opens the details, below `anchor` when given (the chip may be hidden), else below the chip. */
async function show(anchor?: HTMLElement) {
  if (open.value)
    return
  opener.value = anchor
  open.value = true
  await nextTick()
  // Phones open the details as a bottom sheet: the chip can sit low (in the Connection sheet),
  // where a panel hanging below it would be squeezed.
  sheet.value = window.matchMedia('(width <= 640px)').matches
  if (sheet.value) {
    position.value = {
      left: '0',
      right: '0',
      top: 'auto',
      bottom: '0',
      width: '100%',
      maxWidth: '100%',
      maxHeight: 'min(85dvh, calc(100dvh - 48px))',
    }
  }
  else {
    const rect = (anchor ?? chip.value)?.getBoundingClientRect()
    const top = Math.min((rect?.bottom ?? 60) + 8, window.innerHeight - 220)
    // An anchor at the end of the header aligns the panel's right edge with it.
    const left = anchor && rect ? rect.right - 400 : rect?.left ?? 16
    position.value = { maxHeight: `${window.innerHeight - top - 16}px`, left: `${Math.max(16, Math.min(left, window.innerWidth - 416))}px`, top: `${top}px` }
  }

  if (panel.value instanceof HTMLDialogElement)
    panel.value.showModal()
  panel.value?.focus()
  await refreshPlacement()
}

function embed(target?: HTMLElement) {
  host.value = target
  open.value = !!target
  if (target)
    void refreshPlacement()
  else
    moving.value = false
}

async function refreshPlacement() {
  if (!changed.value && !busy.value) {
    const chatId = props.run.chatId
    loaded.value = false
    try {
      const value = await loadPlacement(chatId)
      if (props.run.chatId !== chatId)
        return
      applyPlacement(value)
      error.value = ''
    }
    catch (e) {
      if (props.run.chatId === chatId)
        error.value = e instanceof Error ? e.message : 'Unable to load placement'
    }
  }
}

function resized() {
  if (open.value && !moving.value && !host.value)
    close(true)
}

window.addEventListener('resize', resized)
defineExpose({
  embed,
  show,
  relevant,
  nodeName,
  status,
  attention,
  settled,
})
onUnmounted(() => {
  window.removeEventListener('resize', resized)
})
</script>

<template>
  <div v-if="relevant" :class="showChip ? (variant === 'chip' ? 'relative inline-flex min-w-0 max-w-full' : 'relative inline-flex min-w-0 max-w-[35%]') : 'hidden'" @keydown.esc.stop="close(true)">
    <button
      v-if="showChip"
      ref="chip"
      type="button"
      class="flex min-w-0 max-w-full items-center gap-1.5 rounded-full border py-0.5 pr-2.5 pl-2 text-[11px] leading-5 transition-colors hover:border-control hover:text-ink"
      :class="chipTone[status.tone]"
      aria-haspopup="dialog"
      :aria-expanded="open"
      :aria-label="variant === 'attention' ? `Execution machine: ${status.label}` : 'Execution machine'"
      @click="toggle"
    >
      <Icon :name="Server" :size="13" class="shrink-0" />
      <span v-if="variant === 'chip'" class="truncate">{{ nodeName }}</span>
      <template v-if="status.label">
        <span v-if="variant === 'chip'" aria-hidden="true" class="opacity-40">|</span>
        <Icon
          v-if="status.tone === 'busy'"
          :name="LoaderCircle"
          :size="12"
          class="shrink-0 animate-spin motion-reduce:animate-none"
        />
        <Icon
          v-else-if="status.tone === 'warn'"
          :name="TriangleAlert"
          :size="12"
          class="shrink-0"
        />
        <Icon
          v-else-if="status.tone === 'ok'"
          :name="Check"
          :size="12"
          class="shrink-0"
        />
        <!-- The attention chip appears already filled: the header's own live region announces it. -->
        <span :role="variant === 'chip' ? 'status' : undefined" :class="variant === 'chip' ? 'whitespace-nowrap' : 'truncate'">{{ status.label }}</span>
      </template>
    </button>
    <Teleport :to="host ?? 'body'">
      <component
        :is="host ? 'section' : 'dialog'"
        v-if="open"
        ref="panel"
        :style="host ? undefined : position"
        aria-label="Execution machine"
        tabindex="-1"
        class="text-xs text-muted outline-none"
        :class="host ? 'wrap-anywhere' : ['fixed m-0 max-h-[calc(100dvh-160px)] w-[min(400px,calc(100vw-32px))] overflow-auto border border-control bg-raised p-4 shadow-lift', sheet ? 'rounded-t-card border-b-0 pb-[max(16px,env(safe-area-inset-bottom))]' : 'rounded-card']"
        @cancel.prevent="close(true)"
        @click="!host && ($event.target === panel) && close(true)"
      >
        <section class="flex items-start justify-between gap-3">
          <div class="min-w-0">
            <h2 class="m-0! text-sm! font-semibold text-ink">
              {{ nodeName }}
            </h2>
            <p class="m-0! mt-0.5!">
              <template v-if="run.executionBackend === 'native'">
                Last execution: {{ nativeModeLabel(run.nativeMode?.mode ?? 'protected') }} · shared host GPU{{ run.storage?.mode === 'native' ? ' · checkpoints between turns' : '' }}
              </template>
              <template v-else-if="run.storage?.mode === 'vm-image'">
                Local VM disk image
              </template>
            </p>
            <p v-if="run.executionBackend === 'native' && (privilegeNotice || privilegeError)" role="status" class="m-0! mt-1!">
              {{ privilegeError || privilegeNotice }}
            </p>
            <p v-if="savedPlacement.mode === 'fixed'" class="m-0! mt-0.5!">
              Fixed machine; automatic failover disabled
            </p>
          </div>
          <div class="flex items-center gap-1">
            <UiButton
              v-if="destinations.length"
              size="small"
              :aria-expanded="moving"
              @click="moving = true"
            >
              Move…
            </UiButton><button
              v-if="!host"
              type="button"
              class="rounded-lg p-2 hover:bg-hover"
              aria-label="Close execution details"
              @click="close(true)"
            >
              <Icon :name="X" :size="16" />
            </button>
          </div>
        </section>

        <BackendMigration :key="run.chatId" :chat-id="run.chatId" @completed="loadPlacement(run.chatId).then(applyPlacement)" />
        <section class="mt-3 border-t border-line pt-3">
          <div class="flex items-center justify-between gap-3">
            <h3 class="m-0! text-xs! font-semibold text-ink">
              Local workspace storage
            </h3>
            <span v-if="status.label" :class="status.tone === 'warn' ? 'text-warning' : status.tone === 'busy' ? 'text-accent' : ''">{{ status.label }}</span>
          </div>
          <p v-if="localBytes !== undefined" class="m-0! mt-1.5!">
            {{ formatBytes(localBytes) }} on this machine
          </p>
          <p v-if="run.storage?.waitingFor" class="m-0! mt-1.5! text-warning">
            {{ storageLabels[run.storage.waitingFor] || run.storage.waitingFor }}.
          </p>
          <p v-if="run.nodeState" class="m-0! mt-1.5!">
            {{ labels[run.nodeState] || run.nodeState }}
          </p>
          <div v-if="run.status === 'running' && run.suspendedByExclusive" role="status" class="mt-2 rounded-lg border border-line p-2">
            <p>Suspended for exclusive work: {{ run.suspendedByExclusive.reason }}</p>
            <div v-if="run.suspendedByExclusive.expiresAt" class="flex items-center gap-1">
              <p>Ends at {{ new Date(run.suspendedByExclusive.expiresAt).toLocaleTimeString() }}, then resumes.</p>
              <UiHelp about="Suspended for exclusive work" text="The reservation ends at this time. Work resumes automatically after release when its other pauses are cleared." />
            </div>
            <RouterLink :to="`/chats/${run.suspendedByExclusive.ownerChatId}`">
              View reservation owner
            </RouterLink>
          </div>
          <p v-if="run.capacityWaitUntil" class="m-0! mt-1.5!">
            Waiting for capacity until {{ new Date(run.capacityWaitUntil).toLocaleString() }}.
          </p>
        </section>

        <div class="mt-3 border-t border-line pt-3">
          <div class="relative">
            <fieldset :disabled="busy || !loaded">
              <legend class="float-left mb-2 w-full text-xs font-semibold text-ink">
                Next start runs on
              </legend>
              <div
                v-if="host"
                role="group"
                aria-label="Placement"
                class="clear-both space-y-1"
              >
                <button
                  v-for="option in modes"
                  :key="option.value"
                  type="button"
                  :aria-label="option.label"
                  :aria-pressed="mode === option.value"
                  class="flex w-full items-center gap-3 rounded-xl px-3 py-2 text-left hover:bg-hover"
                  :class="mode === option.value && 'bg-soft'"
                  @click="mode = option.value"
                >
                  <span class="size-4 shrink-0 rounded-full" :class="mode === option.value ? 'border-5 border-accent' : 'border border-control'" />
                  <span>
                    <span class="block text-sm font-medium text-ink">{{ option.label }}</span>
                    {{ modeHelp[option.value] }}
                  </span>
                </button>
              </div>
              <UiSegments
                v-else
                v-model="mode"
                label="Placement"
                :options="modes"
                stretch
                class="rounded-lg border border-line bg-inset p-0.5"
              />
              <VirtualSelect
                v-if="mode !== 'automatic'"
                v-model="selection"
                label="Machine"
                :options="nodeOptions"
                placeholder="Select a machine"
                :disabled="busy || !loaded"
                compact
                hide-label
                class="mt-2 w-full!"
              />
              <p class="m-0! mt-2!">
                <template v-if="!host">
                  {{ modeHelp[mode] }}
                </template> This does not move the conversation now.
              </p>
              <div class="mt-3 flex justify-end">
                <UiButton
                  size="small"
                  variant="primary"
                  :disabled="!loaded || busy || !changed || (mode !== 'automatic' && !selection)"
                  @click="savePreference"
                >
                  Save preference
                </UiButton>
              </div>
            </fieldset>
            <UiHelp about="Next start runs on" :text="placementHelp" corner />
          </div>
        </div>

        <p v-if="saved" role="status" class="m-0! mt-3!">
          {{ saved }}
        </p>
        <p v-if="error" role="alert" class="m-0! mt-3! text-coral">
          {{ error }}
        </p>
      </component>
    </Teleport>
    <Modal v-if="moving && destinations.length" title="Move to another machine" @close="moving = false">
      <form class="p-6 grid gap-4" @submit.prevent="move">
        <VirtualSelect
          v-model="destination"
          label="Destination"
          :options="destinationOptions"
          placeholder="Select a machine"
          :disabled="busy"
        />
        <p v-if="!run.environmentExpired" class="m-0! mt-2!">
          This conversation's working files will be lost. Its history, attachments and artifacts are kept.
        </p>
        <p v-if="run.environmentExpired">
          The previous environment expired. Choose the machine for its first admission.
        </p>
        <div v-else class="flex items-start gap-1">
          <p>The current turn stops and open questions close.</p>
          <UiHelp about="Moving to another machine" text="The current turn stops and open questions close. The next environment waits for capacity on this destination. A completed turn’s scheduled wait can resume there. If a turn stops with a pending wait, Cairn keeps that wait, its recorded results and queued messages until your next message." />
        </div>
        <div class="mt-3 flex justify-end">
          <UiButton size="small" :disabled="!canMove" type="submit">
            Move now
          </UiButton>
        </div>
        <p v-if="error" role="alert" class="text-coral">
          {{ error }}
        </p>
      </form>
    </Modal>
  </div>
</template>
