import type { ChatQuestion } from '../../packages/contracts/chats'
import type { TimelineEntry } from '../../packages/contracts/live'
import Ajv from 'ajv'
import addFormats from 'ajv-formats'
import { createApp, h, shallowRef } from 'vue'
import ActivityFeed from '../../apps/web/src/components/ActivityFeed.vue'
import ChatQuestions from '../../apps/web/src/components/ChatQuestions.vue'
import { contractSchema } from '../../packages/contracts/schema'
import '../../apps/web/src/styles/index.css'

const ajv = new Ajv({ strict: false, useDefaults: true })
addFormats(ajv)
const validate = ajv.compile<ChatQuestion>(contractSchema('ChatQuestion'))
const questions = shallowRef<ChatQuestion[]>([])
const history = shallowRef<TimelineEntry[]>([])
const conversationId = shallowRef('chat')
const readOnly = shallowRef(false)
const highlighted = shallowRef<string>()
const inline = shallowRef(false)
const writing = shallowRef(false)
const conversation = shallowRef(true)
const composer = shallowRef(true)
const message = shallowRef<HTMLTextAreaElement>()
let keep = false
// The list belongs to the conversation on screen, whichever one an answer was for.
window.questionnaireKeep = () => {
  keep = true
}

window.questionnaireAccess = (value: boolean) => {
  readOnly.value = value
}

window.questionnaireInline = (isWriting = false, isInline = true) => {
  inline.value = isInline
  writing.value = isWriting
}

// The conversation page keeps its composer after the questions of a conversation leave it.
window.questionnaireLeave = (left = true) => {
  conversation.value = !left
}

window.questionnaireShown = () => structuredClone(questions.value[0]!.fields)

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

window.questionnaireRaw = (fields: unknown, status: ChatQuestion['status'] = 'pending') => {
  questions.value = [{
    id: 'question',
    chatId: 'chat',
    blocking: false,
    status,
    source: 'cairn',
    createdAt: 1,
    fields: fields as ChatQuestion['fields'],
  }]
}

window.questionnaire = (fields: unknown, chatId = 'chat') => {
  const value = {
    id: chatId === 'chat' ? 'question' : `question-${chatId}`,
    chatId,
    blocking: false,
    status: 'pending',
    source: 'cairn',
    createdAt: 1,
    fields: structuredClone(fields),
  }
  if (!validate(value))
    throw new Error(JSON.stringify(validate.errors))
  conversationId.value = chatId
  questions.value = [value]
}

// Another question joins those already pending, as the server lists them: oldest first.
window.questionnaireAdd = (id: string, title: string) => {
  const value = {
    id,
    chatId: 'chat',
    blocking: false,
    status: 'pending',
    source: 'cairn',
    createdAt: 2,
    fields: [{ id, title }],
  }
  if (!validate(value))
    throw new Error(JSON.stringify(validate.errors))
  questions.value = [...questions.value, value]
}

// Answered on another device, or withdrawn by the agent.
window.questionnaireSettle = (id: string) => {
  questions.value = questions.value.filter(question => question.id !== id)
}

createApp({
  render: () => h('main', [conversation.value && h(ChatQuestions, {
    conversation: conversationId.value,
    questions: questions.value,
    active: false,
    readOnly: readOnly.value,
    highlighted: highlighted.value,
    inline: inline.value,
    writing: writing.value,
    agent: 'Designer',
    onAnswered: () => {
      if (!keep)
        questions.value = []
    },
    onPlace: (taken: boolean) => {
      composer.value = !taken
    },
    onRelease: () => message.value?.focus(),
  }), inline.value && h('div', { class: 'chat-composer', hidden: !composer.value }, [
    h('textarea', { 'ref': message, 'aria-label': 'Message' }),
    h('button', { type: 'button' }, 'Attach'),
  ]), h(ActivityFeed, {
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
}).mount('#app')
declare global {
  interface Window {
    questionnaireRaw: (fields: unknown, status?: ChatQuestion['status']) => void
    questionnaireHistory: (text: string) => void
    questionnaire: (fields: unknown, chatId?: string) => void
    questionnaireAdd: (id: string, title: string) => void
    questionnaireSettle: (id: string) => void
    questionnaireAccess: (readOnly: boolean) => void
    questionnaireInline: (writing?: boolean, inline?: boolean) => void
    questionnaireKeep: () => void
    questionnaireShown: () => ChatQuestion['fields']
    questionnaireLeave: (left?: boolean) => void
    questionnaireHighlight: (id?: string) => void
  }
}
