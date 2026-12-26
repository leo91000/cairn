<script setup lang="ts">
// The three stones of Cairn. While an account is being set up, those still to be laid stay grey.
withDefaults(defineProps<{ lit?: 1 | 2 | 3 }>(), { lit: 3 })
</script>

<template>
  <span class="relative block" aria-hidden="true">
    <img
      src="/brand/cairn-stones.webp"
      alt=""
      class="block w-full"
      :class="lit < 3 ? 'opacity-20 grayscale' : ''"
    >
    <img
      v-if="lit < 3"
      src="/brand/cairn-stones.webp"
      alt=""
      class="absolute inset-0 w-full"
      :class="lit === 1
        ? '[clip-path:polygon(0_100%,0_84%,8%_72%,20%_63.5%,29%_62.8%,40%_61.6%,52%_59.5%,62%_56.8%,71%_53.6%,80%_53%,100%_66%,100%_100%)]'
        : '[clip-path:polygon(0_100%,0_24%,34%_25.5%,45%_28%,56%_31.5%,66%_33.5%,75%_33%,82%_30%,100%_30%,100%_100%)]'"
    >
  </span>
</template>
