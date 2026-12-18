import type { LiveBatch } from '../../../packages/contracts/live'
import type { CachedHistory } from './history-cache'
import { computed, shallowRef } from 'vue'

type Visible
  = | { kind: 'opening' }
    | { kind: 'preview', saved: CachedHistory }
    | { kind: 'confirmed-preview' }
    | { kind: 'current' }

/**
 * A replay can span several batches while an older, complete snapshot
 * remains on screen. Only the end of the replay makes its cursor safe to save.
 */
export function useLiveSync(current?: (saved: CachedHistory) => boolean) {
  const visible = shallowRef<Visible>({ kind: 'opening' })
  let replay: 'partial' | 'partial-with-state' | 'complete' = 'partial'

  function reset() {
    replay = 'partial'
    visible.value = { kind: 'opening' }
  }

  function restore(saved: CachedHistory) {
    replay = 'complete'
    visible.value = { kind: 'preview', saved }
  }

  function invalidate() {
    // A timeline reset can retain server state from a previous batch.
    if (replay === 'complete')
      replay = 'partial'
  }

  function accept(batch: LiveBatch) {
    const suppliedState = replay === 'partial-with-state' || !!batch.state || !!batch.chatChanges
    if (batch.more) {
      replay = suppliedState ? 'partial-with-state' : 'partial'
      return false
    }

    replay = 'complete'
    // An empty confirmation clears the updating notice. The list still
    // comes from the cache until the server actually supplies state.
    if (visible.value.kind === 'current')
      return true
    if (suppliedState || visible.value.kind === 'opening')
      visible.value = { kind: 'current' }
    else if (visible.value.kind === 'preview')
      visible.value = { kind: 'confirmed-preview' }
    return true
  }

  return {
    reset,
    restore,
    invalidate,
    accept,
    get complete() { return replay === 'complete' },
    catchingUp: computed(() => visible.value.kind === 'opening'),
    restored: computed(() => visible.value.kind === 'preview' || visible.value.kind === 'confirmed-preview'),
    synced: computed(() => visible.value.kind === 'current' || visible.value.kind === 'confirmed-preview'),
    stale: computed(() => visible.value.kind === 'preview' && current?.(visible.value.saved) === false),
  }
}
