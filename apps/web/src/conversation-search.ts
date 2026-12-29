import type { Ref } from 'vue'
import type { SearchAnchor } from '../../../packages/contracts/generated/typescript/SearchAnchor'
import type { SearchChatsInput } from '../../../packages/contracts/generated/typescript/SearchChatsInput'
import type { SearchHit } from '../../../packages/contracts/generated/typescript/SearchHit'
import type { FilItem } from './signal'
import {
  computed,
  onScopeDispose,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { searchChats } from '../../../packages/contracts/generated/searchChats'
import { analytics } from './analytics'
import { api, apiOnce } from './api'
import { anchorKey, exceedsSearchLimit } from './conversation-organizer'

const changed = 'This passage changed or is no longer available. Return to the results or search again.'

/**
 * Results live only as long as this account's dialog. Every passage is read afresh by
 * revision and occurrence. The live Fil can withdraw access even during a request.
 */
export function useConversationSearch(input: Ref<SearchChatsInput>, items: Ref<FilItem[]>, running?: Ref<boolean>, members?: Ref<string[] | undefined>) {
  const byId = computed(() => new Map(items.value.map(item => [item.chatId, item])))
  // The response can outrun the Fil stream, especially with a saved list at startup.
  // Keep the search order, rendering a passage only once its conversation is visible.
  const matches = shallowRef<SearchHit[]>([])
  const hits = computed(() => matches.value.filter(hit => byId.value.has(hit.anchor.chatId)))
  const withdrawn = new Set<string>()
  const nextCursor = ref<string | null>(null)
  const busy = ref(false)
  const error = ref('')
  const selected = shallowRef<SearchAnchor>()
  const passage = shallowRef<SearchHit>()
  const newer = ref(false)
  let latestRevision: string | undefined
  const current = computed(() => selected.value && byId.value.get(selected.value.chatId))
  const index = computed(() => selected.value ? hits.value.findIndex(hit => anchorKey(hit.anchor) === anchorKey(selected.value!)) : -1)
  let request: AbortController | undefined
  let reloadOnReturn = false

  function cancel() {
    request?.abort()
    request = undefined
    busy.value = false
  }

  onScopeDispose(cancel)

  function activityChanged() {
    // Preserve this obligation across Next/Previous, even if the new
    // occurrence belongs to another conversation with no recent activity.
    reloadOnReturn = true
    newer.value = true
  }

  // A streaming reply can advance without changing the chat summary. Check the
  // revision while the reader is visible, without replacing the text under it.
  watch(passage, (hit, _, cleanup) => {
    newer.value = false
    const observed = latestRevision
    if (!hit || !observed || !running)
      return
    const controller = new AbortController()
    const { signal } = controller
    let checking = false
    const timer = setInterval(async () => {
      if (!running.value || document.hidden || newer.value || checking)
        return
      checking = true
      try {
        const response = await searchChats((path, options) => apiOnce(path, { ...options, signal }), {
          ...input.value,
          open: hit.anchor,
        })
        if (!signal.aborted && (response.stale || response.latestRevision !== observed))
          activityChanged()
      }
      catch { /* The next visible interval will try again. */ }
      finally {
        checking = false
      }
    }, 6000)
    cleanup(() => {
      clearInterval(timer)
      controller.abort()
    })
  })

  function closePassage() {
    cancel()
    error.value = ''
    selected.value = undefined
    passage.value = undefined
  }

  function reset() {
    reloadOnReturn = false
    closePassage()
    matches.value = []
    withdrawn.clear()
    nextCursor.value = null
  }

  watch(byId, (visible, previous) => {
    // Drop removed conversations, including any late response still in flight.
    for (const id of previous.keys()) {
      if (!visible.has(id))
        withdrawn.add(id)
    }

    if (withdrawn.size)
      matches.value = matches.value.filter(hit => !withdrawn.has(hit.anchor.chatId))

    if (selected.value && !current.value) {
      cancel()
      passage.value = undefined
      error.value = changed
    }
  })

  async function load(open?: SearchAnchor) {
    cancel()
    if (input.value.groupId && members && !members.value)
      return
    const controller = new AbortController()
    request = controller
    const { signal } = controller
    busy.value = true
    error.value = ''
    if (open) {
      selected.value = open
      passage.value = undefined
    }

    try {
      const criteria = input.value
      const first = !nextCursor.value
      const start = matches.value.length
      // Sparse searches may need multiple bounded reads. Leave longer scans under user control.
      for (let page = 0; page < 5; page++) {
        const response = await searchChats((path, options) => api(path, { ...options, signal }), {
          ...criteria,
          cursor: open ? undefined : nextCursor.value ?? undefined,
          open,
        })
        if (signal.aborted)
          return
        if (response.stale) {
          error.value = open ? changed : 'These results changed. Search again to see the latest matches.'
          // A replaced revision may account for several hits across multiple
          // pages. Restart from the same filters instead of reusing its cursor.
          matches.value = []
          nextCursor.value = null
          reloadOnReturn = !!selected.value
          return
        }

        if (open) {
          if (!current.value || response.hits.length !== 1 || anchorKey(response.hits[0].anchor) !== anchorKey(open)) {
            error.value = changed
            return
          }

          latestRevision = response.latestRevision
          passage.value = response.hits[0]
          analytics.track('conversation_passage_opened', { source: open.source })
          return
        }

        const known = new Set(matches.value.map(hit => anchorKey(hit.anchor)))
        // The default view already has an immediate section for matching titles.
        const added = response.hits.filter(({ anchor }) => (criteria.source === 'title' || anchor.source !== 'title')
          && !withdrawn.has(anchor.chatId) && !known.has(anchorKey(anchor)))
        matches.value = [...matches.value, ...added]
        nextCursor.value = response.nextCursor
        if (!nextCursor.value || matches.value.length - start >= 20)
          break
      }

      if (first) {
        analytics.track('conversation_search_completed', {
          result_count: hits.value.length,
          filtered: !!(criteria.projectId || criteria.groupId || criteria.agentId || criteria.source || criteria.chatId),
        })
      }
    }
    catch {
      if (!signal.aborted)
        error.value = 'Could not load these results. Check your connection and try again.'
    }
    finally {
      if (!signal.aborted)
        busy.value = false
    }
  }

  function refresh() {
    reset()
    if (input.value.query)
      void load()
  }

  function back() {
    if (reloadOnReturn)
      refresh()
    else
      closePassage()
  }

  watch([() => input.value, () => JSON.stringify(members?.value)], ([criteria], [previous], cleanup) => {
    // A membership refresh invalidates pagination, but should not move the reader.
    // The visibility watcher handles removal of the selected conversation itself.
    if (criteria === previous && selected.value) {
      if (passage.value)
        cancel()
      nextCursor.value = null
      reloadOnReturn = true
      return
    }

    reset()
    if (!criteria.query)
      return
    if (exceedsSearchLimit(criteria.query)) {
      error.value = 'Use up to 200 characters.'
      return
    }

    busy.value = true
    const timer = setTimeout(() => void load(), 300)
    cleanup(() => clearTimeout(timer))
  }, { immediate: true })

  async function next() {
    if (index.value + 1 >= hits.value.length && nextCursor.value)
      await load()
    if (!selected.value || index.value < 0 || error.value)
      return
    const hit = hits.value[index.value + 1]
    if (hit)
      await load(hit.anchor)
  }

  return {
    hits,
    nextCursor,
    selected,
    passage,
    newer,
    activityChanged,
    current,
    index,
    error,
    busy,
    load,
    refresh,
    back,
    next,
  }
}
