<script setup lang="ts">
import type { ExecutionNode, RunnerObservation, UnreadyObservations } from '../../../../packages/contracts/nodes'
import {
  computed,
  nextTick,
  ref,
  watch,
} from 'vue'
import {
  diskCapacity,
  formatBytes,
  formatMiB,
  freeSlots,
  nativeModeLabel,
  nodeDiagnostics,
  nodeHealth,
  runnerStale,
  slotCapacity,
  usedPercent,
} from '../../../../packages/contracts/nodes'
import { isWindowsNode, nodeBackend } from '../agent-access'
import { listKnown, state } from '../api'
import { chatList } from '../chat-list'
import { Server, Settings2 } from '../icons'
import { machineWork } from '../machine-work'
import { keepFocusOn } from '../navigation-focus'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import NativeNodeMode from './NativeNodeMode.vue'
import NodeHealthBadge from './NodeHealthBadge.vue'
import NodeMeter from './NodeMeter.vue'
import NodeStorage from './NodeStorage.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import UiSegments from './UiSegments.vue'

// Everything about one machine, in four sections: how it is doing, who may use it, its disks, and its settings.
// Editors and confirmations stay in their own dialogs, opened above this panel by the page.
// `clock` is the server time seen in the inventory (`fleetClock`).
const props = defineProps<{
  node: ExecutionNode
  busy: boolean
  error?: string
  // A failed inventory refresh: the panel's figures may be out of date.
  refreshError?: string
  clock?: number | null
  // Where focus goes when the panel closes, if its row is gone.
  returnFocus?: HTMLElement
  runner?: RunnerObservation | null
  unready?: UnreadyObservations | null
}>()
const emit = defineEmits<{
  close: []
  changed: []
  configure: []
  grant: []
  clean: []
  release: []
  switch: []
  revoke: []
}>()

type Section = 'overview' | 'access' | 'storage' | 'settings'

const section = ref<Section>('overview')
const content = ref<HTMLElement>()
const nativeHeading = ref<HTMLElement>()
const storageHeading = ref<HTMLElement>()

// Links that switch sections remove themselves: focus follows to where they lead.
async function openStorage() {
  section.value = 'storage'
  await nextTick()
  storageHeading.value?.focus()
}

async function reviewRequest() {
  section.value = 'access'
  await nextTick()
  nativeHeading.value?.focus()
}

const sections: { value: Section, label: string }[] = [
  { value: 'overview', label: 'Overview' },
  { value: 'access', label: 'Access' },
  { value: 'storage', label: 'Storage' },
  { value: 'settings', label: 'Settings' },
]
const health = computed(() => nodeHealth(props.node, Date.now(), props.clock ?? null, props.runner ?? null, props.unready ?? null))
// Offline or silent machines show their last report.
const live = computed(() => !['offline', 'revoked'].includes(health.value.state) && !runnerStale(props.node, props.clock ?? null, props.runner ?? null))
const conversations = computed(() => machineWork(props.node, chatList.value).conversations)

// A control that did its job disappears (old disks freed, reservation released): keep focus in the panel.
watch([() => props.node.staleDisks?.count, () => props.node.exclusiveReservation?.id, () => props.node.exclusiveReservation?.state], async () => {
  await nextTick()
  if (!content.value?.contains(document.activeElement) && (document.activeElement === document.body || !document.activeElement?.isConnected))
    content.value?.focus()
})
// So does the link of a conversation that leaves its slot; one that only moves keeps it.
watch(() => live.value ? conversations.value.map(item => item.chatId).join() : '', async () => {
  const held = content.value?.contains(document.activeElement) ? document.activeElement : null
  await nextTick()
  keepFocusOn(held, content.value)
})

const diagnostics = computed(() => nodeDiagnostics(props.node, Date.now(), props.clock ?? null, props.runner ?? null))
const native = computed(() => props.node.capabilities.backend === 'native')
// Placement's capacity; Settings shows the configured count.
const slots = computed(() => slotCapacity(props.node))
const free = computed(() => freeSlots(props.node))
const runtime = computed(() => `${props.node.local ? 'Built-in runner · ' : ''}${native.value ? 'Native process · shares the host GPU' : 'Firecracker VM'}`)
const banner = computed(() => ({
  ready: 'bg-success/10 text-success',
  full: 'bg-warning-surface text-warning',
  busy: 'bg-warning-surface text-warning',
  updating: 'bg-warning-surface text-warning',
  setup: 'bg-warning-surface text-warning',
  reserved: 'bg-power-surface text-power',
  paused: 'bg-hover text-muted',
  revoked: 'bg-hover text-muted',
  attention: 'bg-coral-soft text-danger',
  offline: 'bg-coral-soft text-danger',
})[health.value.state])
const exclusive = computed(() => (props.node.exclusiveAgents ?? []).map(id => state.agents.find(agent => agent.id === id)?.name ?? (listKnown('agents') ? 'Removed agent' : 'Agent not known yet')))
// The larger of the two free-space reserves applies.
const reserve = computed(() => {
  const storage = props.node.storage
  return storage ? `${formatMiB(storage.reserveMiB)} or ${storage.reservePercent}%, whichever is larger` : ''
})
</script>

<template>
  <Modal
    :title="node.name"
    drawer
    :return-focus="returnFocus"
    @close="emit('close')"
  >
    <template #heading>
      <span class="flex min-w-0 items-center gap-3.5">
        <span class="grid size-11 shrink-0 place-items-center rounded-xl bg-inset text-accent"><Icon :name="Server" :size="20" /></span>
        <span class="min-w-0">
          <span class="block truncate font-heading text-[19px] leading-tight font-extrabold tracking-[-0.02em]">{{ node.name }}</span>
          <span class="mt-0.5 block truncate text-xs font-normal text-muted">{{ runtime }}</span>
        </span>
      </span>
    </template>
    <div
      ref="content"
      data-machine-panel
      class="flex flex-1 flex-col outline-none"
      tabindex="-1"
    >
      <div v-if="error" class="px-6.5 pt-3 phone:px-5">
        <UiAlert>{{ error }}</UiAlert>
      </div>
      <p v-if="refreshError" class="px-6.5 pt-3 text-xs text-warning phone:px-5" role="status">
        Machines could not be refreshed; figures may be out of date. {{ refreshError }}
      </p>
      <template v-if="node.revoked">
        <section class="grid gap-3 px-6.5 py-5 phone:px-5">
          <span><NodeHealthBadge :health="health" /></span>
          <p class="text-sm text-muted">
            This machine no longer has access. Register it again with a new code to reconnect it.
          </p>
        </section>
      </template>
      <template v-else>
        <div class="border-b border-line px-6.5 py-3 phone:px-5">
          <UiSegments
            v-model="section"
            label="Machine sections"
            :options="sections"
            stretch
          />
        </div>

        <template v-if="section === 'overview'">
          <section class="grid gap-3 border-b border-line px-6.5 py-5 phone:px-5" aria-label="Health">
            <div class="rounded-xl px-4 py-3" :class="banner">
              <p class="text-sm font-semibold">
                {{ health.label }}
              </p>
              <p class="text-xs text-ink/80">
                {{ health.detail }}
              </p>
            </div>
            <p v-if="native && node.nativeModeProposal" class="text-xs">
              An agent requested {{ nativeModeLabel(node.nativeModeProposal.mode) }}.
              <button type="button" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="reviewRequest">
                Review the request
              </button>
            </p>
            <p v-else-if="native && ['pending', 'failed'].includes(node.nativeModeStatus ?? '')" class="text-xs">
              <button type="button" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="reviewRequest">
                Open host privileges
              </button>
            </p>
            <ul v-if="diagnostics.length" class="grid list-disc gap-1 pl-5 text-xs text-danger" :aria-label="`Why ${node.name} cannot take new work`">
              <li v-for="reason in diagnostics" :key="reason">
                {{ reason }}
              </li>
            </ul>
            <p v-if="node.maintenance" class="text-xs" role="status">
              {{ node.maintenance === 'draining' ? 'Pausing and saving conversations for an update' : 'Ready to restart for the update' }}
            </p>
            <p v-if="node.maintenance && node.maintenanceError" role="alert" class="text-xs text-danger">
              {{ node.maintenanceError }}
            </p>
            <p v-if="node.staleDisks?.count" class="text-xs">
              {{ formatMiB(node.staleDisks.diskMiB) }} of old disks can be freed.
              <button type="button" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="openStorage">
                Open storage
              </button>
            </p>
            <div v-if="node.exclusiveReservation" role="status" class="grid gap-1 rounded-xl border border-line p-3.5 text-xs">
              <p class="text-sm font-semibold">
                Exclusive reservation · {{ node.exclusiveReservation.state }}
              </p>
              <p>{{ node.exclusiveReservation.reason }}</p>
              <p class="text-muted">
                {{ node.exclusiveReservation.pausedChatIds.length }} conversations suspended<span v-if="node.exclusiveReservation.expiresAt"> · until {{ new Date(node.exclusiveReservation.expiresAt).toLocaleTimeString() }}</span>
              </p>
              <div class="mt-1.5 flex flex-wrap items-center gap-3">
                <RouterLink :to="`/chats/${node.exclusiveReservation.ownerChatId}`" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5">
                  View reservation owner
                </RouterLink>
                <UiButton size="small" :disabled="busy || node.exclusiveReservation.state === 'releasing'" @click="emit('release')">
                  Release reservation
                </UiButton>
              </div>
            </div>
          </section>

          <section v-if="live && conversations.length" class="border-b border-line px-6.5 py-5 phone:px-5" aria-labelledby="node-work">
            <h3 id="node-work" class="eyebrow mb-2">
              On its slots
            </h3>
            <ul class="-mx-2 grid grid-cols-1" aria-labelledby="node-work">
              <li v-for="item in conversations" :key="item.chatId" class="min-w-0">
                <RouterLink :to="item.to" class="flex min-h-11 min-w-0 items-center gap-3 rounded-xl px-2 py-1.5 text-sm text-ink hover:bg-hover/60 focus-visible:outline-2 focus-visible:outline-accent">
                  <AgentAvatar
                    :name="item.agent"
                    :identity="item.agentKey"
                    :size="28"
                    :working="!item.state"
                  />
                  <span class="min-w-0 leading-snug">
                    <span class="block font-semibold wrap-anywhere">{{ item.title }}</span>
                    <span class="block text-xs wrap-anywhere text-muted">{{ [item.agent, item.project, item.state].filter(Boolean).join(' · ') }}</span>
                  </span>
                </RouterLink>
              </li>
            </ul>
          </section>

          <section class="border-b border-line px-6.5 py-5 phone:px-5" aria-labelledby="node-capacity">
            <div class="mb-3.5 flex items-center gap-1">
              <h3 id="node-capacity" class="eyebrow">
                Shared capacity
              </h3>
              <UiHelp class="-my-1" about="Shared capacity" text="Limits set for Cairn, shared by all slots." />
            </div>
            <p v-if="!live" class="mb-3 text-xs text-muted">
              Last reported values: this machine is not reporting.
            </p>
            <dl class="grid gap-3 text-sm" :class="{ 'opacity-60': !live }">
              <div class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-3">
                <dt class="text-muted">
                  Slots
                </dt>
                <dd class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-3">
                  <NodeMeter v-if="slots" :used="usedPercent(slots - free, slots)" :label="`${node.name} slots in use`" />
                  <span v-else />
                  <span class="text-right tabular-nums">
                    <b class="font-semibold">{{ free }}</b> <span class="text-xs text-muted">of {{ slots }} free</span>
                  </span>
                </dd>
              </div>
              <div class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-3">
                <dt class="text-muted">
                  CPU
                </dt>
                <dd class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-3">
                  <span />
                  <span class="text-right tabular-nums">
                    <b class="font-semibold">{{ node.limits.cpu }}</b> <span class="text-xs text-muted">cores</span>
                  </span>
                </dd>
              </div>
              <div class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-3">
                <dt class="text-muted">
                  Memory
                </dt>
                <dd class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-3">
                  <NodeMeter v-if="node.usage" :used="usedPercent(node.usage.memoryMiB, node.limits.memoryMiB)" :label="`${node.name} RAM in use`" />
                  <span v-else />
                  <span class="text-right tabular-nums">
                    <template v-if="node.usage">
                      <b class="font-semibold">{{ formatMiB(node.usage.memoryMiB) }}</b> <span class="text-xs text-muted">of {{ formatMiB(node.limits.memoryMiB) }}</span>
                    </template>
                    <template v-else>
                      <b class="font-semibold">{{ formatMiB(node.limits.memoryMiB) }}</b> <span class="text-xs text-muted">· usage unavailable</span>
                    </template>
                  </span>
                </dd>
              </div>
              <div class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-3">
                <dt class="text-muted">
                  Disk
                </dt>
                <dd class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-3">
                  <NodeMeter v-if="node.usage" :used="usedPercent(node.usage.diskMiB, node.limits.diskMiB)" :label="`${node.name} disk in use`" />
                  <span v-else />
                  <span class="text-right tabular-nums">
                    <template v-if="node.usage">
                      <b class="font-semibold">{{ formatMiB(node.usage.diskMiB) }}</b> <span class="text-xs text-muted">of {{ formatMiB(node.limits.diskMiB) }}</span>
                    </template>
                    <template v-else>
                      <b class="font-semibold">{{ formatMiB(node.limits.diskMiB) }}</b> <span class="text-xs text-muted">· usage unavailable</span>
                    </template>
                  </span>
                </dd>
              </div>
            </dl>
            <p class="mt-3 text-xs text-muted">
              {{ node.occupiedSlots ?? 0 }} active or reserved.
            </p>
          </section>

          <section class="px-6.5 py-5 phone:px-5" aria-labelledby="node-machine">
            <h3 id="node-machine" class="eyebrow mb-3.5">
              Machine
            </h3>
            <dl class="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-3 gap-y-2 text-xs">
              <dt class="text-muted">
                Detected
              </dt>
              <dd>{{ node.capabilities.cpu }} CPU · {{ formatMiB(node.capabilities.memoryMiB) }} RAM · {{ formatMiB(diskCapacity(node)) }} disk ({{ formatMiB(node.capabilities.diskMiB) }} free)</dd>
              <dt class="text-muted">
                Platform
              </dt>
              <dd>
                {{ node.capabilities.os }} {{ node.capabilities.arch }}<template v-if="!native">
                  · KVM {{ node.capabilities.kvm ? 'available' : 'unavailable' }}
                </template>
              </dd>
              <template v-if="node.tags.length">
                <dt class="text-muted">
                  Tags
                </dt>
                <dd class="flex flex-wrap gap-1.5">
                  <span v-for="tag in node.tags" :key="`tag-${tag}`" class="rounded-full bg-hover px-2 py-0.5 font-semibold">{{ tag }}</span>
                </dd>
              </template>
              <template v-if="node.systemTags?.length">
                <dt class="text-muted">
                  Detected tags
                </dt>
                <dd class="flex flex-wrap gap-1.5">
                  <span v-for="tag in node.systemTags" :key="`system-${tag}`" class="rounded-full border border-line px-2 py-0.5 text-muted">{{ tag }}</span>
                </dd>
              </template>
              <template v-if="node.lastSeen">
                <dt class="text-muted">
                  Last contact
                </dt>
                <dd>{{ new Date(node.lastSeen).toLocaleString() }}</dd>
              </template>
              <template v-if="node.imageDigest">
                <dt class="text-muted">
                  Version
                </dt>
                <dd class="break-all">
                  {{ node.imageDigest }}
                </dd>
              </template>
              <template v-if="node.runtimeId">
                <dt class="text-muted">
                  Runtime
                </dt>
                <dd class="break-all">
                  {{ node.runtimeId }}
                </dd>
              </template>
            </dl>
          </section>
        </template>

        <!-- Access stays mounted, so a privilege preview started there still opens after switching sections. -->
        <div v-show="section === 'access'">
          <section class="border-b border-line px-6.5 py-5 phone:px-5" :aria-label="`Agents on ${node.name}`">
            <div class="mb-3.5 flex items-center justify-between gap-3">
              <div class="flex items-center gap-1">
                <h3 class="eyebrow">
                  Agents allowed
                </h3>
                <UiHelp class="-my-1" about="Agents allowed" text="Access is set on each agent’s page." />
              </div>
              <RouterLink to="/agents" class="text-xs font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5">
                Manage access from the agents ›
              </RouterLink>
            </div>
            <ul v-if="node.agents?.length" class="flex flex-wrap gap-2" aria-label="Agents allowed">
              <li v-for="agent in node.agents" :key="agent.id" class="inline-flex items-center gap-2 rounded-full border border-line py-1 pr-3 pl-1 text-xs">
                <AgentAvatar
                  :name="agent.name"
                  :identity="agent.id"
                  :size="22"
                  class="rounded-full"
                />
                {{ agent.name }}<span v-if="agent.allNodes" class="text-muted">· all machines</span>
              </li>
            </ul>
            <p v-else class="text-sm text-muted">
              No agent can run here yet.
            </p>
            <template v-if="exclusive.length">
              <h3 class="eyebrow mt-5 mb-2">
                Can reserve it exclusively
              </h3>
              <p class="text-sm">
                {{ exclusive.join(', ') }}
              </p>
            </template>
          </section>
          <section v-if="native" class="px-6.5 py-5 phone:px-5" aria-labelledby="node-native">
            <h3
              id="node-native"
              ref="nativeHeading"
              class="eyebrow mb-3.5 rounded focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
              tabindex="-1"
            >
              Native execution
            </h3>
            <p class="text-sm">
              {{ node.nativeEnabled ? 'Enabled' : 'Disabled' }} · {{ node.nativeAccounts?.length ?? 0 }} {{ node.nativeAccounts?.length === 1 ? 'trusted person' : 'trusted people' }}
              <button type="button" class="ml-1 text-xs font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="emit('configure')">
                Change
              </button>
            </p>
            <NativeNodeMode :node="node" @changed="emit('changed')" />
            <UiButton v-if="node.nativeModeRequest?.mode === 'administrator'" @click="emit('grant')">
              Review agent access to this host
            </UiButton>
          </section>
        </div>

        <template v-if="section === 'storage'">
          <section v-if="node.diskAccounting" class="border-b border-line px-6.5 py-5 phone:px-5" aria-label="Disk capacity details">
            <div class="mb-3.5 flex items-center gap-1">
              <h3 class="eyebrow">
                Disk capacity
              </h3>
              <UiHelp class="-my-1" about="Disk capacity" text="These figures overlap. Disks remain on this machine. Environment expiration and deletion release space; waiting conversations take priority over further growth." />
            </div>
            <dl class="grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-2 text-sm">
              <dt class="text-muted">
                Stored locally
              </dt>
              <dd class="text-right tabular-nums">
                {{ formatBytes(node.diskAccounting.localBytes) }}
              </dd>
              <dt class="text-muted">
                Granted but unused
              </dt>
              <dd class="text-right tabular-nums">
                {{ formatBytes(node.diskAccounting.unusedGrantedBytes) }}
              </dd>
              <dt class="text-muted">
                Free on the host
              </dt>
              <dd class="text-right tabular-nums">
                {{ formatBytes(node.diskAccounting.hostFreeBytes) }}
              </dd>
              <template v-if="node.diskAccounting.deduplicatedBytes != null">
                <dt class="text-muted">
                  Deduplicated since Cairn started
                </dt>
                <dd class="text-right tabular-nums">
                  {{ formatBytes(node.diskAccounting.deduplicatedBytes) }}
                </dd>
              </template>
              <template v-if="node.diskAccounting.estimatedStarts != null">
                <dt class="text-muted">
                  Estimated starts before staging (8 GiB each)
                </dt>
                <dd class="text-right tabular-nums">
                  {{ node.diskAccounting.estimatedStarts }}
                </dd>
              </template>
            </dl>
          </section>
          <section v-if="node.staleDisks?.count" class="flex items-center justify-between gap-3 border-b border-line px-6.5 py-4 text-sm phone:px-5">
            <span>Old disks: {{ formatMiB(node.staleDisks.diskMiB) }} from {{ node.staleDisks.count }} conversation{{ node.staleDisks.count > 1 ? 's' : '' }}</span>
            <UiButton size="small" @click="emit('clean')">
              Free old disks
            </UiButton>
          </section>
          <section class="px-6.5 py-5 phone:px-5" aria-labelledby="node-storage-policy">
            <h3
              id="node-storage-policy"
              ref="storageHeading"
              class="eyebrow mb-3.5 rounded focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
              tabindex="-1"
            >
              Storage settings
            </h3>
            <dl v-if="node.storage" class="mb-4 grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-2 text-sm">
              <dt class="text-muted">
                Minimum free disk
              </dt>
              <dd class="text-right tabular-nums">
                {{ reserve }}
              </dd>
            </dl>
            <NodeStorage :node="node" @saved="emit('changed')" />
          </section>
        </template>

        <template v-if="section === 'settings'">
          <section class="border-b border-line px-6.5 py-5 phone:px-5" aria-labelledby="node-settings">
            <h3 id="node-settings" class="eyebrow mb-3.5">
              Configuration
            </h3>
            <dl class="mb-4 grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-2 text-sm">
              <dt class="text-muted">
                Tags
              </dt>
              <dd class="text-right">
                {{ node.tags.length ? node.tags.join(' · ') : 'None' }}
              </dd>
              <dt class="text-muted">
                Execution slots
              </dt>
              <dd class="text-right tabular-nums">
                {{ node.slots ?? 0 }}
              </dd>
              <dt class="text-muted">
                Shared CPU budget
              </dt>
              <dd class="text-right tabular-nums">
                {{ node.limits.cpu }} of {{ node.capabilities.cpu }} cores
              </dd>
              <dt class="text-muted">
                Shared RAM budget
              </dt>
              <dd class="text-right tabular-nums">
                {{ formatMiB(node.limits.memoryMiB) }}
              </dd>
              <dt class="text-muted">
                Shared disk budget
              </dt>
              <dd class="text-right tabular-nums">
                {{ formatMiB(node.limits.diskMiB) }}
              </dd>
              <dt class="text-muted">
                New work
              </dt>
              <dd class="text-right">
                {{ node.accepting ? 'Accepted' : 'Paused' }}
              </dd>
            </dl>
            <UiButton @click="emit('configure')">
              <Icon :name="Settings2" :size="15" /> Configure
            </UiButton>
          </section>
          <section v-if="!node.local" class="px-6.5 py-5 phone:px-5" aria-labelledby="node-danger">
            <h3 id="node-danger" class="eyebrow mb-3.5 text-danger!">
              Danger zone
            </h3>
            <div class="grid gap-3 rounded-xl border border-danger/30 p-4">
              <div v-if="!isWindowsNode(node)" class="flex items-center justify-between gap-3">
                <p class="text-xs text-muted">
                  Enroll this machine again with the {{ nodeBackend(node) === 'native' ? 'Firecracker VM' : 'native process' }} runtime.
                </p>
                <UiButton size="small" @click="emit('switch')">
                  {{ nodeBackend(node) === 'native' ? 'Switch to VM' : 'Switch to native' }}
                </UiButton>
              </div>
              <div class="flex items-center justify-between gap-3" :class="{ 'border-t border-line pt-3': !isWindowsNode(node) }">
                <p class="text-xs text-muted">
                  Remove this machine’s access to Cairn.
                </p>
                <UiButton size="small" variant="danger-outline" @click="emit('revoke')">
                  Revoke
                </UiButton>
              </div>
            </div>
          </section>
        </template>
      </template>
    </div>
  </Modal>
</template>
