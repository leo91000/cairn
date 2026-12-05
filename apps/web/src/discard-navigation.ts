import type { RouteLocationNormalized, RouteParamsGeneric, Router } from 'vue-router'
import { nextTick, onScopeDispose, shallowRef } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRouter } from 'vue-router'
import { focusAndReveal, focusIsUnclaimed, focusPageHeading } from './navigation-focus'

export function editorUpdateGuard(confirm: () => true | Promise<boolean>, params: string[]) {
  return (to: RouteParamsGeneric, from: RouteParamsGeneric) =>
    params.some(param => to[param] !== from[param]) ? confirm() : true
}

function scheduleEditorArrivalFocus(router: Router, targetFullPath: string) {
  // The outlet remounts on a path change. Take over from the dialog once the new editor exists.
  const remove = router.afterEach((destination, _from, failure) => {
    remove()
    if (!failure && destination.fullPath === targetFullPath) {
      void nextTick(() => {
        if (!focusIsUnclaimed(document))
          return

        const main = document.querySelector('main') ?? undefined
        if (!focusPageHeading(main))
          focusAndReveal(main?.querySelector<HTMLElement>('[data-editor-arrival-focus]'))
      })
    }
  })
}

export function guardEditorNavigation(confirm: () => true | Promise<boolean>, ...params: string[]) {
  const router = useRouter()
  const confirmUpdate = editorUpdateGuard(confirm, params)
  let bypassTarget: string | undefined

  function interceptPopstate(decision: true | Promise<boolean>, to: RouteLocationNormalized, from: RouteLocationNormalized, focusOnArrival = false): true | false | Promise<boolean> {
    if (decision === true)
      return true

    // Browser Back/Forward (popstate) updates window.location before guards run.
    // Abort synchronously so the URL returns to the editor immediately while
    // the discard prompt is open, then replay the navigation on Discard.
    const currentUrl = `${window.location.pathname}${window.location.search}${window.location.hash}`
    const fromUrl = router.resolve(from).href
    if (currentUrl !== fromUrl) {
      const target = to.fullPath
      void decision.then((discard) => {
        if (!discard)
          return
        bypassTarget = target
        if (focusOnArrival)
          scheduleEditorArrivalFocus(router, target)
        void router.push(target).finally(() => {
          if (bypassTarget === target)
            bypassTarget = undefined
        })
      })
      return false
    }

    return decision
  }

  onBeforeRouteLeave((to, from) => {
    if (bypassTarget === to.fullPath) {
      bypassTarget = undefined
      return true
    }

    return interceptPopstate(confirm(), to, from)
  })
  onBeforeRouteUpdate((to, from) => {
    if (bypassTarget === to.fullPath) {
      bypassTarget = undefined
      return true
    }

    const decision = interceptPopstate(confirmUpdate(to.params, from.params), to, from, true)
    if (decision === true || decision === false)
      return decision

    return decision.then((allowed) => {
      if (!allowed)
        return false

      scheduleEditorArrivalFocus(router, to.fullPath)
      return true
    })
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
