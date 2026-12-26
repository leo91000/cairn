<script setup lang="ts">
import { computed } from 'vue'

// An account has no picture: its first letter stands for it.
const props = withDefaults(defineProps<{ email: string, large?: boolean }>(), { large: false })
const initial = computed(() => (props.email.match(/[\p{L}\p{N}]/u)?.[0] ?? '?').toUpperCase())
</script>

<template>
  <span
    class="grid shrink-0 place-items-center rounded-full bg-soft font-heading font-bold text-accent"
    :class="large ? 'size-19 text-[30px] phone:size-15 phone:text-2xl' : 'size-9.5 text-[15px]'"
    aria-hidden="true"
  >{{ initial }}</span>
</template>
