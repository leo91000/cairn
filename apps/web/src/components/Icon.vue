<script setup lang="ts">
import type { IconName } from '../icons'
import { iconBase } from '../ui'

withDefaults(defineProps<{ name: IconName, size?: number }>(), { size: 18 })
</script>

<template>
  <i
    aria-hidden="true"
    class="size-(--icon-size)"
    :class="[iconBase, name]"
    :style="{ '--icon-size': `${size}px` }"
  />
</template>
