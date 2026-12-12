import type { InjectionKey } from 'vue'
import type { ChatEvent } from '../../../packages/contracts/contracts'
import type { ActivityArtifact, ActivityDetail, FoldedActivity } from './activity'
import {
  computed,
  inject,
  onScopeDispose,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { withDetails } from './activity'
import { readEventContent } from './large-timeline'

/** The stream path of the conversation or run whose activity the page shows. */
export const activityPathKey: InjectionKey<() => string | undefined> = Symbol('activity-path')

/** Replaces a folded run of calls by the calls it stands for, in the loaded history. */
export const expandFoldedKey: InjectionKey<(folded: FoldedActivity) => Promise<void>> = Symbol('expand-folded')

/** A running call's details are read again once its updates pause for this long. */
export const LIVE_DETAIL_DELAY = 500
const MAX_DETAILS = 100

// Events read whole, by conversation and event: an event never changes once stored.
const details = new Map<string, ChatEvent>()

function remember(key: string, event: ChatEvent) {
  details.delete(key)
  details.set(key, event)
  for (const old of details.keys()) {
    if (details.size <= MAX_DETAILS)
      break
    details.delete(old)
  }
}

/** A call's latest event read whole, from memory when it was read before. */
export async function readDetails(path: string, detail: ActivityDetail, signal?: AbortSignal): Promise<ChatEvent> {
  const key = `${detail.chatId}:${detail.eventId}`
  const known = details.get(key)
  if (known)
    return known
  const event = await readEventContent(path, {
    id: detail.eventId,
    chatId: detail.chatId,
    type: detail.type,
    createdAt: detail.createdAt,
  }, signal)
  remember(key, event)
  return event
}

export function cachedDetails(detail: ActivityDetail) {
  return details.get(`${detail.chatId}:${detail.eventId}`)
}

export function clearDetails() {
  details.clear()
}

/**
 * An open call with the details its summary left out. The collapsed row shows its summary;
 * opening reads its latest event whole. While the call runs, its latest event is read again
 * at most every half second, so its output stays current without streaming it to every reader.
 */
export function useArtifactDetail(artifact: () => ActivityArtifact, open: () => boolean) {
  const path = inject(activityPathKey, null)
  // The event the details come from: an open running call keeps showing the previous one
  // while the next is read.
  const loaded = shallowRef<{ item: string, event: ChatEvent }>()
  const loading = ref(false)
  const error = ref('')
  let controller: AbortController | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  // A newer snapshot arrived while the previous one was read: read again once it is done,
  // half a second after the previous read started at the earliest.
  let again = false
  let started = 0
  // The call the read under way is for.
  let reading: string | undefined

  function stop() {
    clearTimeout(timer)
    timer = undefined
    again = false
    controller?.abort()
    controller = undefined
  }

  /** The details shown belong to the artifact shown, never to the one opened before it. */
  const shown = () => loaded.value?.item === artifact().id ? loaded.value.event : undefined

  async function load(detail: ActivityDetail, base: string) {
    stop()
    const current = new AbortController()
    const item = artifact().id
    reading = item
    started = Date.now()
    controller = current
    loading.value = true
    error.value = ''
    try {
      const event = await readDetails(base, detail, current.signal)
      if (controller === current)
        loaded.value = { item, event }
    }
    catch (e) {
      if (controller === current)
        error.value = e instanceof Error ? e.message : 'Unable to load the details'
    }
    finally {
      if (controller === current) {
        loading.value = false
        controller = undefined
        if (again) {
          again = false
          timer = setTimeout(() => {
            timer = undefined
            readLatest()
          }, Math.max(0, started + LIVE_DETAIL_DELAY - Date.now()))
        }
      }
    }
  }

  function readLatest() {
    again = false
    const latest = artifact().detail
    const base = path?.()
    if (open() && latest && base)
      void load(latest, base)
  }

  function refresh() {
    const detail = artifact().detail
    const base = path?.()
    if (!open() || !detail || !base) {
      stop()
      loading.value = false
      if (loaded.value?.item !== artifact().id)
        error.value = ''
      return
    }

    // Another call opened: what was read or being read for the previous one stops.
    if ((loaded.value && loaded.value.item !== artifact().id) || (controller && reading !== artifact().id)) {
      stop()
      error.value = ''
      if (loaded.value?.item !== artifact().id)
        loaded.value = undefined
    }

    const known = cachedDetails(detail)
    if (known) {
      stop()
      loading.value = false
      error.value = ''
      loaded.value = { item: artifact().id, event: known }
      return
    }

    // A read under way finishes first, so a call updating faster than it reads still shows
    // details; the latest snapshot is read once it is done.
    if (controller) {
      again = true
      return
    }

    // A newer event of the call shown: read the latest one at most every half second, even
    // while updates keep arriving.
    const live = !!shown() && artifact().status === 'running'
    if (!live) {
      void load(detail, base)
      return
    }

    if (timer === undefined) {
      timer = setTimeout(() => {
        timer = undefined
        if (controller)
          again = true
        else
          readLatest()
      }, LIVE_DETAIL_DELAY)
    }
  }

  watch(() => [open(), artifact().id, artifact().detail?.chatId, artifact().detail?.eventId, path?.()], refresh, { immediate: true })
  onScopeDispose(stop)

  return {
    artifact: computed(() => {
      const current = artifact()
      const event = shown()
      return current.detail && event ? withDetails(current, event) : current
    }),
    /** Details are being read and none are shown yet. */
    loading: computed(() => loading.value && !shown()),
    error,
    retry: refresh,
  }
}
