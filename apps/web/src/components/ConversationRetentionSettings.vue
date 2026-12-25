<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { getConversationRetention } from '../../../../packages/contracts/generated/getConversationRetention'
import { setConversationRetention } from '../../../../packages/contracts/generated/setConversationRetention'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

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

onMounted(async () => {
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
})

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
  <section class="panel border-b border-line settings-section mb-5.5 px-0 py-7 phone:py-5">
    <h2>Automatic environment cleanup</h2>
    <p class="text-sm text-muted my-3">
      Remove working environments after this many days without activity, including existing conversations. On native machines that lack space for new work, inactive environments can be removed earlier. History, uploaded attachments, all published file versions and shared links are retained. Unpushed changes, tools stored in the environment and other working files are permanently removed. The next message starts a fresh environment and informs the agent. Use 0 to disable.
    </p>
    <p class="text-sm text-muted my-3">
      Running agents, pending messages, open questions and scheduled wakeups are protected. The delay starts from the latest conversation activity or the end of the agent’s work. Reading a conversation does not restart the delay.
    </p>
    <UiAlert v-if="error && !confirming" class="my-3">
      {{ error }}
    </UiAlert>
    <form v-if="loaded" class="grid gap-4 max-w-xl" @submit.prevent="confirming = true">
      <label>Days of inactivity<input
        v-model="days"
        type="number"
        min="0"
        max="36500"
        step="1"
        required
        :disabled="busy"
      ></label>
      <label v-if="reserveSupported">Free space target per native machine (GiB)<input
        v-model="reserve"
        type="number"
        min="0"
        max="65535"
        step="1"
        required
        :disabled="busy"
        aria-describedby="native-disk-reserve-help"
      ></label>
      <p v-if="reserveSupported" id="native-disk-reserve-help" class="text-sm text-muted">
        Cairn tries to keep this much disk space available after active reservations. The default is 64 GiB. Cairn can remove inactive environments in the background. Use 0 to turn off the reserve. An inactivity delay of 0 suspends the reserve.
      </p>
      <UiButton type="submit" :disabled="busy || !valid">
        Save conversation retention
      </UiButton>
    </form>
    <Modal v-if="confirming" title="Save conversation retention?" @close="!busy && (confirming = false)">
      <p class="my-4">
        {{ Number(days) === 0 ? 'Automatic environment cleanup will be disabled. Working files already removed cannot be recovered.' : `Working environments inactive for ${days} days will be permanently removed, including existing conversations. On native machines low on space, inactive environments can be removed earlier. History, uploaded attachments and published files are retained. Unpushed changes cannot be recovered.` }}
      </p>
      <p v-if="reserveSupported && Number(days) > 0 && Number(reserve) > 0" class="my-4">
        Cairn can permanently remove inactive working environments before a new conversation starts to keep {{ reserve }} GiB available per native machine.
      </p>
      <UiAlert v-if="error" class="my-3">
        {{ error }}
      </UiAlert>
      <div class="flex gap-3 my-4">
        <UiButton :disabled="busy" @click="confirming = false">
          Cancel
        </UiButton>
        <UiButton :disabled="busy" @click="save">
          Confirm retention
        </UiButton>
      </div>
    </Modal>
  </section>
</template>
