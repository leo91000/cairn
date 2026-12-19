import type { Chat, ChatQuestion } from '../../packages/contracts/chats'
import type { TimelineEntry } from '../../packages/contracts/live'
import Ajv from 'ajv'
import addFormats from 'ajv-formats'
import { createApp, h, shallowRef } from 'vue'
import ActivityFeed from '../../apps/web/src/components/ActivityFeed.vue'
import ChatQuestions from '../../apps/web/src/components/ChatQuestions.vue'
import ReplyDecision from '../../apps/web/src/components/ReplyDecision.vue'
import { decisionChat } from '../../apps/web/src/reply-decision'
import { contractSchema } from '../../packages/contracts/schema'
import '../../apps/web/src/styles/index.css'

const ajv = new Ajv({ strict: false, useDefaults: true })
addFormats(ajv)
const validate = ajv.compile<ChatQuestion>(contractSchema('ChatQuestion'))
const questions = shallowRef<ChatQuestion[]>([])
const history = shallowRef<TimelineEntry[]>([])
const readOnly = shallowRef(false)
const highlighted = shallowRef<string>()
window.questionnaireAccess = (value: boolean) => {
  readOnly.value = value
}

window.questionnaireHighlight = (id?: string) => {
  highlighted.value = id
}

window.questionnaireHistory = (text: string) => {
  // The server's card for the person's answer, as the conversation receives it.
  history.value = [{
    id: 'user:1',
    chatId: 'chat',
    position: 1,
    revision: 1,
    source: 1,
    turn: 0,
    attempt: 0,
    createdAt: 1,
    updatedAt: 1,
    content: {
      kind: 'userMessage',
      text,
      questionId: 'question',
      sentAt: 1,
      attachments: [],
    },
  }]
}

window.questionnaireRaw = (fields: unknown) => {
  questions.value = [{
    id: 'question',
    chatId: 'chat',
    blocking: false,
    status: 'pending',
    source: 'cairn',
    createdAt: 1,
    fields: fields as ChatQuestion['fields'],
  }]
}

window.questionnaire = (fields: unknown) => {
  const value = {
    id: 'question',
    chatId: 'chat',
    blocking: false,
    status: 'pending',
    source: 'cairn',
    createdAt: 1,
    fields: structuredClone(fields),
  }
  if (!validate(value))
    throw new Error(JSON.stringify(validate.errors))
  questions.value = [value]
}

const proposal = shallowRef('')
window.reviewDecision = (text) => {
  proposal.value = text
}

createApp({
  render: () => h('main', [proposal.value && h(ReplyDecision, {
    questionId: 'question',
    payload: readOnly.value ? '' : proposal.value,
  }), h(ChatQuestions, {
    questions: questions.value,
    active: false,
    readOnly: readOnly.value,
    highlighted: highlighted.value,
    onAnswered: () => {
      questions.value = []
    },
  }), h(ActivityFeed, {
    events: [],
    timeline: history.value,
    active: false,
    agent: 'Cairn',
    task: 'Questionnaire',
    more: false,
    loading: false,
    trimmed: 0,
    chat: true,
  })]),
}).provide(decisionChat, () => ({
  id: 'chat',
  title: 'Review',
  agentName: 'Test agent',
  questions: questions.value,
}) as Chat).mount('#app')
declare global {
  interface Window {
    reviewDecision: (text: string) => void
    questionnaireRaw: (fields: unknown) => void
    questionnaireHistory: (text: string) => void
    questionnaire: (fields: unknown) => void
    questionnaireAccess: (readOnly: boolean) => void
    questionnaireHighlight: (id?: string) => void
  }
}
