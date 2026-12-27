import type { ChatView } from '../../../packages/contracts/chats'

export function chat(id: string, values: Partial<ChatView> = {}): ChatView {
  return {
    questions: [],
    execution: null,
    messages: [],
    slug: '',
    revision: '',
    lifecycle: 'active',
    personParticipated: false,
    unread: false,
    environmentExpired: false,

    id,
    title: id,
    agentId: 'main',
    projectId: null,
    paused: false,
    createdAt: 1,
    updatedAt: 1,
    pendingQuestions: 0,
    pendingSideQuestions: 0,
    canAskSideQuestion: false,
    sideQuestions: [],
    agentName: 'Cairn',
    projectName: null,
    status: 'idle',
    ...values,
  }
}
