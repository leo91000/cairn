import type { ActivityArtifact } from '../../apps/web/src/activity'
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
import ActivityArtifactCard from '../../apps/web/src/components/ActivityArtifactCard.vue'
import AgentActions from '../../apps/web/src/components/AgentActions.vue'
import ArtifactRail from '../../apps/web/src/components/ArtifactRail.vue'
import ChatOutcome from '../../apps/web/src/components/ChatOutcome.vue'
import ChatQuestions from '../../apps/web/src/components/ChatQuestions.vue'
import Markdown from '../../apps/web/src/components/Markdown.vue'
import MotionCollapse from '../../apps/web/src/components/MotionCollapse.vue'
import PlanBar from '../../apps/web/src/components/PlanBar.vue'
import RecoveryNotice from '../../apps/web/src/components/RecoveryNotice.vue'
import SubagentBar from '../../apps/web/src/components/SubagentBar.vue'
import SubagentTeam from '../../apps/web/src/components/SubagentTeam.vue'
import { provideLiveMoments } from '../../apps/web/src/live-moments'
import '../../apps/web/src/styles/index.css'

// The key moments of one conversation, as Chats.vue and the activity feed mount them.
const loading = shallowRef(false)
const preview = shallowRef<boolean>()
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
  preview(confirmed: boolean) {
    preview.value = confirmed
  },
  loading(pending: boolean) {
    loading.value = pending
  },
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

function tester(): ActivityArtifact {
  return {
    kind: 'subagent',
    id: 'tester',
    time: 0,
    title: 'Tester',
    subtitle: '',
    status: preview.value ? 'done' : 'running',
    blocks: [],
    files: [],
    tasks: [],
    raw: '{}',
    subagent: {
      type: 'tester',
      prompt: '',
      result: '',
      message: '',
      activity: '',
      model: '',
      background: false,
      state: preview.value ? 'done' : 'running',
    },
  }
}

const Moments = defineComponent(() => {
  const restoring = provideLiveMoments(() => opening.value, () => loading.value)
  return () => h('main', { class: ['mx-auto max-w-2xl p-6', { 'restoring-motion': restoring.value }] }, [
    preview.value !== undefined && h(AgentActions, {
      artifacts: Array.from({ length: preview.value ? 2 : 1 }, (_, index) => ({
        kind: 'command' as const,
        id: String(index),
        time: 0,
        title: 'Build',
        subtitle: '',
        status: 'done' as const,
        blocks: [],
        files: [],
        tasks: [],
        raw: '{}',
      })),
      active: false,
    }),
    preview.value !== undefined && h(ActivityArtifactCard, {
      artifact: {
        kind: 'files',
        id: 'preview',
        time: 0,
        title: 'Preview',
        subtitle: '',
        status: 'done',
        blocks: [],
        files: [{
          path: 'example.ts',
          kind: 'update',
          added: preview.value ? 2 : 0,
          removed: 0,
        }],
        tasks: [],
        raw: '{}',
      },
      active: false,
      expanded: false,
    }),
    preview.value !== undefined && h(SubagentBar, { active: true, agents: [tester()], groupable: true }),
    preview.value !== undefined && h(SubagentTeam, {
      active: true,
      agents: [tester()],
    }),
    preview.value !== undefined && h(PlanBar, {
      plan: {
        steps: [{ text: 'Read', activeText: '', state: preview.value ? 'done' : 'active' }],
        explanation: '',
        time: 0,
        updatedAt: 1,
      },
    }),
    preview.value !== undefined && h(Markdown, {
      content: `| Train | Duration |\n| --- | --- |\n| TGV | 2 h |\n${preview.value ? '| TER | 3 h |\n' : ''}`,
      streaming: true,
      reply: true,
    }),
    h(ChatQuestions, { conversation: 'chat', questions: questions.value, active: true }),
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
      preview: (confirmed: boolean) => void
      loading: (pending: boolean) => void
      open: (id?: string) => void
      questions: (ids: string[]) => void
      recovery: (attempt: number | null) => void
      outcome: (shown: boolean) => void
      files: (keys: [string, number?][]) => void
    }
  }
}
