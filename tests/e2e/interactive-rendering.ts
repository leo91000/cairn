import type { TimelineEntry } from '../../packages/contracts/live'
import { createApp, h, ref } from 'vue'
import ActivityFeed from '../../apps/web/src/components/ActivityFeed.vue'

const revision = ref(0)
const response = ref('')
const draft = ref('')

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
  render: () => [
    h(ActivityFeed, {
      events: [],
      timeline: [card()],
      chatId: 'thread',
      active: true,
      agent: 'Synthetic',
      task: 'Interactive answers',
      more: false,
      loading: false,
      trimmed: 0,
      chat: true,
      canDraftResults: true,
      onDraftResults: (text: string) => draft.value = text,
    }),
    h('output', draft.value),
  ],
}).mount(root)

declare global {
  interface Window {
    setReply: (text: string) => void
  }
}

window.setReply = (text) => {
  revision.value++
  response.value = text
}
