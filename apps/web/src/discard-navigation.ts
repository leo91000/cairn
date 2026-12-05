import type { RouteParamsGeneric } from 'vue-router'
import { nextTick, onScopeDispose, shallowRef } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRouter } from 'vue-router'
import { focusAndReveal, focusIsUnclaimed, focusPageHeading } from './navigation-focus'

export function editorUpdateGuard(confirm: () => true | Promise<boolean>, params: string[]) {
  return (to: RouteParamsGeneric, from: RouteParamsGeneric) =>
    params.some(param => to[param] !== from[param]) ? confirm() : true
}

export function guardEditorNavigation(confirm: () => true | Promise<boolean>, ...params: string[]) {
  const router = useRouter()
  const confirmUpdate = editorUpdateGuard(confirm, params)
  onBeforeRouteLeave(confirm)
  onBeforeRouteUpdate(async (to, from) => {
    const decision = confirmUpdate(to.params, from.params)
    if (decision === true)
      return true
    if (!await decision)
      return false

    // The outlet remounts on a path change. Take over from the dialog once the new editor exists.
    const remove = router.afterEach((destination, _from, failure) => {
      remove()
      if (!failure && destination === to) {
        void nextTick(() => {
          if (!focusIsUnclaimed(document))
            return

          const main = document.querySelector('main') ?? undefined
          if (!focusPageHeading(main))
            focusAndReveal(main?.querySelector<HTMLElement>('[data-editor-arrival-focus]'))
        })
      }
    })
    return true
  })
}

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
