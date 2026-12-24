<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { ContextSummary } from '../context-usage'
import { providers } from '../../../../packages/contracts/accounts'
import AgentAvatar from './AgentAvatar.vue'

// The top of the conversation panel: what it is about, who works here and what they are up to.
defineProps<{
  /** The full title, which the header may truncate. */
  title?: string
  agentName: string
  agentId?: string
  provider?: Provider | null
  projectName?: string | null
  status?: string
  failed?: boolean
  /** Only work in progress takes the accent; other statuses read plainly. */
  working?: boolean
  /** A conversation still loading names neither its agent nor its project yet. */
  loading?: boolean
  /** How full the agent's context is, which the panel shows further down. */
  context?: ContextSummary
}>()
</script>

<template>
  <div class="flex items-start gap-3">
    <AgentAvatar
      v-if="!loading"
      :name="agentName"
      :identity="agentId"
      :size="42"
      :harness="provider"
      :working="working"
      class="mt-0.5"
    />
    <div class="min-w-0 flex-1">
      <h2 v-if="title && !loading" class="m-0! line-clamp-3 text-base! leading-snug! font-bold! wrap-anywhere" :title="title">
        {{ title }}
      </h2>
      <!-- A long agent name truncates before the status does. -->
      <p v-if="!loading" class="mt-0.5! mb-0! flex min-w-0 flex-wrap text-xs leading-snug text-muted">
        <span class="truncate">{{ agentName }}</span><template v-if="status">
          <span aria-hidden="true" class="shrink-0 whitespace-pre"> · </span><span class="min-w-0 wrap-anywhere" :class="failed ? 'text-danger' : working ? 'text-accent' : ''">{{ status }}</span>
        </template>
      </p>
      <p v-if="!loading" class="m-0! text-xs leading-snug wrap-anywhere text-muted">
        {{ [provider && providers[provider].label, projectName ? `Project ${projectName}` : 'No project'].filter(Boolean).join(' · ') }}
      </p>
    </div>
    <div class="-mt-1 -mr-1.5 flex shrink-0">
      <slot />
    </div>
  </div>
</template>
