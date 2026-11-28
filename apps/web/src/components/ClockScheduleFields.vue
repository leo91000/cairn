<script setup lang="ts">
import type { HookRuleTrigger } from '../../../../packages/contracts/generated/typescript/HookRuleTrigger'
import { computed, ref, watch } from 'vue'
import { previewSchedule } from '../../../../packages/contracts/generated/previewSchedule'
import { api } from '../api'
import {
  localDateTime,
  scheduleDisplayZone,
  scheduledTimestamp,
  scheduleTimeFormatter,
} from '../schedule-time'
import UiButton from './UiButton.vue'

type ClockTrigger = Extract<HookRuleTrigger, { type: 'clock' }>

const model = defineModel<ClockTrigger>({ required: true })
const mode = ref<'cron' | 'once'>(model.value.cron == null ? 'once' : 'cron')
const timezone = ref(model.value.timezone)
const dateZone = computed(() => scheduleDisplayZone(timezone.value.trim()))
const cron = ref(model.value.cron ?? '0 9 * * *')
const date = ref('')
const occurrences = ref<string[]>([])
const previewError = ref('')
const previewing = ref(false)
let previewGeneration = 0
const savedAt = model.value.at
const savedZone = timezone.value.trim()
if (savedAt != null) {
  try {
    date.value = localDateTime(savedAt, dateZone.value)
  }
  catch {
    // A malformed stored date leaves an editable empty date field.
  }
}

const savedDate = date.value

watch([mode, timezone, cron, date], () => {
  previewGeneration++
  occurrences.value = []
  previewError.value = ''
  previewing.value = false
  const zone = timezone.value.trim()
  const sameDate = savedAt != null && date.value === savedDate && zone === savedZone
  model.value = mode.value === 'cron'
    ? { type: 'clock', cron: cron.value.trim(), timezone: zone }
    : { type: 'clock', at: sameDate ? savedAt : scheduledTimestamp(date.value, dateZone.value), timezone: zone }
})

async function preview() {
  const generation = ++previewGeneration
  previewing.value = true
  occurrences.value = []
  previewError.value = ''
  try {
    const result = await previewSchedule(api, { cron: cron.value.trim(), timezone: timezone.value.trim(), count: 5 })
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
  <div class="grid gap-3">
    <label>
      Schedule
      <select v-model="mode">
        <option value="cron">Recurring</option>
        <option value="once">One time</option>
      </select>
    </label>
    <label v-if="mode === 'cron'">
      Cron (five fields)
      <input v-model="cron" placeholder="0 9 * * *" required>
    </label>
    <label v-else>
      {{ dateZone === timezone.trim() ? 'Date and time' : 'Date and time (UTC)' }}
      <input v-model="date" type="datetime-local" required>
    </label>
    <label>
      Time zone
      <input v-model="timezone" placeholder="Europe/Paris" required>
    </label>
    <div v-if="mode === 'cron'" class="grid justify-items-start gap-2">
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
  </div>
</template>
