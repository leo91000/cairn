<script setup lang="ts">
import type { TimelineEntry } from '../../../../packages/contracts/live'
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { useRouter } from 'vue-router'
import { forkChat } from '../../../../packages/contracts/generated/forkChat'
import { analytics } from '../analytics'
import { api } from '../api'
import { questionAnswerText } from '../question-answer'
import { reviewPreview } from '../sent-review'
import { chatPath } from '../workspace-links'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

const props = defineProps<{
  chatId: string
  timeline: TimelineEntry[]
  /** The messages a fork can copy through, with the event each one settled on. */
  sources?: Map<string, number>
  /** Where the fork was asked from: a message, or the whole conversation. */
  from: number | null
}>()
const emit = defineEmits<{ close: [] }>()
const router = useRouter()

const point = ref(props.from)
const error = ref('')
const busy = ref(false)
const points = computed(() => props.timeline.flatMap(({ id, source, content }) => {
  if (!props.sources?.has(id))
    return []
  if (content.kind === 'userMessage') {
    const preview = reviewPreview(questionAnswerText(content.text, content.questionId)).slice(0, 100)
    return [{ source, label: `You · ${preview || 'Attachment'}` }]
  }

  if (content.kind === 'agentMessage')
    return [{ source, label: `Agent · ${content.text.slice(0, 100)}` }]
  return []
}).reverse())

// A retry of the same fork finds the conversation it made; another point is another fork.
let requestId = crypto.randomUUID()
watch(point, () => {
  requestId = crypto.randomUUID()
})

let left = false
onBeforeUnmount(() => {
  left = true
})

async function fork() {
  if (busy.value)
    return
  busy.value = true
  error.value = ''
  try {
    const forked = await forkChat(api, { chatId: props.chatId, eventId: point.value, requestId })
    analytics.track('conversation_forked')
    if (!left) {
      emit('close')
      await router.push(chatPath(forked))
    }
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <Modal title="Fork conversation" @close="!busy && emit('close')">
    <form class="grid min-w-0 gap-4 p-6 phone:p-5" @submit.prevent="fork">
      <div class="flex items-start gap-1">
        <p>Copies the messages. Files and pending work stay here.</p>
        <UiHelp about="Fork conversation" text="Copy delivered messages and finished replies into a new conversation with the same agent and project. It starts with a fresh session, workspace and agent defaults. Files and pending work stay here." />
      </div>
      <label class="min-w-0">Copy through
        <select v-model="point" class="w-full min-w-0" :disabled="busy">
          <option :value="null">Latest message</option>
          <option v-for="item in points" :key="item.source" :value="item.source">
            {{ item.label }}
          </option>
        </select>
      </label>
      <p v-if="error" role="alert" class="text-sm text-danger">
        {{ error }}
      </p>
      <div class="flex justify-end gap-3">
        <UiButton :disabled="busy" @click="emit('close')">
          Cancel
        </UiButton>
        <UiButton type="submit" variant="primary" :disabled="busy">
          Fork
        </UiButton>
      </div>
    </form>
  </Modal>
</template>
