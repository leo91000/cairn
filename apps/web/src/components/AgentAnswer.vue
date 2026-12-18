<script setup lang="ts">
import type { ArtifactResolver } from '../markdown-media'
import { computed } from 'vue'
import { replyParts } from '../interactive-reply'
import ActivityContent from './ActivityContent.vue'
import InteractiveReply from './InteractiveReply.vue'

const props = defineProps<{
  content: string
  resolveArtifact?: ArtifactResolver
  streaming?: boolean
  canDraft?: boolean
}>()
const emit = defineEmits<{ draft: [summary: string] }>()
const parts = computed(() => replyParts(props.content))
</script>

<template>
  <template v-for="(part, index) in parts" :key="'text' in part ? index : part.id">
    <ActivityContent v-if="'text' in part" :content="part.text" :resolve-artifact="resolveArtifact" />
    <InteractiveReply
      v-else
      :block="part"
      :streaming="streaming"
      :can-draft="canDraft"
      @draft="emit('draft', $event)"
    />
  </template>
</template>
