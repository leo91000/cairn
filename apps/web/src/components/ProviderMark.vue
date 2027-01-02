<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { Engine } from '../engine-cards'
import { brands } from '../accounts'
import EngineMark from './EngineMark.vue'
import Icon from './Icon.vue'

withDefaults(defineProps<{ provider: Provider, engine?: Engine, size?: number }>(), { size: 38 })
</script>

<template>
  <span
    class="grid shrink-0 place-items-center rounded-[30%]"
    :class="brands[provider].tile"
    :style="{ width: `${size}px`, height: `${size}px` }"
    aria-hidden="true"
  >
    <EngineMark v-if="engine" :engine="engine" :size="Math.round(size * 0.6)" />
    <Icon v-else :name="brands[provider].icon" :size="Math.round(size * 0.5)" />
  </span>
</template>
