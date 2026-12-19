import type { RetryState } from '../../apps/web/src/run-retry'
import type { Deliverable } from '../../packages/contracts/artifacts'
import type { ChatQuestion } from '../../packages/contracts/chats'
import type { TaskOutcome } from '../../packages/contracts/contracts'
import {
  createApp,
  createCommentVNode,
  defineComponent,
  h,
  shallowRef,
} from 'vue'
import ArtifactRail from '../../apps/web/src/components/ArtifactRail.vue'
import ChatOutcome from '../../apps/web/src/components/ChatOutcome.vue'
import ChatQuestions from '../../apps/web/src/components/ChatQuestions.vue'
import MotionCollapse from '../../apps/web/src/components/MotionCollapse.vue'
import RecoveryNotice from '../../apps/web/src/components/RecoveryNotice.vue'
import { provideLiveMoments } from '../../apps/web/src/live-moments'
import '../../apps/web/src/styles/index.css'

// The key moments of one conversation, as Chats.vue and the activity feed mount them.
const opening = shallowRef('chat')
const questions = shallowRef<ChatQuestion[]>([])
const recovery = shallowRef<RetryState | null>(null)
const outcome = shallowRef<TaskOutcome | null>(null)
const files = shallowRef<Deliverable[]>([])

function question(id: string): ChatQuestion {
  return {
    id,
    chatId: 'chat',
    blocking: true,
    status: 'pending',
    source: 'cairn',
    createdAt: 1,
    fields: [{
      id: 'plan',
      title: `Question ${id}?`,
      mode: 'single',
      options: [],
    }],
  } as unknown as ChatQuestion
}

function deliverable(key: string, version = 1): Deliverable {
  return {
    id: `${key}:${version}`,
    chatId: 'chat',
    messageId: 'm1',
    key,
    version,
    title: key,
    name: `${key}.md`,
    group: '',
    kind: 'markdown',
    mediaType: 'text/markdown',
    size: 120,
    createdAt: 1,
    url: `/files/${key}`,
    previewStatus: 'none',
  }
}

window.moments = {
  open(id = `chat:${Math.random()}`) {
    opening.value = id
  },
  questions(ids: string[]) {
    questions.value = ids.map(question)
  },
  recovery(attempt: number | null) {
    recovery.value = attempt === null
      ? null
      : {
          attempt,
          limit: 3,
          seconds: 30,
          cause: 'Temporary timeout',
          startup: false,
          message: '',
        }
  },
  outcome(shown: boolean) {
    outcome.value = shown
      ? {
          status: 'blocked',
          reason: 'Credentials are missing.',
          evidence: ['The deploy key was revoked.'],
          reportedAt: 1,
          messageId: 'm1',
        }
      : null
  },
  files(keys: [string, number?][]) {
    files.value = keys.map(([key, version]) => deliverable(key, version))
  },
}

const Moments = defineComponent(() => {
  provideLiveMoments(() => opening.value)
  return () => h('main', { class: 'mx-auto max-w-2xl p-6' }, [
    h(ChatQuestions, { questions: questions.value, active: true }),
    h(MotionCollapse, () => recovery.value ? h(RecoveryNotice, { recovery: recovery.value }) : createCommentVNode()),
    outcome.value && h(ChatOutcome, {
      key: `${outcome.value.messageId}:${outcome.value.reportedAt}`,
      outcome: outcome.value,
      agent: 'Cairn',
      timeContext: '',
    }),
    files.value.length ? h(ArtifactRail, { items: files.value }) : null,
    h('p', { 'data-testid': 'below' }, 'Below the moments'),
  ])
})

createApp(Moments).mount('#app')

declare global {
  interface Window {
    moments: {
      open: (id?: string) => void
      questions: (ids: string[]) => void
      recovery: (attempt: number | null) => void
      outcome: (shown: boolean) => void
      files: (keys: [string, number?][]) => void
    }
  }
}
