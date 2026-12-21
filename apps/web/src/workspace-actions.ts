import type { InjectionKey, Ref } from 'vue'
import type { LocationQueryRaw } from 'vue-router'
import type { FilConversationOrigin } from './navigation-focus'
import { plainLinkActivation } from './navigation-focus'

export const newComposerHash = '#new-message'

export function activateNewConversation(
  event: MouseEvent,
  disabled: boolean,
  open: (keyboard: boolean, opener: HTMLElement | null) => void,
) {
  if (disabled) {
    event.preventDefault()
    return
  }

  if (!plainLinkActivation(event))
    return

  const opener = event.currentTarget as HTMLElement | null
  event.preventDefault()
  open(event.detail === 0, opener)
}

export const workspaceActionsKey: InjectionKey<{
  search: () => void
  sidebarCollapsed: Ref<boolean>
  connectionOpen: Readonly<Ref<boolean>>
  openConnection: (opener: HTMLButtonElement | undefined) => void
  followNewConversation: (event: MouseEvent, query?: LocationQueryRaw) => void
  followWorkspacePage: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>, path: string) => Promise<void>
  followSettings: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) => Promise<void> | undefined
  openPhoneFilConversation: (to: string, origin: FilConversationOrigin, keyboard: boolean) => Promise<void>
  returnToPhoneFil: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) => Promise<void>
}> = Symbol('workspace actions')
