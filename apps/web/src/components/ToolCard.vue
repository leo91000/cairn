<script setup lang="ts">
import type { RouteLocationRaw } from 'vue-router'
import { ChevronRight } from '../icons'
import Icon from './Icon.vue'

// One tool agents can use, a plugin or an MCP server: who it is, who uses it, and what it waits for.
defineProps<{
  to: RouteLocationRaw
  name: string
  detail: string
  /** What it needs from its owner, said in place of who uses it. */
  problem?: string
  /** What opening it leads to, when it needs its owner. */
  action?: string
  tone?: 'danger' | 'warning'
  muted?: boolean
}>()
</script>

<template>
  <RouterLink
    :to="to"
    class="press group flex min-h-17 min-w-0 flex-wrap items-center gap-x-3.5 gap-y-2.5 rounded-[18px] border bg-surface px-4 py-3.5 text-ink hover:bg-hover/40 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
    :class="problem ? tone === 'warning' ? 'border-warning/50' : 'border-danger/50' : 'border-line'"
    data-testid="tool-card"
  >
    <slot name="mark" />
    <span class="min-w-0 flex-1 basis-32 leading-snug">
      <span class="block truncate text-sm font-semibold" :class="{ 'text-muted': muted }" :title="name">{{ name }}</span>
      <span class="block text-[13px]" :class="problem ? tone === 'warning' ? 'font-semibold text-warning' : 'font-semibold text-danger' : 'truncate text-muted'" :title="problem || detail">{{ problem || detail }}</span>
    </span>
    <span v-if="problem && action" class="ml-auto inline-flex min-h-8 shrink-0 items-center rounded-[10px] px-3 text-[13px] font-semibold" :class="tone === 'warning' ? 'bg-warning-surface text-warning' : 'bg-danger-surface text-danger'">{{ action }}</span>
    <Icon
      v-else
      :name="ChevronRight"
      :size="16"
      class="shrink-0 text-subtle transition-transform group-hover:translate-x-0.5"
    />
  </RouterLink>
</template>
