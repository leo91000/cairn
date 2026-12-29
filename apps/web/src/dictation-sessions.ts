import type { InjectionKey } from 'vue'
import type { DraftTarget } from './workspace-drafts'
import {
  inject,
  onBeforeUnmount,
  provide,
  shallowReactive,
  watch,
} from 'vue'
import { state } from './api'
import { onDraftCleanup } from './workspace-drafts'

export interface Destination { id: string, name: string }

export interface Session {
  key: string
  destination: DraftTarget
  projectKey: string
  chatId?: string
  draft: string
  at: number
  vocabulary: string
  savedVocabulary?: string
  phase: 'choose' | 'starting' | 'listening' | 'processing' | 'confirm' | 'review' | 'failed'
  modal: boolean
  error: string
  local?: boolean
  nodes?: Destination[]
  node?: Destination
  original: string
  text: string
  controller: AbortController
  permission?: PermissionStatus
  timer?: number
  stop?: () => void
  audio?: Float32Array
}

export function clear(session: Session) {
  window.clearTimeout(session.timer)
  session.audio?.fill(0)
  session.audio = undefined
  session.controller.abort()
  session.stop = undefined
  session.permission = undefined
}

const key: InjectionKey<Map<string, Session>> = Symbol('dictation sessions')

// Reviews live in this installation's signed-in shell. A route or the deletion
// of one conversation can unmount its composer without removing other drafts.
export function provideDictations() {
  const sessions = shallowReactive(new Map<string, Session>())
  provide(key, sessions)

  function remove(matches: (id: string) => boolean) {
    for (const [id, session] of sessions) {
      if (matches(id)) {
        clear(session)
        sessions.delete(id)
      }
    }
  }

  const reset = () => remove(() => true)
  const unsubscribe = onDraftCleanup(remove)
  watch(() => [state.accountId, state.installationId, state.signingOut, state.authenticated], reset, { flush: 'sync' })
  watch(() => state.installationRole, (role) => {
    if (role !== 'owner')
      remove(id => !!sessions.get(id)?.node)
  }, { flush: 'sync' })
  onBeforeUnmount(() => {
    unsubscribe()
    reset()
  })
}

export function useDictations() {
  const sessions = inject(key)
  if (!sessions)
    throw new Error('Missing dictation provider')
  return sessions
}
