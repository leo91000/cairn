<script setup lang="ts">
import type { ChatPlanSettings } from '../../../../packages/contracts/generated/typescript/ChatPlanSettings'
import { onMounted, ref } from 'vue'
import { getChatPlanSettings } from '../../../../packages/contracts/generated/getChatPlanSettings'
import { saveChatPlanSettings } from '../../../../packages/contracts/generated/saveChatPlanSettings'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiSwitch from './UiSwitch.vue'

const settings = ref<ChatPlanSettings>()
const busy = ref(false)
const error = ref('')

async function load() {
  error.value = ''
  try {
    settings.value = await getChatPlanSettings(api, {})
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
}

async function toggle() {
  if (!settings.value || busy.value)
    return
  busy.value = true
  error.value = ''
  try {
    settings.value = await saveChatPlanSettings(api, { ...settings.value, enabled: !settings.value.enabled })
    analytics.track('installation_settings_saved', { section: 'plan', enabled: settings.value.enabled })
    notify('Chat plan settings saved')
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
  <SettingsSection title="Chat Plan mode">
    <UiAlert v-if="error" class="my-4!">
      {{ error }}
      <UiButton
        size="small"
        class="mt-3 flex rounded-full"
        :disabled="busy"
        @click="load"
      >
        Reload chat plan settings
      </UiButton>
    </UiAlert>
    <SettingsRow v-if="settings">
      <template #label>
        <p class="cursor-pointer text-sm font-semibold text-ink" @click="toggle">
          Offer Plan in the composer
        </p>
      </template>
      <template #detail>
        <p class="mt-0.5 text-[13px] leading-relaxed text-muted">
          Disabled by default. With Codex, Claude Code or Antigravity, Plan explores and proposes an approach before you choose to implement it. Already accepted plan requests keep their restrictions when disabled.
        </p>
      </template>
      <UiSwitch
        :model-value="settings.enabled"
        label="Offer Plan in the composer"
        :disabled="busy"
        class="self-start"
        @update:model-value="toggle"
      />
    </SettingsRow>
    <p v-else-if="!error" role="status" class="py-4 text-[13px] text-muted">
      Loading chat plan settings…
    </p>
  </SettingsSection>
</template>
