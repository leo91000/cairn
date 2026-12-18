<script setup lang="ts">
import { ref, watch } from 'vue'
import { previewSchedule } from '../../../../packages/contracts/generated/previewSchedule'
import { api } from '../api'
import { scheduleTimeFormatter } from '../schedule-time'
import UiButton from './UiButton.vue'

const props = defineProps<{ cron: string, timezone: string }>()
const occurrences = ref<string[]>([])
const previewError = ref('')
const previewing = ref(false)
let previewGeneration = 0

watch(() => [props.cron, props.timezone], () => {
  previewGeneration++
  occurrences.value = []
  previewError.value = ''
  previewing.value = false
})

async function preview() {
  const generation = ++previewGeneration
  previewing.value = true
  occurrences.value = []
  previewError.value = ''
  try {
    const result = await previewSchedule(api, { cron: props.cron.trim(), timezone: props.timezone.trim(), count: 5 })
    if (generation === previewGeneration) {
      occurrences.value = result.occurrences.map(scheduleTimeFormatter(result.timezone))
    }
  }
  catch (error) {
    if (generation === previewGeneration)
      previewError.value = (error as Error).message
  }
  finally {
    if (generation === previewGeneration)
      previewing.value = false
  }
}
</script>

<template>
  <div class="grid justify-items-start gap-2">
    <UiButton
      type="button"
      size="small"
      :disabled="previewing || !cron.trim() || !timezone.trim()"
      @click="preview"
    >
      Preview next runs
    </UiButton>
    <p v-if="previewError" role="alert" class="m-0! text-sm text-coral">
      {{ previewError }}
    </p>
    <ul v-if="occurrences.length" aria-label="Upcoming runs" class="m-0! grid gap-1 pl-5 text-sm text-muted">
      <li v-for="(time, index) in occurrences" :key="index">
        {{ time }}
      </li>
    </ul>
  </div>
</template>
