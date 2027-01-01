<script setup lang="ts">
import type { IconName } from '../icons'
import Icon from './Icon.vue'

defineProps<{ label: string, icon: IconName, count?: number }>()
</script>

<template>
  <button
    type="button"
    class="relative inline-flex size-11 shrink-0 items-center justify-center rounded-full text-muted hover:bg-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-accent"
    :aria-label="label"
    :title="label"
  >
    <Icon :name="icon" :size="20" />
    <span v-if="count" aria-hidden="true" class="absolute top-0 right-0 min-w-4 rounded-full bg-accent px-1 text-center text-[10px] leading-4 font-bold text-surface">{{ count > 99 ? '99+' : count }}</span>
  </button>
</template>
