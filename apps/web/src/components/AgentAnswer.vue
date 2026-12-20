<script setup lang="ts">
import type { ArtifactResolver } from '../markdown-media'
import { computed, inject, provide } from 'vue'
import { replyParts } from '../interactive-reply'
import { decisionSource } from '../reply-decision'
import { attachToDraft, inspectArtifact } from '../reply-inspection'
import ActivityContent from './ActivityContent.vue'
import InteractiveReply from './InteractiveReply.vue'

const props = defineProps<{
  content: string
  resolveArtifact?: ArtifactResolver
  streaming?: boolean
  canDraft?: boolean
  forkSource?: number
  entryId?: string
}>()
const emit = defineEmits<{ draft: [summary: string] }>()
const attach = inject(attachToDraft, undefined)
if (attach)
  provide(attachToDraft, () => props.canDraft ? attach() : undefined)
provide(decisionSource, () => props.forkSource)
provide(inspectArtifact, (id, source) => props.resolveArtifact?.(id, source))
const parts = computed(() => replyParts(props.content))
</script>

<template>
  <template v-for="(part, index) in parts" :key="'text' in part ? index : part.id">
    <!-- Only the tail of the reply is still streaming. -->
    <ActivityContent
      v-if="'text' in part"
      :content="part.text"
      reply
      :streaming="streaming && index === parts.length - 1"
      :resolve-artifact="resolveArtifact"
    />
    <InteractiveReply
      v-else
      :block="part"
      :streaming="streaming"
      :can-draft="canDraft"
      :message-id="entryId"
      @draft="emit('draft', $event)"
    />
  </template>
</template>
