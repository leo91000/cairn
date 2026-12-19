<script setup lang="ts">
import {
  computed,
  inject,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import {
  decisionChat,
  decisionFork,
  decisionResumes,
  decisionSource,
  replyDestination,
  replyRoute,
} from '../reply-decision'
import { exclusiveSuspensionLabel, isExclusivelySuspended } from '../run-status'
import ChatQuestions from './ChatQuestions.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ questionId?: string, questionField?: string, payload?: string }>()
const context = inject(decisionChat, undefined)
const resumes = inject(decisionResumes, () => false)
const chat = computed(() => context?.())
const fork = inject(decisionFork, undefined)
const source = inject(decisionSource, undefined)
const mounted = ref(true)
onBeforeUnmount(() => {
  mounted.value = false
})

function proposeFork() {
  const point = source?.()
  const text = props.payload
  const owner = chat.value
  if (point === undefined || !text || !owner)
    return
  fork?.(point, {
    text,
    current: () => mounted.value && source?.() === point && props.payload === text
      && chat.value?.id === owner.id && chat.value.agentId === owner.agentId,
  })
}

const question = computed(() => chat.value?.questions?.find(q => q.id === props.questionId && q.chatId === chat.value?.id))
const field = computed(() => question.value?.fields.find(f => props.questionField ? f.id === props.questionField : question.value?.fields.length === 1))
const review = ref(false)
const receipt = ref('')
const suspended = computed(() => !!chat.value?.suspendedByExclusive || isExclusivelySuspended(chat.value?.execution))
const active = computed(() => chat.value?.execution?.status === 'running')
const destination = computed(() => chat.value && replyDestination(chat.value))
const status = computed(() => {
  const q = question.value
  if (!q)
    return 'Expired or unavailable'
  if (receipt.value && q.status === 'pending')
    return receipt.value
  if (q.status === 'cancelled')
    return 'Withdrawn'
  if (q.status === 'answered')
    return 'Answered'
  if (q.status === 'answering')
    return 'Accepted · Delivery pending'
  if (suspended.value)
    return `Pending · ${exclusiveSuspensionLabel}`
  if (q.blocking && active.value)
    return 'Pending · Agent waiting for you'
  if (active.value)
    return 'Pending · Agent can keep working'
  return 'Pending · Answer when ready'
})

watch([() => chat.value?.id, () => props.questionId], () => {
  receipt.value = ''
})
watch([destination, () => chat.value?.id, () => chat.value?.agentId, () => props.questionId, () => question.value?.status, () => field.value?.id, () => props.payload], () => {
  review.value = false
})
</script>

<template>
  <div v-if="chat" class="space-y-2 border-t border-line pt-3 text-xs text-muted">
    <p>Cairn · {{ destination }} · Composer · {{ replyRoute(chat, resumes()) }}</p>
    <UiButton v-if="fork && source?.() !== undefined && payload" size="small" @click="proposeFork">
      Draft in a fork
    </UiButton>
    <template v-if="questionId">
      <p role="status">
        Question · {{ status }} {{ question?.messageId }}
      </p>
      <template v-if="question?.status === 'pending' && !receipt">
        <p v-if="!field || field.secret || (payload?.length ?? 0) > 10000">
          Use the conversation’s question form to answer.
        </p>
        <template v-else-if="payload">
          <p dir="auto">
            {{ field.title }}
          </p>
          <UiButton size="small" @click="review = true">
            Review as question answer
          </UiButton>
          <ChatQuestions
            v-if="review"
            :questions="[question]"
            :active="active"
            :suspended="suspended"
            :review="{ field: field.id, text: payload, destination: destination || '', agentId: chat.agentId }"
            @close="review = false"
            @receipt="receipt = $event"
          />
        </template>
      </template>
    </template>
  </div>
</template>
