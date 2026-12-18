<script setup lang="ts">
import type { ExecutionNode, RunnerObservation, UnreadyObservations } from '../../../../packages/contracts/nodes'
import { computed } from 'vue'
import {
  formatMiB,
  freeSlots,
  nodeAdministrator,
  nodeHealth,
  runnerStale,
  slotCapacity,
  usedPercent,
} from '../../../../packages/contracts/nodes'
import { ChevronRight } from '../icons'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import NodeHealthBadge from './NodeHealthBadge.vue'
import NodeMeter from './NodeMeter.vue'

// One machine in the fleet: whether it takes work, its free slots, memory and disk in use, and who may run there.
// `clock` is the server time seen in the inventory (`fleetClock`).
const props = defineProps<{
  node: ExecutionNode
  selected?: boolean
  clock?: number | null
  runner?: RunnerObservation | null
  unready?: UnreadyObservations | null
}>()
defineEmits<{ open: [] }>()
const health = computed(() => nodeHealth(props.node, Date.now(), props.clock ?? null, props.runner ?? null, props.unready ?? null))
const live = computed(() => !['offline', 'revoked'].includes(health.value.state) && !runnerStale(props.node, props.clock ?? null, props.runner ?? null))
const resources = computed(() => {
  const { usage, limits } = props.node
  if (!live.value || !usage)
    return []

  return [
    { name: 'RAM', used: usage.memoryMiB, limit: limits.memoryMiB },
    { name: 'Disk', used: usage.diskMiB, limit: limits.diskMiB },
  ].map(resource => ({ ...resource, percent: usedPercent(resource.used, resource.limit) }))
})

const slots = computed(() => slotCapacity(props.node))
const free = computed(() => freeSlots(props.node))
const runtime = computed(() => props.node.capabilities.backend === 'native' ? nodeAdministrator(props.node) ? 'Native · admin' : 'Native' : 'VM')
const showSlotDetail = computed(() => live.value && slots.value > 0 && health.value.state !== 'ready' && (health.value.state !== 'full' || props.node.occupiedSlots !== slots.value))
const agents = computed(() => props.node.agents ?? [])
// The button's name replaces its content for screen readers: it carries what the row shows.
const label = computed(() => {
  const node = props.node
  const parts = [`${node.name}${node.local ? ' (built-in runner)' : ''}`, `${health.value.label}: ${health.value.detail}`, runtime.value]
  // The health detail already counts slots when the machine takes work.
  if (showSlotDetail.value)
    parts.push(`${free.value} of ${slots.value} slots free`)
  for (const resource of resources.value)
    parts.push(`${formatMiB(resource.used)} of ${formatMiB(resource.limit)} ${resource.name}`)
  parts.push(`${agents.value.length} ${agents.value.length === 1 ? 'agent' : 'agents'}`)
  return parts.join(', ')
})
</script>

<template>
  <button
    type="button"
    class="node-grid node-row group w-full items-center border-t border-line py-3.5 text-left transition-colors hover:bg-hover/40 focus-visible:-outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent"
    :class="{ 'bg-soft/40': selected }"
    :aria-label="label"
    :data-node-id="node.id"
    @click="$emit('open')"
  >
    <span class="node-identity grid min-w-0 gap-1">
      <span class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <span class="max-w-full truncate text-[14px] font-semibold" :title="node.name">{{ node.name }}</span>
        <NodeHealthBadge :health="health" />
      </span>
      <span
        class="block text-xs wrap-anywhere"
        :class="['offline', 'attention'].includes(health.state) ? 'text-danger' : 'text-muted'"
      >
        {{ node.local ? `Built-in runner · ${health.detail}` : health.detail }}
      </span>
      <span v-if="showSlotDetail" class="node-slot-detail text-xs text-muted">{{ free }} of {{ slots }} slots free</span>
    </span>
    <span class="node-runtime">
      <span class="inline-flex h-[22px] items-center rounded-full px-2.5 text-[11.5px] font-semibold whitespace-nowrap" :class="runtime === 'Native · admin' ? 'bg-power-surface text-power' : 'bg-hover text-muted'">{{ runtime }}</span>
    </span>
    <span class="node-slots text-sm tabular-nums" :class="{ 'text-muted': !live }">
      <template v-if="live && slots">
        <b class="font-semibold">{{ free }}</b><span class="text-xs text-muted"> / {{ slots }} free</span>
      </template>
      <template v-else>—</template>
    </span>
    <span class="node-usage grid gap-1.5 text-[11px] text-muted tabular-nums" :class="{ 'node-no-usage': !resources.length }">
      <span
        v-for="resource in resources"
        :key="resource.name"
        class="node-resource"
        :title="`${formatMiB(resource.used)} of ${formatMiB(resource.limit)} ${resource.name}`"
      >
        {{ resource.name }}
        <NodeMeter :used="resource.percent" :label="`${node.name} ${resource.name} in use`" />
        <span class="text-right font-semibold">{{ Math.round(resource.percent) }}%</span>
      </span>
      <span v-if="!resources.length" class="col-span-full">Usage unavailable</span>
    </span>
    <span class="node-agents flex items-center">
      <AgentAvatar
        v-for="agent in agents.slice(0, 3)"
        :key="agent.id"
        :name="agent.name"
        :identity="agent.id"
        :size="22"
        class="-ml-1.5 rounded-[7px] ring-2 ring-surface first:ml-0"
      />
      <span v-if="agents.length > 3" class="node-agent-extra ml-1 text-xs text-muted">+{{ agents.length - 3 }}</span>
      <span v-if="agents.length" class="node-agent-count text-xs text-muted">{{ agents.length }} {{ agents.length === 1 ? 'agent' : 'agents' }}</span>
      <span v-else class="text-xs text-muted">No agents</span>
    </span>
    <Icon :name="ChevronRight" :size="16" class="node-chevron text-subtle transition-transform group-hover:translate-x-0.5" />
  </button>
</template>
