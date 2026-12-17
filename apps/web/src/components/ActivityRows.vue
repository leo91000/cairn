<script setup lang="ts">
import { onBeforeMount, onBeforeUpdate } from 'vue'
import { MessageTimes } from '../message-times'

// The slot reads the timeline in its own render effect. Changes to the
// feed's scroll controls and loading banner need not revisit every row.
// Leave the rows as direct DOM children for anchoring and selection.
const messageTimes = new MessageTimes()
onBeforeMount(() => messageTimes.beginRender())
onBeforeUpdate(() => messageTimes.beginRender())
</script>

<template>
  <slot :message-times="messageTimes" />
</template>
