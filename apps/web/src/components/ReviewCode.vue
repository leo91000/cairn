<script setup lang="ts">
import { computed } from 'vue'
import { reviewHighlight } from '../review-highlight'

const props = defineProps<{ path: string, text: string }>()
const html = computed(() => reviewHighlight(props.path, props.text))
</script>

<template>
  <code v-if="html" dir="ltr" v-html="html" />
  <code v-else dir="ltr">{{ text }}</code>
</template>
