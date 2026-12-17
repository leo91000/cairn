<script setup lang="ts">
import type { HookRuleTrigger } from '../../../../packages/contracts/generated/typescript/HookRuleTrigger'
import { computed, ref, watch } from 'vue'
import {
  localDateTime,
  scheduleDisplayZone,
  scheduledTimestamp,
} from '../schedule-time'
import ClockPreview from './ClockPreview.vue'

type ClockTrigger = Extract<HookRuleTrigger, { type: 'clock' }>

const model = defineModel<ClockTrigger>({ required: true })
const mode = ref<'cron' | 'once'>(model.value.cron == null ? 'once' : 'cron')
const timezone = ref(model.value.timezone)
const dateZone = computed(() => scheduleDisplayZone(timezone.value.trim()))
const cron = ref(model.value.cron ?? '0 9 * * *')
const date = ref('')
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
  const zone = timezone.value.trim()
  const sameDate = savedAt != null && date.value === savedDate && zone === savedZone
  model.value = mode.value === 'cron'
    ? { type: 'clock', cron: cron.value.trim(), timezone: zone }
    : { type: 'clock', at: sameDate ? savedAt : scheduledTimestamp(date.value, dateZone.value), timezone: zone }
})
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
    <ClockPreview v-if="mode === 'cron'" :cron="cron" :timezone="timezone" />
  </div>
</template>
