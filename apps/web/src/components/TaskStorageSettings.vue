<script setup lang="ts">
import type { TaskStorageLimits } from '../../../../packages/contracts/generated/typescript/TaskStorageLimits'
import { computed, onMounted, ref } from 'vue'
import { getTaskStorageLimits } from '../../../../packages/contracts/generated/getTaskStorageLimits'
import { saveTaskStorageLimits } from '../../../../packages/contracts/generated/saveTaskStorageLimits'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import { useBusyFocus } from '../navigation-focus'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

const maximumHelp = 'Choose 32–1,024 GiB. New installations default to 150 GiB. Machine budgets and host reserves still apply.\n\nChanges limit future growth. Space already granted to running or saved workspaces is preserved, and existing larger workspaces cannot grow further. No files are deleted.'
const current = ref<TaskStorageLimits>()
const maximum = ref<number | string>(150)
const busy = ref(false)
const section = ref<InstanceType<typeof SettingsSection>>()
// Nothing is left to save after a success: the title takes over from the button.
useBusyFocus(() => busy.value, () => section.value?.heading, () => section.value?.heading?.closest('section'))
const error = ref('')
const number = computed(() => Number(maximum.value))
const valid = computed(() => maximum.value !== '' && Number.isInteger(number.value) && number.value >= 32 && number.value <= 1024)
const changed = computed(() => current.value && number.value !== current.value.maxDiskGiB)

async function load() {
  busy.value = true
  error.value = ''
  try {
    current.value = await getTaskStorageLimits(api, {})
    maximum.value = current.value.maxDiskGiB
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
  finally {
    busy.value = false
  }
}

async function save() {
  if (!current.value || !valid.value || !changed.value || busy.value)
    return
  busy.value = true
  error.value = ''
  try {
    current.value = await saveTaskStorageLimits(api, { ...current.value, maxDiskGiB: number.value })
    maximum.value = current.value.maxDiskGiB
    analytics.track('installation_settings_saved', { section: 'storage' })
    notify('Task storage limit saved')
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
  finally {
    busy.value = false
  }
}

onMounted(load)
</script>

<template>
  <SettingsSection ref="section" title="Storage per task">
    <template #help>
      New native conversations usually start with 4 or 8 GiB. Large projects can start with up to 32 GiB. Native workspaces can grow as needed, up to this installation-wide limit. The workspace and managed temporary files count together.
    </template>
    <UiAlert v-if="error" class="my-4!">
      {{ error }}
      <UiButton
        size="small"
        class="mt-3 flex rounded-full"
        :disabled="busy"
        @click="load"
      >
        Reload saved limit
      </UiButton>
    </UiAlert>
    <form v-if="current" class="grid min-w-0 grid-cols-1 gap-3 py-5" @submit.prevent="save">
      <div class="flex min-w-0 flex-wrap items-end gap-2">
        <div class="relative min-w-0 flex-1 basis-48">
          <label>Maximum disk per task (GiB)<input
            v-model="maximum"
            type="number"
            min="32"
            max="1024"
            step="1"
            required
            :disabled="busy"
          ></label>
          <UiHelp corner about="Maximum disk per task" :text="maximumHelp" />
        </div>
        <UiButton type="submit" class="rounded-full" :disabled="busy || !valid || !changed">
          {{ busy ? 'Saving…' : 'Save task storage limit' }}
        </UiButton>
      </div>
      <p class="text-[13px] leading-relaxed text-muted">
        32–1,024 GiB. Larger workspaces cannot grow further.
      </p>
    </form>
    <p v-else-if="busy" role="status" class="py-4 text-[13px] text-muted">
      Loading task storage limit…
    </p>
  </SettingsSection>
</template>
