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
  decisionComposer,
  decisionFork,
  decisionSource,
  replyDestination,
  replyRoute,
} from '../reply-decision'
import { exclusiveSuspensionLabel, isExclusivelySuspended } from '../run-status'
import ChatQuestions from './ChatQuestions.vue'

const props = defineProps<{ questionId?: string, questionField?: string, payload?: string }>()
const context = inject(decisionChat, undefined)
const composer = computed(inject(decisionComposer, () => ({ provider: undefined, resumes: false, steers: false })))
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
    return q.messageId ? 'Delivery unconfirmed' : 'Withdrawn'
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
    <p class="flex gap-1.5">
      <span aria-hidden="true">🧭</span><span>Cairn · {{ replyDestination(chat, composer.provider) }} · Composer · {{ replyRoute(chat, composer.resumes, composer.steers) }}</span>
    </p>
    <button
      v-if="fork && source?.() !== undefined && payload"
      type="button"
      class="reply-btn"
      @click="proposeFork"
    >
      <span aria-hidden="true">🍴</span> Draft in a fork
    </button>
    <template v-if="questionId">
      <p role="status" class="reply-pill reply-tone-sky">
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
          <button type="button" class="reply-btn reply-btn-primary" @click="review = true">
            <span aria-hidden="true">💬</span> Review as question answer
          </button>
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
