import { shallowReactive, watch } from 'vue'
import { useLiveMoments } from './live-moments'

/**
 * The keys whose state changed while shown, so their mark announces that change once. States
 * present on the first read are at rest: opening an old conversation replays nothing. A key leaves
 * the set once its mark has [settle]d, so a later change announces itself again. Changes made
 * while the marks are not [shown], or under reduced motion, rest: their mark never plays to settle.
 */
export function useLiveChanges<Key, State>(
  states: () => Iterable<readonly [Key, State]>,
  announces: (before: State, after: State) => boolean,
  shown: () => boolean = () => true,
) {
  const live = useLiveMoments()
  const changed = shallowReactive(new Set<Key>())
  let previous = new Map(states())

  watch(() => [...states()], (next) => {
    const visible = shown() && live()
    const current = new Map(next)
    // A removed mark cannot fire animationend. Never transfer its animation to a new row.
    for (const key of changed) {
      if (!visible || !current.has(key) || current.get(key) !== previous.get(key))
        changed.delete(key)
    }

    for (const [key, state] of current) {
      const known = previous.has(key)
      const before = previous.get(key) as State
      if (visible && known && before !== state && announces(before, state))
        changed.add(key)
    }

    previous = current
  })

  // Marks hidden before they settle would play later, for a change no longer live.
  watch(shown, (visible) => {
    if (!visible)
      changed.clear()
  })

  return {
    has: (key: Key) => changed.has(key),
    settle: (key: Key) => changed.delete(key),
  }
}
