import { shallowReactive, watch } from 'vue'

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
  const changed = shallowReactive(new Set<Key>())
  let previous = new Map(states())

  watch(() => [...states()], (next) => {
    const visible = shown() && !globalThis.matchMedia?.('(prefers-reduced-motion: reduce)').matches
    for (const [key, state] of next) {
      const known = previous.has(key)
      const before = previous.get(key) as State
      if (visible && known && before !== state && announces(before, state))
        changed.add(key)
    }

    previous = new Map(next)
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
