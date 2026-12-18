<script setup lang="ts">
import type { WaitLink } from '../chat-wait'
import { ArrowUpRight } from '../icons'
import Icon from './Icon.vue'

defineProps<{ links?: WaitLink[] }>()
</script>

<template>
  <span v-if="links?.length" class="flex flex-wrap gap-x-4">
    <a
      v-for="link in links"
      :key="link.url"
      :href="link.url"
      target="_blank"
      rel="noopener noreferrer"
      class="inline-flex min-h-9 items-center gap-1 text-xs font-semibold text-accent hover:underline"
    >
      {{ link.label }}<Icon :name="ArrowUpRight" :size="14" />
    </a>
  </span>
</template>
