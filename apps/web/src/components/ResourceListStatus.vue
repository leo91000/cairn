<script setup lang="ts">
import { computed, watch } from 'vue'
import {
  checkResourceList,
  listStatus,
  refresh,
  state,
  usableAgentStatus,
} from '../api'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ kind: keyof typeof listStatus, errorsOnly?: boolean }>()
const status = computed(() => {
  const list = listStatus[props.kind]
  if (props.kind === 'agents' && list.phase !== 'error' && usableAgentStatus.value.phase === 'error')
    return usableAgentStatus.value
  return list
})
const label = computed(() => props.kind === 'mcps' ? 'connections' : props.kind)

if (!props.errorsOnly)
  watch(() => props.kind, checkResourceList, { immediate: true })

function retry() {
  void refresh().catch(() => {
    // Each list reports its own error.
  })
}
</script>

<template>
  <UiAlert v-if="status.phase === 'error'">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <span>{{ status.message || `Could not load ${label}.` }}</span>
      <UiButton size="small" @click="retry">
        Try again
      </UiButton>
    </div>
  </UiAlert>
  <p v-else-if="!errorsOnly && status.phase === 'loading' && !state[kind].length" role="status" class="py-8 text-center text-sm text-muted">
    Loading {{ label }}…
  </p>
</template>
