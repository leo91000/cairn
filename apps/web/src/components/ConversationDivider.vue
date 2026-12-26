<script setup lang="ts">
import type { CompactionEntry } from '../context-usage'
import { computed } from 'vue'
import { compactionText } from '../context-usage'
import { Hourglass, Layers, Target } from '../icons'
import Icon from './Icon.vue'

const props = defineProps<{ compaction?: CompactionEntry, currentExpiration?: boolean, goal?: boolean }>()
const text = computed(() => props.compaction
  ? compactionText(props.compaction)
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
    :class="compaction?.state === 'failed' ? 'text-coral' : 'text-muted'"
    role="note"
    :data-testid="compaction ? 'context-compaction' : goal ? 'goal-continuation' : 'environment-expiration'"
    :aria-busy="compaction?.state === 'running'"
  >
    <span class="h-px flex-1 bg-line" aria-hidden="true" />
    <span class="flex min-w-0 max-w-[85%] flex-wrap items-center justify-center gap-x-2 gap-y-0.5 text-center">
      <span class="inline-flex items-center gap-1.5 font-semibold"><Icon :name="compaction ? Layers : goal ? Target : Hourglass" :size="13" />{{ text.title }}</span>
      <span v-if="text.detail">{{ text.detail }}</span>
    </span>
    <span class="h-px flex-1 bg-line" aria-hidden="true" />
  </div>
</template>
