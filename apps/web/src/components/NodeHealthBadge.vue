<script setup lang="ts">
import type { NodeHealth } from '../../../../packages/contracts/nodes'
import { nodeHealthTones } from '../node-health'

// A node's health as a small pill: green when it takes work, amber when it waits, coral when it needs you.
defineProps<{ health: NodeHealth }>()
</script>

<template>
  <span class="node-health inline-flex h-[22px] shrink-0 items-center gap-[5px] rounded-full px-2.5 text-[11.5px] font-semibold whitespace-nowrap" :class="nodeHealthTones[health.state]" :data-state="health.state">
    <span class="size-1.5 rounded-full bg-current" />{{ health.label }}
  </span>
</template>
