<script setup lang="ts">
import type { Agent, Project } from '../../../../packages/contracts/contracts'
import type { ComparisonBase } from '../../../../packages/contracts/generated/typescript/ComparisonBase'
import type { StartModelComparisonInput } from '../../../../packages/contracts/generated/typescript/StartModelComparisonInput'
import type { ComparisonChoice } from '../model-comparison'
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { previewModelComparison } from '../../../../packages/contracts/generated/previewModelComparison'
import { api, ApiError } from '../api'
import { guardChatInput } from '../guard-chat-input'
import {
  choiceLabel,
  comparisonAttempt,
  inheritedChoice,
  pinChoice,
  testPlan,
} from '../model-comparison'
import { modelCatalogs } from '../models'
import { hiddenMarkers } from '../sensitive-text'
import AssistantPicker from './AssistantPicker.vue'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  agent: Agent
  project: Project
  task: string
  initialChoice: ComparisonChoice
  scope: string
  start: (input: StartModelComparisonInput) => Promise<void>
}>()
const emit = defineEmits<{ close: [] }>()

const choices = ref([{ ...props.initialChoice }, { ...props.initialChoice }])
const commands = ref('')
const parallelism = ref(2)
const plan = computed(() => testPlan(commands.value))
const base = ref<ComparisonBase>()
const busy = ref(false)
const error = ref('')
let left = false
onBeforeUnmount(() => {
  left = true
})

const inherited = computed(() => choices.value.map(choice => inheritedChoice(props.agent, choice.provider)))
const candidates = computed(() => choices.value.map((choice, index) =>
  pinChoice(choice, inherited.value[index], modelCatalogs[choice.provider].catalog.models)))

function availability(choice: ComparisonChoice) {
  const { catalog } = modelCatalogs[choice.provider]
  if (catalog.loading)
    return 'Checking models…'
  if (catalog.stale || !catalog.loaded || catalog.error)
    return 'Availability unknown'
  return catalog.connected ? 'Connected' : 'No connection'
}

const problem = computed(() => {
  if (Array.from(props.task).length > 40000)
    return 'Shorten the message to 40,000 characters.'
  if (candidates.value.some(item => !item.model))
    return 'Select a model for each candidate.'
  if (JSON.stringify(candidates.value[0]) === JSON.stringify(candidates.value[1]))
    return 'Choose a different model or setting for one candidate.'
  return plan.value.error
})

const selection = computed(() => ({
  agentId: props.agent.id,
  projectId: props.project.id,
  candidates: candidates.value,
}))
const settings = computed(() => JSON.stringify([selection.value, props.task, plan.value.tests, parallelism.value]))
let attempt: Awaited<ReturnType<typeof comparisonAttempt>> | undefined
watch(settings, () => {
  base.value = undefined
  error.value = ''
  attempt = undefined
}, { flush: 'sync' })

function readCommands(event: Event) {
  guardChatInput(event)
  if (event.target instanceof HTMLTextAreaElement)
    commands.value = event.target.value
}

async function submit() {
  if (busy.value || problem.value || !plan.value.tests.length)
    return
  const reviewed = settings.value
  busy.value = true
  error.value = ''
  try {
    if (!base.value) {
      const result = await previewModelComparison(api, selection.value)
      if (settings.value === reviewed)
        base.value = result
      return
    }

    const input = {
      ...selection.value,
      task: props.task,
      revision: base.value.revision,
      tests: plan.value.tests,
      maxConcurrentTasks: parallelism.value,
    }
    const request = attempt ?? await comparisonAttempt(input, props.scope)
    if (left || settings.value !== reviewed)
      return
    attempt = request
    await props.start({ ...input, requestId: request.requestId })
    request.confirmed()
  }
  catch (e) {
    if (e instanceof ApiError && e.status === 410) {
      // The server retains the deleted parent's receipt. Require a fresh preview.
      attempt?.confirmed()
      attempt = undefined
      base.value = undefined
    }
    else if (e instanceof ApiError && e.status === 409) {
      // Another revision must use its own receipt, even after reloading the tab.
      attempt = undefined
      base.value = undefined
    }

    error.value = (e as Error).message || 'Connection lost. Retry with the same settings to recover this request.'
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <Modal
    title="Compare models"
    wide
    sheet
    @close="!busy && emit('close')"
  >
    <form class="grid min-w-0 gap-5 p-6 phone:p-4" @submit.prevent="submit">
      <div class="grid gap-1 wrap-anywhere">
        <p class="text-sm font-semibold">
          {{ agent.name }} · {{ project.name }}
        </p>
        <p class="line-clamp-3 text-sm text-muted">
          {{ task }}
        </p>
        <p v-if="task.match(hiddenMarkers)" role="status" class="text-sm text-muted">
          Both models receive markers in place of hidden values, even when “include on send” is checked.
        </p>
      </div>
      <div class="grid grid-cols-2 gap-3 phone:grid-cols-1">
        <fieldset v-for="(choice, index) in choices" :key="index" class="grid min-w-0 gap-1.5">
          <legend class="mb-1.5 text-sm font-semibold">
            Candidate {{ index ? 'B' : 'A' }}
          </legend>
          <AssistantPicker
            v-model:provider="choice.provider"
            v-model:model="choice.model"
            v-model:reasoning="choice.reasoning"
            v-model:speed="choice.speed"
            class="justify-self-start"
            :disabled="busy"
            inherit
            :default-model="inherited[index].model"
            :default-reasoning="inherited[index].reasoning"
            :default-speed="inherited[index].speed"
          />
          <p class="text-xs wrap-anywhere text-muted">
            {{ choiceLabel(candidates[index]) }} · {{ availability(choice) }}
          </p>
        </fieldset>
      </div>
      <label>
        Common tests
        <textarea
          :value="commands"
          required
          rows="3"
          autocomplete="off"
          :spellcheck="false"
          class="w-full font-mono text-sm"
          :disabled="busy"
          placeholder="One local command per line, up to 8"
          @paste.capture="guardChatInput"
          @input="readCommands"
        />
      </label>
      <label>
        Execution limit
        <select v-model="parallelism" :disabled="busy">
          <option :value="2">Up to two tasks at a time</option>
          <option :value="1">One task at a time</option>
        </select>
      </label>
      <p class="text-sm text-muted">
        Two delegated tasks use separate copies of the same commit. Both use your quota. {{ agent.timeoutMinutes ? `Each task has a ${agent.timeoutMinutes}-minute limit.` : 'The agent has no time limit.' }} Use local tests only. No changes are merged automatically.
      </p>
      <p v-if="base" role="status" class="text-sm wrap-anywhere">
        Starting point · <strong>{{ base.branch }}</strong> · <code>{{ base.revision }}</code>
      </p>
      <p v-if="problem" role="status" class="text-sm text-muted">
        {{ problem }}
      </p>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <div class="flex flex-wrap justify-end gap-3">
        <UiButton :disabled="busy" @click="emit('close')">
          Cancel
        </UiButton>
        <UiButton type="submit" variant="primary" :disabled="busy || !!problem || !plan.tests.length">
          {{ base ? busy ? 'Starting…' : 'Start comparison' : busy ? 'Checking…' : 'Check revision' }}
        </UiButton>
      </div>
    </form>
  </Modal>
</template>
