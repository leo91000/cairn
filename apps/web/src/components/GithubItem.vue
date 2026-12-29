<script setup lang="ts">
import type { GithubLink } from '../../../../packages/contracts/generated/typescript/GithubLink'
import { githubEventNames, githubItemUrl } from '../github-follow'
import { ArrowUpRight, BellRing } from '../icons'
import { date } from '../time'
import Icon from './Icon.vue'

defineProps<{ item: GithubLink, refreshing?: boolean }>()
</script>

<template>
  <div class="grid min-w-0 gap-1.5 wrap-anywhere">
    <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
      <a
        :href="githubItemUrl(item.repository, item.kind, item.number)"
        target="_blank"
        rel="noopener noreferrer"
        class="font-semibold text-accent hover:underline"
      >
        {{ item.repository }} · {{ item.kind === 'pull' ? 'PR' : 'Issue' }} #{{ item.number }}
        <Icon :name="ArrowUpRight" :size="14" />
      </a>
      <span class="rounded-full bg-soft px-2 py-0.5 text-xs font-medium text-accent">
        {{ refreshing ? 'Checking…' : item.unavailable ? 'Unavailable' : item.status }}
      </span>
    </div>
    <p v-if="item.unavailable" class="text-sm text-muted">
      Current state unknown. Check GitHub access or try refreshing.
    </p>
    <template v-else-if="!refreshing && item.observedAt">
      <div v-if="item.kind === 'pull'" class="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
        <code v-if="item.headSha" :title="item.headSha">{{ item.headSha.slice(0, 8) }}</code>
        <span>Merge · {{ item.mergeable ?? 'unknown' }}</span>
        <span>Review · {{ item.review?.replaceAll('_', ' ') ?? 'unknown' }}</span>
        <span>Checks · {{ item.checks?.replaceAll('_', ' ') ?? 'unknown' }}</span>
      </div>
      <div v-if="item.blocking.length" class="font-medium text-danger">
        {{ item.blocking.map(value => value.replaceAll('_', ' ')).join(' · ') }}
      </div>
      <span class="text-xs text-muted">Checked {{ date(item.observedAt) }}</span>
    </template>
    <div v-if="item.alerts.length" class="flex items-start gap-1.5 font-medium text-accent">
      <Icon :name="BellRing" :size="15" class="mt-0.5" />
      {{ githubEventNames(item.alerts) }}
    </div>
  </div>
</template>
