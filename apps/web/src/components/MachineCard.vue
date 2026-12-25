<script setup lang="ts">
import type { ExecutionNode, RunnerObservation, UnreadyObservations } from '../../../../packages/contracts/nodes'
import {
  computed,
  inject,
  onBeforeUpdate,
  onUpdated,
  useTemplateRef,
} from 'vue'
import {
  formatMiB,
  nodeAdministrator,
  nodeDiagnostics,
  nodeHealth,
  runnerStale,
  slotCapacity,
  usedPercent,
} from '../../../../packages/contracts/nodes'
import {
  ChevronRight,
  CircleAlert,
  Clock,
  HardDrive,
  MemoryStick,
  Server,
} from '../icons'
import {
  isWorking,
  machineAlarm,
  machineWork,
  slotState,
} from '../machine-work'
import { restoreUnclaimedFocus } from '../navigation-focus'
import { workspaceFilKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import NodeHealthBadge from './NodeHealthBadge.vue'
import NodeMeter from './NodeMeter.vue'
import UiButton from './UiButton.vue'

// One machine: whether it takes work, what runs on it, the memory and disk in use, and who may run there.
// `clock` is the server time seen in the inventory (`fleetClock`).
const props = defineProps<{
  node: ExecutionNode
  selected?: boolean
  clock?: number | null
  runner?: RunnerObservation | null
  unready?: UnreadyObservations | null
}>()
defineEmits<{ open: [], clean: [] }>()

const shell = inject(workspaceFilKey, undefined)
const health = computed(() => nodeHealth(props.node, Date.now(), props.clock ?? null, props.runner ?? null, props.unready ?? null))
const alarm = computed(() => ['offline', 'attention'].includes(health.value.state))
// What it last said is not what happens on it now.
const live = computed(() => !['offline', 'revoked'].includes(health.value.state) && !runnerStale(props.node, props.clock ?? null, props.runner ?? null))
const problem = computed(() => alarm.value ? machineAlarm(props.node, health.value.detail, nodeDiagnostics(props.node, Date.now(), props.clock ?? null, props.runner ?? null)) : undefined)
const resources = computed(() => {
  const { usage, limits } = props.node
  if (!live.value || !usage)
    return []

  return [
    {
      name: 'Memory',
      icon: MemoryStick,
      used: usage.memoryMiB,
      limit: limits.memoryMiB,
    },
    {
      name: 'Disk',
      icon: HardDrive,
      used: usage.diskMiB,
      limit: limits.diskMiB,
    },
  ].map(resource => ({ ...resource, percent: usedPercent(resource.used, resource.limit) }))
})

const slots = computed(() => slotCapacity(props.node))
const work = computed(() => machineWork(props.node, shell?.fil.value))
const maxNamed = 6
const maxFree = 4
const named = computed(() => work.value.conversations.slice(0, maxNamed))
const others = computed(() => work.value.others + work.value.conversations.length - named.value.length)
const runtime = computed(() => props.node.capabilities.backend === 'native' ? nodeAdministrator(props.node) ? 'Native · admin' : 'Native' : 'VM')
const agents = computed(() => props.node.agents ?? [])
const agentCount = computed(() => agents.value.length ? `${agents.value.length} ${agents.value.length === 1 ? 'agent' : 'agents'}` : 'No agents')
const staleDisks = computed(() => live.value && props.node.staleDisks?.count ? formatMiB(props.node.staleDisks.diskMiB) : '')
const card = useTemplateRef('card')
const opener = useTemplateRef('opener')

// A conversation that leaves its slot takes its link away, freed disks their button: the focus they held stays on this machine.
let focused: Element | null = null
onBeforeUpdate(() => {
  focused = card.value?.contains(document.activeElement) ? document.activeElement : null
})
onUpdated(() => {
  if (focused && !focused.isConnected)
    restoreUnclaimedFocus(document, opener.value)
  focused = null
})

// Said in one breath by a screen reader: the card shows the same around the name.
const label = computed(() => {
  const { node } = props
  const parts = [`${node.name}${node.local ? ' (built-in runner)' : ''}`, `${health.value.label}: ${health.value.detail}`, runtime.value, `${node.limits.cpu} CPU`]
  // The health detail already counts slots when the machine takes work.
  if (live.value && slots.value && health.value.state !== 'ready')
    parts.push(`${work.value.free} of ${slots.value} slots free`)
  for (const resource of resources.value)
    parts.push(`${formatMiB(resource.used)} of ${formatMiB(resource.limit)} ${resource.name.toLowerCase()}`)
  parts.push(agentCount.value)
  return parts.join(', ')
})
</script>

<template>
  <article
    ref="card"
    class="machine-card group @container relative min-w-0 rounded-[20px] border bg-surface p-5 transition-colors phone:p-4"
    :class="[alarm ? 'border-danger/50' : 'border-line', { 'ring-2 ring-accent/40': selected }]"
    data-testid="machine-card"
  >
    <div class="flex min-w-0 flex-wrap items-center gap-x-3.5 gap-y-2.5">
      <span class="grid size-10.5 shrink-0 place-items-center rounded-[13px] bg-inset" :class="live ? 'text-ink' : 'text-muted'"><Icon :name="Server" :size="20" /></span>
      <h3 class="min-w-0 flex-1 basis-36 text-base! leading-snug! font-bold!">
        <!-- The whole card opens the machine; what it holds stays above this layer. -->
        <button
          ref="opener"
          type="button"
          class="block w-full text-left outline-none after:absolute after:inset-0 after:rounded-[20px] focus-visible:after:outline-2 focus-visible:after:outline-offset-2 focus-visible:after:outline-accent"
          :aria-label="label"
          :data-node-id="node.id"
          @click="$emit('open')"
        >
          <span class="block wrap-anywhere" :class="{ 'text-muted': !live }">{{ node.name }}</span>
          <span class="block text-[13px] font-normal text-muted">{{ node.local ? 'Built-in runner · ' : '' }}<span :class="{ 'font-semibold text-power': runtime === 'Native · admin' }">{{ runtime }}</span> · {{ node.limits.cpu }} CPU</span>
        </button>
      </h3>
      <NodeHealthBadge :health="health" />
      <Icon :name="ChevronRight" :size="16" class="text-subtle transition-transform group-hover:translate-x-0.5 phone:hidden" />
    </div>

    <p v-if="problem" class="mt-4 flex items-start gap-3 rounded-[14px] bg-danger-surface px-4 py-3 text-[13.5px]">
      <Icon :name="CircleAlert" :size="17" class="mt-0.5 shrink-0 text-danger" />
      <span class="min-w-0 wrap-anywhere"><strong v-if="problem.state" class="font-semibold">{{ problem.state }}</strong> {{ problem.cause }}</span>
    </p>
    <p v-else-if="!['ready', 'revoked'].includes(health.state)" class="mt-3 flex items-start gap-2 text-[13.5px] text-muted">
      <Icon :name="Clock" :size="15" class="mt-0.5 shrink-0" />
      <span class="min-w-0 wrap-anywhere">{{ health.detail }}</span>
    </p>

    <div v-if="live && slots" class="mt-4 flex min-w-0 flex-wrap items-center gap-2 text-[13.5px]">
      <RouterLink
        v-for="item in named"
        :key="item.chatId"
        :to="item.to"
        class="relative z-1 inline-flex h-9.5 max-w-full min-w-0 items-center gap-2 rounded-[13px] bg-inset pr-3.5 pl-2 font-semibold text-ink hover:text-accent focus-visible:outline-2 focus-visible:outline-accent phone:h-11"
        :title="slotState(item) ? `${item.title} · ${slotState(item)}` : item.title"
      >
        <AgentAvatar
          :name="item.agent"
          :identity="item.agentKey"
          :size="24"
          :working="isWorking(item)"
        />
        <span class="max-w-56 min-w-0 truncate"><span class="sr-only">{{ item.agent }}: </span>{{ item.title }}<span v-if="slotState(item)" class="sr-only">, {{ slotState(item) }}</span></span>
        <Icon
          v-if="slotState(item)"
          :name="Clock"
          :size="14"
          class="shrink-0 text-muted"
        />
      </RouterLink>
      <span v-if="others" class="inline-flex h-9.5 items-center rounded-[13px] bg-inset px-3.5 text-muted">{{ others }} {{ named.length ? 'more' : '' }} in use</span>
      <span class="inline-flex min-w-0 flex-wrap items-center gap-1.5">
        <span
          v-for="slot in Math.min(work.free, maxFree)"
          :key="slot"
          class="size-9.5 rounded-[13px] border border-dashed border-subtle/60"
          aria-hidden="true"
        />
        <span class="text-[13px] text-muted" :class="{ 'ml-1.5': work.free }">{{ work.free }} of {{ slots }} slots free</span>
      </span>
    </div>

    <div class="mt-5 grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] items-end gap-x-8 gap-y-4 @max-[560px]:grid-cols-2 @max-[560px]:gap-x-5">
      <div v-for="resource in resources" :key="resource.name" class="min-w-0 text-[13px]">
        <p class="mb-2 flex min-w-0 flex-wrap items-center gap-x-2">
          <Icon :name="resource.icon" :size="15" class="text-subtle @max-[340px]:hidden" /><span class="text-muted">{{ resource.name }}</span>
          <span class="ml-auto font-semibold tabular-nums" :class="{ 'text-danger': resource.percent >= 90 }">{{ formatMiB(resource.used) }} of {{ formatMiB(resource.limit) }}</span>
        </p>
        <NodeMeter :used="resource.percent" :label="`${node.name} ${resource.name.toLowerCase()} in use`" />
      </div>
      <p v-if="live && !resources.length" class="col-span-2 text-[13px] text-muted">
        Usage unavailable
      </p>
      <p class="flex items-center text-[13px] text-muted @max-[560px]:col-span-2">
        <AgentAvatar
          v-for="agent in agents.slice(0, 3)"
          :key="agent.id"
          :name="agent.name"
          :identity="agent.id"
          :size="22"
          class="-ml-1.5 rounded-[7px] ring-2 ring-surface first:ml-0"
        />
        <span :class="{ 'ml-2': agents.length }">{{ agentCount }}</span>
      </p>
    </div>

    <div v-if="staleDisks" class="mt-4 flex flex-wrap items-center gap-x-3 gap-y-2.5 rounded-[14px] bg-inset px-4 py-2.5 text-[13.5px]">
      <Icon :name="HardDrive" :size="16" class="shrink-0 text-muted" />
      <span class="min-w-0 flex-1 basis-48">{{ staleDisks }} belong to conversations deleted or moved elsewhere.</span>
      <UiButton
        size="small"
        class="relative z-1"
        :aria-label="`Free ${staleDisks} on ${node.name}`"
        @click="$emit('clean')"
      >
        Free {{ staleDisks }}
      </UiButton>
    </div>
  </article>
</template>
