<script setup lang="ts">
import type { Engine } from '../engine-cards'

defineProps<{ engine: Engine, size: number }>()
</script>

<template>
  <svg
    aria-hidden="true"
    viewBox="0 0 24 24"
    fill="currentColor"
    fill-rule="evenodd"
    :width="size"
    :height="size"
    class="shrink-0"
  >
    <path :d="engine.path" />
  </svg>
</template>
