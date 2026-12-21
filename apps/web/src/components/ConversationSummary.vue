<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { ContextSummary } from '../context-usage'
import { providers } from '../../../../packages/contracts/accounts'
import AgentAvatar from './AgentAvatar.vue'

// The top of the conversation panel: who works here and how full its context is, which the
// header leaves out until something needs a look.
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
  context?: ContextSummary
}>()
</script>

<template>
  <div>
    <div class="flex items-start gap-2 pl-1">
      <p v-if="title && !loading" class="m-0! min-w-0 flex-1 font-heading text-[21px] font-bold leading-snug tracking-tight wrap-anywhere">
        {{ title }}
      </p>
      <slot />
    </div>
    <div v-if="!loading" class="flex items-center gap-2.5 px-1 pt-3 pb-2">
      <AgentAvatar
        :name="agentName"
        :identity="agentId"
        :size="28"
        :harness="provider"
        :working="working"
      />
      <div class="min-w-0 text-xs leading-snug">
        <!-- A long agent name truncates before the status does. -->
        <p class="m-0! flex min-w-0 flex-wrap font-semibold text-ink">
          <span class="truncate">{{ agentName }}</span><template v-if="status">
            <span aria-hidden="true" class="shrink-0 whitespace-pre text-muted"> · </span><span class="min-w-0 wrap-anywhere" :class="failed ? 'text-danger' : working ? 'font-normal text-accent' : 'font-normal text-muted'">{{ status }}</span>
          </template>
        </p>
        <p class="m-0! wrap-anywhere text-muted">
          {{ [provider && providers[provider].label, projectName ? `Project ${projectName}` : 'No project'].filter(Boolean).join(' · ') }}
        </p>
      </div>
    </div>
    <div v-if="context" class="mx-1 mb-3 pt-1 text-xs" data-testid="context-usage">
      <div class="flex items-baseline justify-between gap-3">
        <span>Context</span><span class="tabular-nums text-muted">{{ context.short }}</span>
      </div>
      <div v-if="context.percent !== null" class="mt-2 h-1 overflow-hidden rounded-full bg-inset" aria-hidden="true">
        <span class="block h-full rounded-full" :class="context.percent >= 85 ? 'bg-coral' : 'bg-accent'" :style="{ width: `${context.percent}%` }" />
      </div>
      <p class="m-0! mt-2! text-2xs leading-relaxed text-muted">
        {{ [context.label, ...context.details].join(' · ') }}
      </p>
    </div>
  </div>
</template>
