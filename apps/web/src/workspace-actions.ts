import type { InjectionKey, Ref } from 'vue'
import type { LocationQueryRaw } from 'vue-router'
import type { FilConversationOrigin } from './navigation-focus'
import type { Fil } from './signal'
import type { SpaceNote } from './space-status'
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
  organizing: Readonly<Ref<boolean>>
  joiningLatest: Ref<string>
  organize: (query: string, projectId?: string) => void
  sidebarCollapsed: Ref<boolean>
  connectionOpen: Readonly<Ref<boolean>>
  openConnection: (opener: HTMLButtonElement | undefined) => void
  followNewConversation: (event: MouseEvent, query?: LocationQueryRaw) => void
  /** Opens a new conversation with these words ready to be sent. False when the reader stayed, or it could not open. */
  startConversationWith: (text: string, opener: HTMLElement | null, query?: LocationQueryRaw) => Promise<boolean>
  followWorkspacePage: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>, path: string) => Promise<void>
  followSettings: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) => Promise<void> | undefined
  openPhoneFilConversation: (to: string, origin: FilConversationOrigin, keyboard: boolean) => Promise<void>
  returnToPhoneFil: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) => Promise<void>
}> = Symbol('workspace actions')

/** The Fil the shell already keeps up to date, for the home page beside it. */
export const workspaceFilKey: InjectionKey<{ fil: Readonly<Ref<Fil>>, now: Readonly<Ref<number>> }> = Symbol('workspace Fil')

/** What each place of the space says of itself, by path, while its list is on screen. */
export const spaceNotesKey: InjectionKey<Readonly<Ref<Record<string, SpaceNote | undefined>>>> = Symbol('space notes')
