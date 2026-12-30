import type { GithubLinks } from '../../../packages/contracts/generated/typescript/GithubLinks'
import type { ListGithubLinksInput } from '../../../packages/contracts/generated/typescript/ListGithubLinksInput'
import type { UpdateGithubLinksInput } from '../../../packages/contracts/generated/typescript/UpdateGithubLinksInput'
import {
  onScopeDispose,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { listGithubLinks } from '../../../packages/contracts/generated/listGithubLinks'
import { updateGithubLinks } from '../../../packages/contracts/generated/updateGithubLinks'
import { analytics } from './analytics'
import { api } from './api'
import { githubKey } from './github-follow'

// The Fil only needs to know that its personal reminder count might have changed.
const alertsRevision = ref(0)

type Change = UpdateGithubLinksInput & {
  action: 'link' | 'unlink' | 'refresh' | 'ack' | 'wait' | 'remind'
  repository: string
}

export function useGithubLinks(query: ListGithubLinksInput) {
  const result = shallowRef<GithubLinks>()
  const error = ref('')
  const busy = ref(false)
  const refreshing = ref(new Map<string, number | undefined>())
  let timer: ReturnType<typeof setTimeout> | undefined
  let generation = 0

  function accept(next: GithubLinks) {
    result.value = next
    for (const link of next.links) {
      if (!link.observedAt && !link.unavailable)
        refreshing.value.set(githubKey(link), undefined)
    }

    for (const [key, at] of refreshing.value) {
      const current = next.links.find(link => githubKey(link) === key)
      if (!current || current.observedAt !== at || current.unavailable)
        refreshing.value.delete(key)
    }
  }

  function schedule() {
    clearTimeout(timer)
    if (!document.hidden)
      timer = setTimeout(load, refreshing.value.size ? 3000 : 60000)
  }

  async function load() {
    if (busy.value || document.hidden)
      return
    const request = ++generation
    try {
      const next = await listGithubLinks(api, query)
      if (request === generation) {
        accept(next)
        error.value = ''
      }
    }
    catch (e) {
      if (request === generation) {
        result.value = undefined
        error.value = (e as Error).message
      }
    }
    finally {
      if (request === generation)
        schedule()
    }
  }

  async function change(input: Change) {
    if (busy.value)
      return false
    const request = ++generation
    busy.value = true
    error.value = ''
    const action = input.action
    const kind = input.kind === 'pull' ? 'pull' : 'issue'
    const event_count = input.events?.length ?? 0
    let success = false
    try {
      const next = await updateGithubLinks(api, input)
      success = true
      alertsRevision.value++
      if (request !== generation)
        return false
      if (query.chatId) {
        if (action === 'link' || action === 'refresh') {
          const key = githubKey(input)
          const previous = result.value?.links.find(link => githubKey(link) === key)
          refreshing.value.set(key, previous?.observedAt)
        }

        accept(next)
      }

      return true
    }
    catch (e) {
      if (request === generation)
        error.value = (e as Error).message
      return false
    }
    finally {
      analytics.track('github_link_updated', {
        action,
        kind,
        event_count,
        success,
      })
      busy.value = false
      if (request === generation)
        schedule()
    }
  }

  if (query.alertsOnly)
    watch(alertsRevision, load)
  if (typeof document !== 'undefined') {
    void load()
    document.addEventListener('visibilitychange', load)
    onScopeDispose(() => {
      generation++
      clearTimeout(timer)
      document.removeEventListener('visibilitychange', load)
    })
  }

  return {
    result,
    error,
    busy,
    refreshing,
    load,
    change,
  }
}
