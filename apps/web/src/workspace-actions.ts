import type { InjectionKey, Ref } from 'vue'
import type { FilConversationOrigin } from './navigation-focus'

export const workspaceActionsKey: InjectionKey<{
  search: () => void
  connectionOpen: Readonly<Ref<boolean>>
  openConnection: (opener: HTMLButtonElement | undefined) => void
  openPhoneFilConversation: (to: string, origin: FilConversationOrigin, keyboard: boolean) => Promise<void>
  returnToPhoneFil: (event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) => Promise<void>
}> = Symbol('workspace actions')
