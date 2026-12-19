import { shallowReactive, watch } from 'vue'

/**
 * The keys whose state changed while shown, so their mark announces that change once. States
 * present on the first read are at rest: opening an old conversation replays nothing. A key leaves
 * the set once its mark has [settle]d, so a later change announces itself again.
 */
export function useLiveChanges<Key, State>(
  states: () => Iterable<readonly [Key, State]>,
  announces: (before: State, after: State) => boolean,
) {
  const changed = shallowReactive(new Set<Key>())
  let previous = new Map(states())

  watch(() => [...states()], (next) => {
    for (const [key, state] of next) {
      const known = previous.has(key)
      const before = previous.get(key) as State
      if (known && before !== state && announces(before, state))
        changed.add(key)
    }

    previous = new Map(next)
  })

  return {
    has: (key: Key) => changed.has(key),
    settle: (key: Key) => changed.delete(key),
  }
}
