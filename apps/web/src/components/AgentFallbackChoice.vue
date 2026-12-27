<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { Agent } from '../../../../packages/contracts/generated/typescript/Agent'
import type { AgentDraft } from '../agent-access'
import { computed, onMounted, ref } from 'vue'
import { providers } from '../../../../packages/contracts/accounts'
import { chosenFallback, fallbackOf, fallbackProblem } from '../agent-access'
import { modelCatalogs } from '../models'
import AssistantPicker from './AssistantPicker.vue'
import UiHelp from './UiHelp.vue'
import UiSwitch from './UiSwitch.vue'

// The agent's second model: on or off, then which one.
const props = defineProps<{
  /** The agent as saved, whose removed fallback has to be said to the server. */
  saved: AgentDraft
  agent?: Agent
  disabled?: boolean
  /** The section already shows this problem as an error. */
  reported?: boolean
}>()
const draft = defineModel<AgentDraft>({ required: true })
const TITLE = 'Fallback model'
const help = 'Used when no account can run the first model: its usage limit is reached, or its accounts are signed out or paused. A task switches before it starts, or partway through when its usage runs out.\n\nThe conversation then stays on this model until you choose to go back. New conversations start on the first model.'

const fallback = computed(() => fallbackOf(draft.value))
const problem = computed(() => props.reported ? '' : fallbackProblem(draft.value))

type Choice = NonNullable<ReturnType<typeof fallbackOf>>

function set(choice: Partial<Choice> | null) {
  draft.value.fallback = chosenFallback(props.saved, choice && {
    provider: 'codex',
    model: '',
    reasoning: '',
    speed: '',
    ...fallback.value,
    ...choice,
  })
}

/** A second coding agent helps most: its accounts do not share the first one's limits. */
const candidates = computed(() => (Object.keys(providers) as Provider[])
  .filter(provider => provider !== draft.value.provider && !providers[provider].requiresModel))

function checkCandidates() {
  return Promise.all(candidates.value
    .filter(provider => !modelCatalogs[provider].connection.loaded)
    .map(provider => modelCatalogs[provider].checkConnection()))
}

onMounted(() => {
  if (!fallback.value && !props.disabled)
    void checkCandidates()
})

const starting = ref(false)

async function start() {
  if (starting.value)
    return
  const saved = fallbackOf(props.saved)
  if (saved) {
    set(saved)
    return
  }

  // Only a checked connection can be proposed.
  starting.value = true
  await checkCandidates()
  if (starting.value && !fallback.value)
    set({ provider: candidates.value.find(provider => modelCatalogs[provider].catalog.connected) ?? candidates.value[0]! })
  starting.value = false
}

function stop() {
  starting.value = false
  set(null)
}

/** The picker clears the other choices itself when the coding agent changes. */
function field<K extends keyof Choice>(key: K) {
  return computed({
    get: () => fallback.value![key],
    set: value => set({ [key]: value }),
  })
}

const provider = field('provider')
const model = field('model')
const reasoning = field('reasoning')
const speed = field('speed')
const defaults = computed(() => fallback.value ? props.agent?.codingAgentDefaults?.[fallback.value.provider] : undefined)
</script>

<template>
  <div class="grid min-w-0 gap-2.5">
    <div class="flex min-w-0 items-center gap-1">
      <div class="min-w-0 flex-1">
        <div class="flex min-w-0 items-center gap-1">
          <h3 class="text-sm font-semibold text-ink">
            {{ TITLE }}
          </h3>
          <UiHelp :about="TITLE" :text="help" />
        </div>
        <p class="text-[13px] leading-5 text-muted">
          Takes over when no account can run the first one.
        </p>
      </div>
      <UiSwitch
        :model-value="!!fallback || starting"
        :label="TITLE"
        :disabled="disabled"
        @update:model-value="$event ? start() : stop()"
      />
    </div>
    <AssistantPicker
      v-if="fallback"
      v-model:provider="provider"
      v-model:model="model"
      v-model:reasoning="reasoning"
      v-model:speed="speed"
      variant="field"
      purpose="fallback"
      :disabled="disabled"
      :saved-assistant="fallbackOf(saved) ?? undefined"
      :require-connection="fallback.provider !== fallbackOf(saved)?.provider"
      :inherit="!!agent"
      :default-model="defaults?.model || ''"
      :default-reasoning="defaults?.reasoning || ''"
      :default-speed="defaults?.speed || ''"
    />
    <p v-if="problem" class="text-xs text-danger" role="alert">
      {{ problem }}
    </p>
  </div>
</template>
