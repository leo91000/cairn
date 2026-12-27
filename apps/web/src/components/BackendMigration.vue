<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { api } from '../api'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import VirtualSelect from './VirtualSelect.vue'

interface Migration {
  required: boolean
  optional?: boolean
  fromBackend: 'native' | 'firecracker'
  toBackend: 'native' | 'firecracker'
  nodes: { id: string, name: string }[]
  pending: boolean
  environmentExpired?: boolean
  reason?: string | null
}

const props = defineProps<{ chatId: string }>()
const emit = defineEmits<{ completed: [] }>()
const state = ref<Migration>()
const destination = ref('')
const confirm = ref(false)
const busy = ref(false)
const loading = ref(false)
const error = ref('')
const completed = ref(false)
const label = computed(() => state.value?.toBackend === 'native' ? 'native execution' : 'a Firecracker VM')
const help = computed(() => {
  const current = state.value
  if (completed.value || !current)
    return ''
  if (current.pending)
    return current.environmentExpired ? `Migrating to ${label.value}. The next message will create an empty environment. Conversation history and published files are retained.` : ''
  if (current.environmentExpired)
    return ''
  return current.optional
    ? `You can explicitly change this conversation to ${label.value}. Its current environment is kept until you confirm.`
    : `The agent now uses ${label.value}. Change this conversation to continue with its history in a fresh environment.`
})
const confirmHelp = computed(() => [
  'The next environment starts on the selected machine with a fresh engine session and the conversation history. It waits for capacity there while that machine stays authorized.',
  ...state.value?.environmentExpired ? [] : ['The current turn stops and open questions close. A completed turn’s scheduled wait can resume on the destination. If a turn stops with a pending wait, Cairn keeps that wait, its recorded results and queued messages until your next message.'],
].join('\n\n'))
const options = computed(() => state.value?.nodes.map(node => ({ value: node.id, label: node.name })) || [])
let stopped = false
let timer: ReturnType<typeof setTimeout> | undefined
onUnmounted(() => {
  stopped = true
  clearTimeout(timer)
})

async function load() {
  loading.value = true
  try {
    const value = await api<Migration>(`/nodes/placement/${props.chatId}/backend-migration`)
    if (stopped)
      return
    if (state.value?.pending && !value.pending && value.fromBackend === state.value.toBackend && value.fromBackend !== state.value.fromBackend) {
      completed.value = true
      emit('completed')
    }

    state.value = value
    if (!value.nodes.some(node => node.id === destination.value))
      destination.value = value.nodes[0]?.id || ''
    error.value = ''
  }
  catch (e) {
    if (!stopped)
      error.value = e instanceof Error ? e.message : 'Unable to read migration progress'
  }
  finally { loading.value = false }

  if (!stopped && state.value?.pending)
    timer = setTimeout(load, 1500)
}

void load()

async function migrate() {
  if (!state.value)
    return
  busy.value = true
  error.value = ''
  try {
    await api(`/nodes/placement/${props.chatId}/backend-migration`, {
      method: 'POST',
      body: JSON.stringify({
        nodeId: destination.value,
        backend: state.value.toBackend,
        confirm: true,
        ...(!state.value.environmentExpired && { discardWorkingFiles: true }),
      }),
    })
    state.value.pending = true
    confirm.value = false
    await load()
  }
  catch (e) { error.value = e instanceof Error ? e.message : 'Unable to migrate this conversation' }
  finally { busy.value = false }
}
</script>

<template>
  <section v-if="state?.required || state?.optional || state?.pending || completed || error" class="mt-3 border-t border-line pt-3" aria-label="Change execution backend">
    <div class="flex items-center gap-1">
      <h3 class="m-0! text-xs! font-semibold text-ink">
        Change execution backend
      </h3>
      <UiHelp
        v-if="help"
        class="-my-1"
        about="Change execution backend"
        :text="help"
      />
    </div>
    <UiButton
      v-if="!state"
      size="small"
      :disabled="loading"
      @click="load"
    >
      Retry loading migration details
    </UiButton>
    <template v-else-if="completed">
      <p role="status">
        Execution backend changed. Continue in this conversation.
      </p>
      <UiButton v-if="state?.optional" size="small" @click="completed = false">
        Change environment again
      </UiButton>
    </template>
    <p v-else-if="state?.pending" role="status">
      Migrating to {{ label }}.
      <template v-if="state.environmentExpired">
        The next message starts an empty environment.
      </template>
      <template v-else>
        The previous environment expired. Waiting for the next environment to start on the destination. You can leave this screen.
      </template>
    </p>
    <template v-else>
      <p v-if="state?.environmentExpired">
        The previous environment expired. Confirm {{ label }} to continue in the same conversation with an empty environment. History, uploads and published artifacts are retained.
      </p>
      <p v-else>
        {{ state?.optional ? `Changing to ${label} is optional.` : `The agent now uses ${label}.` }}
      </p>
      <p v-if="state?.reason" class="text-warning">
        {{ state.reason }}
      </p>
      <template v-else-if="options.length">
        <VirtualSelect
          v-model="destination"
          :options="options"
          label="Migration destination"
          compact
        />
        <UiButton
          class="mt-2"
          size="small"
          :disabled="busy || !destination"
          @click="confirm = true"
        >
          Migrate this conversation…
        </UiButton>
      </template>
      <p v-else>
        Authorize a destination machine on the agent's page before migrating.
      </p>
    </template>
    <p v-if="error && !confirm" role="alert" class="text-coral">
      {{ error }}
    </p>
    <Modal v-if="confirm" title="Migrate this conversation?" @close="confirm = false">
      <div class="p-6 grid gap-4">
        <p v-if="state?.environmentExpired">
          The previous environment expired. Confirm {{ label }} for a new empty environment, keeping the conversation history, attachments and artifacts.
        </p>
        <p v-else>
          This conversation's working files will be lost. Its history, attachments and artifacts are kept.
        </p>
        <div class="flex items-start gap-1">
          <p>{{ state?.environmentExpired ? 'The next environment starts on the selected machine.' : 'The current turn stops and open questions close.' }}</p>
          <UiHelp about="Migrating this conversation" :text="confirmHelp" />
        </div>
        <p v-if="error" role="alert" class="text-coral">
          {{ error }}
        </p>
        <div class="mt-4 flex justify-end gap-2">
          <UiButton :disabled="busy" @click="confirm = false">
            Cancel
          </UiButton>
          <UiButton variant="primary" :disabled="busy" @click="migrate">
            {{ state?.environmentExpired ? 'Confirm backend change' : 'Stop and migrate' }}
          </UiButton>
        </div>
      </div>
    </Modal>
  </section>
</template>
