<script setup lang="ts">
import type { Account } from '../../../../packages/contracts/accounts'
import { computed, useId } from 'vue'
import {
  generalWindows,
  lowPercent,
  providers,
  remainingPercent,
} from '../../../../packages/contracts/accounts'
import { resetLabel, windowName } from '../accounts'
import { engineFor } from '../engine-cards'
import { ChevronRight } from '../icons'
import AccountBadge from './AccountBadge.vue'
import Icon from './Icon.vue'
import ProviderMark from './ProviderMark.vue'
import UsageBar from './UsageBar.vue'

// One account: who it is, the usage it has left, what runs on it and whether it needs you.
const props = defineProps<{ account: Account, selected?: boolean }>()
defineEmits<{ open: [] }>()
const id = useId()
const engine = computed(() => props.account.provider === 'acp' ? engineFor(props.account.modelProvider) : undefined)
const subtitle = computed(() => engine.value?.label ?? props.account.email ?? props.account.modelProviderName?.split(' · manifest ')[0])
const geminiWindows = computed(() => {
  const windows = props.account.antigravityQuota?.windows ?? []
  const periods = { '5-hour window · Gemini Models': '5 h', 'Weekly · Gemini Models': 'Week' }
  return Object.entries(periods).flatMap(([label, name]) => {
    const window = windows.find(window => window.label === label)
    return window
      ? [{
          id: window.id,
          name,
          label: window.label,
          remaining: window.remainingPercent,
          resetsAt: window.resetsAt ?? null,
        }]
      : []
  })
})
const windows = computed(() => {
  if (geminiWindows.value.length)
    return geminiWindows.value
  return generalWindows(props.account.usage).slice(0, 2).map(window => ({
    id: window.id,
    label: window.label,
    name: windowName(window),
    remaining: remainingPercent(window),
    resetsAt: window.resetsAt,
  }))
})
// What the bars measure when it is not the account as a whole, and whether the reading is old.
const reading = computed(() => {
  if (!geminiWindows.value.length)
    return props.account.stale ? 'Out of date' : ''
  if (props.account.antigravityQuota?.error)
    return 'Gemini · Check failed'
  if (props.account.antigravityQuota?.stale)
    return 'Gemini · Out of date'
  return 'Gemini'
})
const running = computed(() => props.account.activeChatIds.length)
const paused = computed(() => props.account.status === 'paused')
const muted = computed(() => {
  if (paused.value)
    return true
  if (geminiWindows.value.length) {
    const quota = props.account.antigravityQuota
    return Boolean(quota?.stale || quota?.error)
  }

  return props.account.stale
})
// The short name of the row says who the account is. Its description reads the rest of the row, bars left out.
const description = computed(() => {
  const usage = windows.value.flatMap((window, index) => [
    `${id}-left-${index}`,
    ...(window.resetsAt ? [`${id}-reset-${index}`] : []),
  ])
  if (!windows.value.length)
    usage.push(`${id}-note`)
  else if (reading.value)
    usage.unshift(`${id}-reading`)
  return [`${id}-state`, `${id}-provider`, ...usage].join(' ')
})
// The badge already says when the account needs signing in.
const note = computed(() => {
  const { state, usage } = props.account
  if (state !== 'ready')
    return ''
  if (props.account.provider === 'antigravity' && props.account.modelProvider === 'google') {
    const quota = props.account.antigravityQuota
    if (quota?.error)
      return 'Usage unavailable'
    return quota?.windows.length ? 'See quotas in account details' : 'Usage not checked'
  }

  if (usage?.error)
    return 'Usage unavailable'
  if (props.account.provider === 'antigravity')
    return 'Usage not reported by Antigravity'
  return props.account.modelProvider && props.account.modelProvider !== 'opencode-go' ? 'Usage not reported by provider' : 'Usage not reported yet'
})
</script>

<template>
  <button
    type="button"
    class="account-row group grid w-full grid-cols-[minmax(0,1.1fr)_minmax(0,2fr)_auto_1rem] items-center gap-x-6 gap-y-3 px-5 py-4 text-left transition-colors hover:bg-hover/40 focus-visible:-outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent @max-[740px]:grid-cols-[minmax(0,1fr)_auto] @max-[740px]:gap-x-3 @max-[740px]:px-4"
    :class="{ 'bg-soft/40': selected }"
    :aria-label="`${account.name}, ${subtitle ?? 'not signed in'}`"
    :aria-describedby="description"
    @click="$emit('open')"
  >
    <span class="flex min-w-0 items-center gap-3.5">
      <ProviderMark :provider="account.provider" :engine="engine" :class="{ 'opacity-55 grayscale': paused }" />
      <span class="min-w-0 leading-snug">
        <span class="block truncate text-[14px] font-semibold">{{ account.name }}</span>
        <span :id="`${id}-provider`" class="block truncate text-[13px] text-muted">{{ engine?.label ?? providers[account.provider].label }}<template v-if="account.plan"> · {{ account.plan }}</template></span>
        <span v-if="!engine || account.email" class="block truncate text-xs text-muted">{{ engine ? account.email : subtitle ?? 'Not signed in' }}</span>
      </span>
    </span>
    <span v-if="windows.length" class="grid min-w-0 gap-x-6 gap-y-1.5 @max-[740px]:order-last @max-[740px]:col-span-2 @max-[740px]:gap-x-4" :class="windows.length > 1 ? 'grid-cols-2' : 'grid-cols-1'">
      <span v-if="reading" :id="`${id}-reading`" class="col-span-full text-xs text-muted">{{ reading }}</span>
      <span v-for="(window, index) in windows" :key="window.id" class="grid min-w-0 content-start gap-1 text-xs">
        <span :id="`${id}-left-${index}`" class="flex min-w-0 items-baseline justify-between gap-2">
          <span class="truncate text-muted">{{ window.name }}</span>
          <span class="shrink-0 font-semibold tabular-nums" :class="muted ? 'text-muted' : window.remaining <= 0 ? 'text-danger' : window.remaining < lowPercent ? 'text-warning' : 'text-ink'">{{ Math.round(window.remaining) }}% left</span>
        </span>
        <UsageBar :remaining="window.remaining" :muted="muted" :label="`${account.name} ${window.label} remaining`" />
        <span v-if="window.resetsAt" :id="`${id}-reset-${index}`" class="truncate text-muted">{{ resetLabel(window.resetsAt) }}</span>
      </span>
    </span>
    <span v-else :id="`${id}-note`" class="truncate text-[13px] text-muted @max-[740px]:order-last @max-[740px]:col-span-2">{{ note }}</span>
    <span :id="`${id}-state`" class="flex min-w-24 flex-col items-end gap-1.5 text-xs text-muted @max-[740px]:min-w-0">
      <AccountBadge :account="account" />
      <span class="inline-flex items-center gap-1.5" :class="running ? 'font-semibold text-accent' : '@max-[740px]:hidden'" :title="`${running} of ${account.maxConcurrentRuns} parallel runs`">
        <span v-if="account.maxConcurrentRuns <= 8" class="inline-flex items-center gap-[3px]" aria-hidden="true">
          <span
            v-for="slot in account.maxConcurrentRuns"
            :key="slot"
            class="size-[7px] rounded-full"
            :class="slot <= running ? 'bg-accent' : 'bg-hover ring-1 ring-line'"
          />
        </span>
        <template v-if="account.maxConcurrentRuns > 8">{{ running }} of {{ account.maxConcurrentRuns }} running</template>
        <template v-else-if="running">{{ running }} running</template>
      </span>
    </span>
    <Icon :name="ChevronRight" :size="16" class="text-subtle transition-transform group-hover:translate-x-0.5 @max-[740px]:hidden" />
  </button>
</template>
