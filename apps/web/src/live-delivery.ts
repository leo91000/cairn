import type { LiveBatch } from '../../../packages/contracts/live'

const silenceLimit = 45_000
const firstListLimit = 12_000

type ListPhase
  = | { kind: 'idle' | 'expected' | 'receiving' }
    | { kind: 'delivered', batch: LiveBatch }

/**
 * A transport attempt has two independent deadlines. Pings count as
 * activity, but only list progress can extend the snapshot deadline.
 */
export function liveDelivery(paged: boolean, afterStall: boolean, retry: (reason: 'silent' | 'stalled') => void) {
  let phase: ListPhase = { kind: paged ? 'expected' : 'idle' }
  let upgrade = false
  let silence: ReturnType<typeof setTimeout>
  let deadline: ReturnType<typeof setTimeout> | undefined

  function alive() {
    clearTimeout(silence)
    silence = setTimeout(retry, silenceLimit, 'silent')
  }

  function progress() {
    clearTimeout(deadline)
    deadline = setTimeout(retry, afterStall ? silenceLimit : firstListLimit, 'stalled')
  }

  function page() {
    phase = { kind: 'receiving' }
    progress()
    alive()
  }

  function received(batch: LiveBatch | undefined) {
    alive()
    if (!batch) {
      // A fragment of the enclosing batch is progress only while waiting.
      if (phase.kind === 'expected' || phase.kind === 'receiving')
        progress()
      return
    }

    if (batch.state?.chats) {
      clearTimeout(deadline)
      phase = { kind: 'delivered', batch }
    }
    else if (batch.state?.listPending && phase.kind !== 'receiving') {
      phase = { kind: 'receiving' }
      progress()
    }
  }

  // An older batch can finish downloading after the next list has begun.
  // Never hand over the transport in the middle of that new list.
  function accepted(batch: LiveBatch) {
    if (!batch.state?.chats)
      return false
    afterStall = false
    if (phase.kind !== 'delivered' || phase.batch !== batch)
      return false
    phase = { kind: 'idle' }
    return upgrade
  }

  function deferUpgrade() {
    if (afterStall || (phase.kind !== 'receiving' && phase.kind !== 'delivered'))
      return false
    upgrade = true
    return true
  }

  function close() {
    clearTimeout(silence)
    clearTimeout(deadline)
  }

  if (paged)
    progress()
  alive()
  return {
    alive,
    page,
    received,
    accepted,
    deferUpgrade,
    close,
  }
}
