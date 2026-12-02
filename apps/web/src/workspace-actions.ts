import type { InjectionKey, Ref } from 'vue'

export const workspaceActionsKey: InjectionKey<{
  search: () => void
  connectionOpen: Readonly<Ref<boolean>>
  openConnection: (opener: HTMLButtonElement | undefined) => void
}> = Symbol('workspace actions')
