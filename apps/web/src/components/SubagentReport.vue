<script setup lang="ts">
import type { ActivityArtifact } from '../activity'
import { useArtifactDetail } from '../activity-details'
import ActivityContent from './ActivityContent.vue'

const props = defineProps<{ agent: ActivityArtifact }>()
// The conversation carries a long report shortened: an opened subagent reads it whole.
const agent = useArtifactDetail(() => props.agent, () => true).artifact
</script>

<template>
  <div v-if="agent.subagent!.result || agent.subagent!.message" class="rounded-card border border-line bg-surface px-3 py-2" data-testid="subagent-report">
    <p class="m-0! text-2xs font-semibold text-muted">
      {{ agent.subagent!.result ? 'Report' : 'Latest message' }}
    </p>
    <ActivityContent :content="agent.subagent!.result || agent.subagent!.message" />
  </div>
</template>
