<script setup lang="ts">
import type { DiskNoticeEntry } from '../activity'
import type { CompactionEntry } from '../context-usage'
import { computed } from 'vue'
import { compactionText } from '../context-usage'
import {
  HardDrive,
  Hourglass,
  Layers,
  Target,
} from '../icons'
import Icon from './Icon.vue'

const props = defineProps<{
  compaction?: CompactionEntry
  currentExpiration?: boolean
  disk?: DiskNoticeEntry
  goal?: boolean
}>()

const GIB = 1024 ** 3

function formatAllowance(bytes: number) {
  const gib = bytes / GIB
  return Math.abs(gib - Math.round(gib)) < 0.05 ? `${Math.round(gib)} GiB` : `${gib.toFixed(1)} GiB`
}

function formatUsed(bytes: number) {
  return `${(bytes / GIB).toFixed(1)} GiB`
}

function usageSummary(used?: number, allowance?: number) {
  if (used != null && allowance != null)
    return `${formatUsed(used)} / ${formatAllowance(allowance)} used`
  if (used != null)
    return `${formatUsed(used)} used`
  return ''
}

function diskText(disk: DiskNoticeEntry) {
  const allowance = disk.allowanceBytes != null ? formatAllowance(disk.allowanceBytes) : ''
  const usage = usageSummary(disk.usedBytes, disk.allowanceBytes)
  switch (disk.reason) {
    case 'granted':
      return {
        title: allowance ? `Disk expanded to ${allowance}` : 'Disk expanded',
        detail: disk.usedBytes != null ? `${formatUsed(disk.usedBytes)} used` : '',
      }
    case 'task-limit':
      return { title: 'Disk growth limit reached', detail: usage }
    case 'waiting-conversation':
    case 'shared-capacity':
      return {
        title: 'Disk space low',
        detail: [usage, 'shared capacity full'].filter(Boolean).join(' · '),
      }
    default:
      return {
        title: 'Disk space low',
        detail: [usage, 'checking capacity'].filter(Boolean).join(' · '),
      }
  }
}

const warning = computed(() =>
  props.compaction?.state === 'failed'
  || (props.disk != null && ['task-limit', 'waiting-conversation', 'shared-capacity'].includes(props.disk.reason)),
)

const text = computed(() => props.compaction
  ? compactionText(props.compaction)
  : props.disk
    ? diskText(props.disk)
    : props.goal
      ? { title: 'Continuing toward the goal', detail: '' }
      : {
          title: 'Environment expired',
          detail: props.currentExpiration ? 'Next message starts fresh with history. Unpushed changes are lost.' : '',
        })
</script>

<template>
  <div
    class="my-4 flex items-center gap-3 text-2xs"
    :class="warning ? 'text-coral' : 'text-muted'"
    role="note"
    :data-testid="compaction ? 'context-compaction' : disk ? 'runtime-disk-notice' : goal ? 'goal-continuation' : 'environment-expiration'"
    :aria-busy="compaction?.state === 'running'"
  >
    <span class="h-px flex-1 bg-line" aria-hidden="true" />
    <span class="flex min-w-0 max-w-[85%] flex-wrap items-center justify-center gap-x-2 gap-y-0.5 text-center">
      <span class="inline-flex items-center gap-1.5 font-semibold"><Icon :name="compaction ? Layers : disk ? HardDrive : goal ? Target : Hourglass" :size="13" />{{ text.title }}</span>
      <span v-if="text.detail">{{ text.detail }}</span>
    </span>
    <span class="h-px flex-1 bg-line" aria-hidden="true" />
  </div>
</template>
