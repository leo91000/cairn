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
const slots = computed(() => slotCapacity(props.node))
const free = computed(() => freeSlots(props.node))
const runtime = computed(() => props.node.capabilities.backend === 'native' ? nodeAdministrator(props.node) ? 'Native · admin' : 'Native' : 'VM')
const agents = computed(() => props.node.agents ?? [])
// The button's name replaces its content for screen readers: it carries what the row shows.
const label = computed(() => {
  const node = props.node
  const parts = [`${node.name}${node.local ? ' (built-in runner)' : ''}`, `${health.value.label}: ${health.value.detail}`, runtime.value]
  // The health detail already counts slots when the machine takes work.
  if (live.value && slots.value && !['ready', 'full'].includes(health.value.state))
    parts.push(`${free.value} of ${slots.value} slots free`)
  if (live.value && node.usage)
    parts.push(`${formatMiB(node.usage.memoryMiB)} of ${formatMiB(node.limits.memoryMiB)} RAM`, `${formatMiB(node.usage.diskMiB)} of ${formatMiB(node.limits.diskMiB)} disk`)
  parts.push(`${agents.value.length} ${agents.value.length === 1 ? 'agent' : 'agents'}`)
  return parts.join(', ')
})
</script>

<template>
  <button
    type="button"
    class="node-row group grid w-full grid-cols-[minmax(0,1fr)_7rem_5.5rem_8.5rem_5rem_1rem] items-center gap-4 border-t border-line px-4.5 py-3.5 text-left transition-colors hover:bg-hover/40 focus-visible:-outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent @max-[760px]:grid-cols-[minmax(0,1fr)_7rem_5.5rem_1rem] @max-[520px]:grid-cols-[minmax(0,1fr)_auto]! @max-[520px]:gap-3 @max-[520px]:px-4"
    :class="{ 'bg-soft/40': selected }"
    :aria-label="label"
    :data-node-id="node.id"
    @click="$emit('open')"
  >
    <span class="min-w-0">
      <span class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <span class="max-w-full truncate text-[14px] font-semibold" :title="node.name">{{ node.name }}</span>
        <NodeHealthBadge :health="health" />
      </span>
      <span class="block truncate text-xs" :class="['offline', 'attention'].includes(health.state) ? 'text-coral' : 'text-muted'">{{ node.local ? `Built-in runner · ${health.detail}` : health.detail }}</span>
    </span>
    <span class="@max-[520px]:hidden">
      <span class="inline-flex h-[22px] items-center rounded-full px-2.5 text-[11.5px] font-semibold whitespace-nowrap" :class="runtime === 'Native · admin' ? 'bg-power-surface text-power' : 'bg-hover text-muted'">{{ runtime }}</span>
    </span>
    <span class="text-sm tabular-nums" :class="{ 'text-muted': !live }">
      <template v-if="live && slots">
        <b class="font-semibold">{{ free }}</b><span class="text-xs text-muted"> / {{ slots }} free</span>
      </template>
      <template v-else>—</template>
    </span>
    <span class="grid gap-1.5 text-[11px] text-muted @max-[760px]:hidden" :class="{ 'opacity-40': !live }">
      <template v-if="node.usage && live">
        <span class="grid grid-cols-[2.2rem_minmax(0,1fr)] items-center gap-2" :title="`${formatMiB(node.usage.memoryMiB)} of ${formatMiB(node.limits.memoryMiB)} RAM`">RAM<NodeMeter :used="usedPercent(node.usage.memoryMiB, node.limits.memoryMiB)" :label="`${node.name} RAM in use`" /></span>
        <span class="grid grid-cols-[2.2rem_minmax(0,1fr)] items-center gap-2" :title="`${formatMiB(node.usage.diskMiB)} of ${formatMiB(node.limits.diskMiB)} disk`">Disk<NodeMeter :used="usedPercent(node.usage.diskMiB, node.limits.diskMiB)" :label="`${node.name} disk in use`" /></span>
      </template>
      <template v-else>
        Usage unavailable
      </template>
    </span>
    <span class="flex items-center @max-[760px]:hidden">
      <AgentAvatar
        v-for="agent in agents.slice(0, 3)"
        :key="agent.id"
        :name="agent.name"
        :identity="agent.id"
        :size="22"
        class="-ml-1.5 rounded-[7px] ring-2 ring-surface first:ml-0"
      />
      <span v-if="agents.length > 3" class="ml-1 text-xs text-muted">+{{ agents.length - 3 }}</span>
      <span v-if="!agents.length" class="text-xs text-muted">None</span>
    </span>
    <Icon :name="ChevronRight" :size="16" class="text-subtle transition-transform group-hover:translate-x-0.5 @max-[520px]:hidden" />
  </button>
</template>
