import { onScopeDispose, shallowRef } from 'vue'

// Keep the original router navigation pending so its caller can finish the focus handoff.
export function useDiscardNavigation() {
  const pendingLeave = shallowRef<((discard: boolean) => void) | null>(null)

  function resolveLeave(discard: boolean) {
    const resolve = pendingLeave.value
    pendingLeave.value = null
    resolve?.(discard)
  }

  function confirmLeave() {
    resolveLeave(false)
    return new Promise<boolean>((resolve) => {
      pendingLeave.value = resolve
    })
  }

  onScopeDispose(() => resolveLeave(false))
  return { pendingLeave, confirmLeave, resolveLeave }
}
