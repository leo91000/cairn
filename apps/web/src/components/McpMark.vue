<script setup lang="ts">
import { identityColor, initial } from '../signal'

// An MCP connection's identity: its initial on a stable colour, like agents and projects.
const props = withDefaults(defineProps<{
  name: string
  identity: string
  size?: number
  muted?: boolean
}>(), { size: 36 })
</script>

<template>
  <span
    aria-hidden="true"
    class="grid shrink-0 place-items-center font-heading font-extrabold text-white"
    :class="muted ? 'opacity-55 grayscale' : ''"
    :style="{
      width: `${props.size}px`,
      height: `${props.size}px`,
      borderRadius: `${Math.round(props.size * 0.28)}px`,
      fontSize: `${Math.round(props.size * 0.42)}px`,
      background: identityColor(props.identity || props.name),
    }"
  >{{ initial(props.name) }}</span>
</template>
