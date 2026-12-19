import type { Deliverable } from '../../packages/contracts/artifacts'
import type { TimelineEntry } from '../../packages/contracts/live'
import { createApp, h, ref } from 'vue'
import ActivityFeed from '../../apps/web/src/components/ActivityFeed.vue'
import { replyEventCounts } from '../../apps/web/src/interactive-reply'
import { useChatAttachments } from '../../apps/web/src/use-chat-attachments'

const deliverables = ref<Deliverable[]>([])
const revision = ref(0)
const response = ref('')
const draft = ref('')
const canDraft = ref(true)

function card(): TimelineEntry {
  return {
    id: 'answer',
    chatId: 'thread',
    position: 1,
    revision: revision.value,
    source: revision.value,
    turn: 1,
    attempt: 0,
    createdAt: 1700000000000,
    updatedAt: 1700000000000 + revision.value,
    content: {
      kind: 'agentMessage',
      itemId: 'reply',
      text: response.value,
      state: 'running',
    },
  }
}

const root = document.getElementById('app')!
root.style.cssText = 'height:100dvh;display:flex;flex-direction:column'
createApp({
  setup() {
    const { attachments } = useChatAttachments({
      busy: ref(false),
      error: ref(''),
      canAdd: () => true,
      chatId: () => 'thread',
      focus: () => {},
    })
    return () => [
      h(ActivityFeed, {
        events: [],
        deliverables: deliverables.value,
        timeline: [card()],
        chatId: 'thread',
        active: true,
        agent: 'Synthetic',
        task: 'Interactive answers',
        more: false,
        loading: false,
        trimmed: 0,
        chat: true,
        canDraftResults: canDraft.value,
        onDraftResults: (text: string) => draft.value = text,
      }),
      h('output', draft.value),
      h('span', { 'data-draft-files': '' }, attachments.value.map(item => item.name).join(' ')),
    ]
  },
}).mount(root)

declare global {
  interface Window {
    replyEventCounts: typeof replyEventCounts
    setReplyWritable: (value: boolean) => void
    setReply: (text: string, files?: Deliverable[]) => void
  }
}

window.setReplyWritable = (value) => {
  canDraft.value = value
}

window.replyEventCounts = replyEventCounts
window.setReply = (text, files = []) => {
  deliverables.value = files
  revision.value++
  response.value = text
}
