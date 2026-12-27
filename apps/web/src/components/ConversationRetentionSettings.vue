<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { getConversationRetention } from '../../../../packages/contracts/generated/getConversationRetention'
import { setConversationRetention } from '../../../../packages/contracts/generated/setConversationRetention'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import Modal from './Modal.vue'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

const days = ref<number | string>(7)
const reserve = ref<number | string>(0)
const reserveSupported = ref(false)
const loaded = ref(false)
const busy = ref(false)
const confirming = ref(false)
const error = ref('')

function validInteger(value: number | string, max: number) {
  return value !== '' && Number.isInteger(Number(value)) && Number(value) >= 0 && Number(value) <= max
}

const valid = computed(() => validInteger(days.value, 36500) && (!reserveSupported.value || validInteger(reserve.value, 65535)))

async function load() {
  busy.value = true
  error.value = ''
  try {
    const policy = await getConversationRetention(api, {})
    days.value = policy.inactivityDays
    reserve.value = policy.nativeReserveGiB ?? 0
    reserveSupported.value = policy.nativeReserveGiB != null
    loaded.value = true
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
  finally {
    busy.value = false
  }
}

onMounted(load)

function closeConfirmation() {
  if (busy.value)
    return
  confirming.value = false
  error.value = ''
}

async function save() {
  busy.value = true
  error.value = ''
  try {
    const policy = await setConversationRetention(api, {
      inactivityDays: Number(days.value),
      ...(reserveSupported.value ? { nativeReserveGiB: Number(reserve.value) } : {}),
    })
    days.value = policy.inactivityDays
    reserve.value = policy.nativeReserveGiB ?? 0
    reserveSupported.value = policy.nativeReserveGiB != null
    confirming.value = false
    analytics.track('installation_settings_saved', { section: 'retention' })
    notify('Conversation retention saved')
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <SettingsSection title="Automatic environment cleanup" description="Inactive environments are permanently removed, with their unpushed changes. 0 disables this.">
    <template #help>
      Remove working environments after this many days without activity, including existing conversations. On native machines that lack space for new work, inactive environments can be removed earlier. History, uploaded attachments, all published file versions and shared links are retained. Unpushed changes, tools stored in the environment and other working files are permanently removed. The next message starts a fresh environment and informs the agent. Use 0 to disable.
    </template>
    <UiAlert v-if="error && !confirming" class="my-4!">
      {{ error }}
      <UiButton
        v-if="!loaded"
        size="small"
        class="mt-3 flex rounded-full"
        :disabled="busy"
        @click="load"
      >
        Reload conversation retention
      </UiButton>
    </UiAlert>
    <form v-if="loaded" class="grid min-w-0 grid-cols-1 gap-4 py-5" @submit.prevent="confirming = true">
      <div class="relative min-w-0">
        <label>Days of inactivity<input
          v-model="days"
          type="number"
          min="0"
          max="36500"
          step="1"
          required
          :disabled="busy"
        ></label>
        <UiHelp corner about="Days of inactivity" text="Running agents, pending messages, open questions and scheduled wakeups are protected. The delay starts from the latest conversation activity or the end of the agent’s work. Reading a conversation does not restart the delay." />
      </div>
      <div v-if="reserveSupported" class="relative min-w-0">
        <label>Free space target per native machine (GiB)<input
          v-model="reserve"
          type="number"
          min="0"
          max="65535"
          step="1"
          required
          :disabled="busy"
          aria-describedby="native-disk-reserve-help"
        ></label>
        <UiHelp
          id="native-disk-reserve-help"
          corner
          about="Free space target per native machine"
          text="Cairn tries to keep this much disk space available after active reservations. The default is 64 GiB. Cairn can remove inactive environments in the background. Use 0 to turn off the reserve. An inactivity delay of 0 suspends the reserve."
        />
        <p class="mt-1 text-xs text-muted">
          Cairn can remove inactive environments to keep this space free.
        </p>
      </div>
      <UiButton type="submit" class="justify-self-start rounded-full" :disabled="busy || !valid">
        Save conversation retention
      </UiButton>
    </form>
    <p v-else-if="!error" role="status" class="py-4 text-[13px] text-muted">
      Loading conversation retention…
    </p>
    <Modal v-if="confirming" title="Save conversation retention?" @close="closeConfirmation">
      <div class="grid gap-4 px-6.5 py-6 text-sm phone:p-5">
        <p>
          {{ Number(days) === 0 ? 'Automatic environment cleanup will be disabled. Working files already removed cannot be recovered.' : `Working environments inactive for ${days} days will be permanently removed, including existing conversations. On native machines low on space, inactive environments can be removed earlier. History, uploaded attachments and published files are retained. Unpushed changes cannot be recovered.` }}
        </p>
        <p v-if="reserveSupported && Number(days) > 0 && Number(reserve) > 0">
          Cairn can permanently remove inactive working environments before a new conversation starts to keep {{ reserve }} GiB available per native machine.
        </p>
        <UiAlert v-if="error" class="my-0!">
          {{ error }}
        </UiAlert>
        <div class="flex flex-wrap justify-end gap-2">
          <UiButton class="rounded-full" :disabled="busy" @click="closeConfirmation">
            Cancel
          </UiButton>
          <UiButton
            variant="primary"
            class="rounded-full"
            :disabled="busy"
            @click="save"
          >
            Confirm retention
          </UiButton>
        </div>
      </div>
    </Modal>
  </SettingsSection>
</template>
