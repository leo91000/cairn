import type { InjectionKey } from 'vue'
import type { LocationQueryRaw } from 'vue-router'

export const newComposerHash = '#new-message'

export const workspaceActionsKey: InjectionKey<{
  search: () => void
  followNewConversation: (event: MouseEvent, query?: LocationQueryRaw) => void
}> = Symbol('workspace actions')
