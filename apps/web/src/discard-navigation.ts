import type { RouteLocationNormalized, RouteParamsGeneric, Router } from 'vue-router'
import {
  getCurrentInstance,
  nextTick,
  onScopeDispose,
  shallowRef,
} from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRouter } from 'vue-router'
import {
  focusAndReveal,
  focusIsUnclaimed,
  focusPageHeading,
  focusSkillHeading,
} from './navigation-focus'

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
        if (!focusSkillHeading(main, destination.path) && !focusPageHeading(main))
          focusAndReveal(main?.querySelector<HTMLElement>('[data-editor-arrival-focus]'))
      })
    }
  })
}

function historyPosition() {
  const position: unknown = typeof window !== 'undefined' ? window.history.state?.position : undefined
  return typeof position === 'number' ? position : undefined
}

/** Asks before a navigation, a reload or a closed tab loses the editor's unsaved changes. */
export function guardEditorNavigation(hasUnsavedChanges: () => boolean, confirmLeave: () => Promise<boolean>, ...params: string[]) {
  const router = useRouter()
  const confirm = () => hasUnsavedChanges() ? confirmLeave() : true
  const confirmUpdate = editorUpdateGuard(confirm, params)
  let bypass: { fullPath: string, position?: number } | undefined
  let disposed = false
  let currentPosition = historyPosition()
  let navigationGeneration = 0
  const stopTrackingPosition = router?.afterEach?.((_to, _from, failure) => {
    if (!failure) {
      currentPosition = historyPosition()
      navigationGeneration += 1
      bypass = undefined
    }
  })
  const warnBeforeUnload = (event: BeforeUnloadEvent) => {
    if (hasUnsavedChanges())
      event.preventDefault()
  }

  if (typeof window !== 'undefined')
    window.addEventListener('beforeunload', warnBeforeUnload)
  onScopeDispose(() => {
    disposed = true
    bypass = undefined
    stopTrackingPosition?.()
    if (typeof window !== 'undefined')
      window.removeEventListener('beforeunload', warnBeforeUnload)
  })

  function consumeBypass(to: RouteLocationNormalized) {
    if (!bypass)
      return false
    const pending = bypass
    bypass = undefined
    return pending.fullPath === to.fullPath
      && (pending.position === undefined || historyPosition() === pending.position)
  }

  function interceptPopstate(decision: true | Promise<boolean>, to: RouteLocationNormalized, from: RouteLocationNormalized, focusOnArrival = false): true | false | Promise<boolean> {
    if (decision === true)
      return true

    // Browser Back/Forward (popstate) updates window.location before guards run.
    // Abort synchronously so the URL returns to the editor immediately while
    // the discard prompt is open, then continue the original history traversal on Discard.
    const originPosition = currentPosition
    const originGeneration = navigationGeneration
    const targetPosition = historyPosition()
    const delta = originPosition !== undefined && targetPosition !== undefined
      ? targetPosition - originPosition
      : undefined
    const currentUrl = typeof window !== 'undefined'
      ? `${window.location.pathname}${window.location.search}${window.location.hash}`
      : undefined
    const fromUrl = router?.resolve?.(from).href
    const isPopstate = delta !== undefined
      ? delta !== 0
      : (currentUrl !== undefined && fromUrl !== undefined && currentUrl !== fromUrl)
    if (isPopstate) {
      const target = to.fullPath
      void decision.then((discard) => {
        if (!discard || disposed || navigationGeneration !== originGeneration || currentPosition !== originPosition)
          return
        if (originPosition !== undefined && historyPosition() !== originPosition)
          return

        const nextBypass = { fullPath: target, position: targetPosition }
        bypass = nextBypass
        if (focusOnArrival)
          scheduleEditorArrivalFocus(router, target)
        if (delta) {
          router.go(delta)
        }
        else {
          void router.push(target).finally(() => {
            if (bypass === nextBypass)
              bypass = undefined
          })
        }
      })
      return false
    }

    return decision
  }

  onBeforeRouteLeave((to, from) => {
    if (consumeBypass(to))
      return true

    return interceptPopstate(confirm(), to, from)
  })
  onBeforeRouteUpdate((to, from) => {
    if (consumeBypass(to))
      return true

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
  const router = getCurrentInstance() ? useRouter() : undefined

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

  const stopInvalidating = router?.afterEach?.((_to, _from, failure) => {
    if (!failure && pendingLeave.value)
      resolveLeave(false)
  })
  onScopeDispose(() => {
    stopInvalidating?.()
    resolveLeave(false)
  })
  return { pendingLeave, confirmLeave, resolveLeave }
}
