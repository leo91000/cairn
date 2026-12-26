<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { state } from '../api'
import { beaconAccountFetch } from '../beacon-account-fetch'
import { House, RefreshCw } from '../icons'
import { iconButton } from '../ui'
import Icon from './Icon.vue'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

defineProps<{ level?: 'h2' | 'h3' }>()
const emit = defineEmits<{ accepted: [installationId: string] }>()
const invitations = ref<Array<{
  id: string
  installationId: string
  installationName: string
  ownerEmail: string
}>>([])
const busy = ref(false)
const error = ref('')

async function load() {
  busy.value = true
  error.value = ''
  try {
    const response = await beaconAccountFetch('/api/account/invitations')
    if (!response.ok)
      throw new Error('Unable to load invitations.')
    invitations.value = await response.json()
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to load invitations.'
  }
  finally {
    busy.value = false
  }
}

async function accept(invitation: typeof invitations.value[number]) {
  busy.value = true
  error.value = ''
  try {
    const response = await beaconAccountFetch(`/api/account/invitations/${encodeURIComponent(invitation.id)}/accept`, {
      method: 'POST',
      headers: { 'X-CSRF-Token': state.csrf },
    })
    if (!response.ok) {
      const value = await response.json()
      throw new Error(value.error || 'Unable to accept invitation.')
    }

    emit('accepted', invitation.installationId)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to accept invitation.'
  }
  finally {
    busy.value = false
  }
}

onMounted(load)
</script>

<template>
  <SettingsSection title="Pending invitations" label="Pending invitations" :level="level">
    <template #action>
      <button
        type="button"
        :class="iconButton"
        :disabled="busy"
        aria-label="Refresh invitations"
        title="Refresh invitations"
        @click="load"
      >
        <Icon :name="RefreshCw" :size="16" />
      </button>
    </template>
    <p v-if="!invitations.length" class="py-4 text-[13px] text-muted">
      {{ busy ? 'Loading your invitations…' : error ? 'Your invitations could not be read.' : 'Nobody has invited you to an installation.' }}
    </p>
    <ul>
      <SettingsRow
        v-for="invitation in invitations"
        :key="invitation.id"
        tag="li"
        :icon="House"
        :label="invitation.installationName"
        :detail="`Invited by ${invitation.ownerEmail}`"
      >
        <UiButton
          size="small"
          variant="primary"
          class="rounded-full"
          :disabled="busy"
          @click="accept(invitation)"
        >
          Accept invitation
        </UiButton>
      </SettingsRow>
    </ul>
    <UiAlert v-if="error" class="mt-0! mb-4!">
      {{ error }}
    </UiAlert>
  </SettingsSection>
</template>
