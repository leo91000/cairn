import type { Router } from 'vue-router'
import { reactive } from 'vue'

declare const __CAIRN_WEB_BUILD_ID__: string

export const webUpdate = reactive({ available: false, loadFailed: false, destination: '' })

// Vite dispatches preloadError immediately before rejecting the import.
// Match the actual rejection so unrelated errors still reach the recovery UI.
const idleErrors = new WeakSet<Error>()

export function preloadQuietly(...imports: Promise<unknown>[]) {
  for (const pending of imports) {
    void pending.catch((error) => {
      if (error instanceof Error)
        idleErrors.add(error)
    })
  }
}

/** Wait for idle time in a visible, online tab, even if it opened in the background. */
export function whenPageIdle(load: () => void) {
  let cancel: (() => void) | undefined

  function stop() {
    cancel?.()
    document.removeEventListener('visibilitychange', schedule)
    window.removeEventListener('online', schedule)
    window.removeEventListener('offline', schedule)
  }

  function run() {
    cancel = undefined
    if (document.hidden || !navigator.onLine)
      return
    stop()
    load()
  }

  function schedule() {
    cancel?.()
    cancel = undefined
    if (document.hidden || !navigator.onLine)
      return
    if (window.requestIdleCallback) {
      const id = window.requestIdleCallback(run, { timeout: 3000 })
      cancel = () => window.cancelIdleCallback(id)
      return
    }

    const timer = setTimeout(run, 1000)
    cancel = () => clearTimeout(timer)
  }

  document.addEventListener('visibilitychange', schedule)
  window.addEventListener('online', schedule)
  window.addEventListener('offline', schedule)
  schedule()
  return stop
}

function moduleLoadError(error: unknown) {
  return error instanceof Error && /Failed to fetch dynamically imported module|Importing a module script failed|error loading dynamically imported module|not a valid JavaScript MIME type for module script|Unable to preload CSS/i.test(error.message)
}

/** An open tab can outlive the deployment that supplied its lazy chunk URLs. */
export function startWebUpdates(router: Router) {
  let checking = false
  let stopped = false
  let pendingDestination = ''
  let navigation = 0

  async function check() {
    if (document.hidden || checking || stopped || webUpdate.available || !import.meta.env.PROD)
      return
    checking = true
    try {
      const response = await fetch('/web-build.json', { cache: 'no-store', signal: AbortSignal.timeout(5000) })
      if (!response.ok)
        return
      const build: unknown = await response.json()
      if (stopped || !build || typeof build !== 'object' || !('buildId' in build))
        return
      const remoteBuildId = build.buildId
      if (typeof remoteBuildId !== 'string' || !/^[a-f0-9]{64}$/.test(remoteBuildId))
        return
      webUpdate.available = remoteBuildId !== __CAIRN_WEB_BUILD_ID__
    }
    catch {
      // Offline, or a deployment that does not expose its build yet. Try later.
    }
    finally {
      checking = false
    }
  }

  function preloadFailed(event: Event) {
    const destination = pendingDestination
    const currentNavigation = navigation

    function report() {
      if (stopped || navigation !== currentNavigation)
        return
      webUpdate.loadFailed = true
      webUpdate.destination = destination
      void check()
    }

    // Let the import reject. Router errors still report actual navigations,
    // including one racing an idle import of the very same chunk.
    if (!('payload' in event) || !(event.payload instanceof Error))
      return report()
    const error = event.payload
    setTimeout(() => {
      if (!idleErrors.has(error))
        report()
    }, 0)
  }

  const removeBefore = router.beforeEach((to) => {
    navigation++
    pendingDestination = router.resolve(to.fullPath).href
  })
  const removeError = router.onError((error, to) => {
    pendingDestination = ''
    if (!moduleLoadError(error)) {
      console.error(error)
      return
    }

    webUpdate.loadFailed = true
    webUpdate.destination = router.resolve(to.fullPath).href
    void check()
  })
  const removeAfter = router.afterEach((_to, _from, failure) => {
    navigation++
    pendingDestination = ''
    if (failure)
      return
    webUpdate.loadFailed = false
    webUpdate.destination = ''
  })
  const checkVisible = () => {
    void check()
  }

  window.addEventListener('vite:preloadError', preloadFailed)
  window.addEventListener('focus', checkVisible)
  document.addEventListener('visibilitychange', checkVisible)
  const timer = setInterval(checkVisible, 60000)
  void check()

  return () => {
    stopped = true
    clearInterval(timer)
    window.removeEventListener('vite:preloadError', preloadFailed)
    window.removeEventListener('focus', checkVisible)
    document.removeEventListener('visibilitychange', checkVisible)
    removeError()
    removeBefore()
    removeAfter()
  }
}

export function reloadWebApp() {
  if (webUpdate.destination && webUpdate.destination !== `${window.location.pathname}${window.location.search}${window.location.hash}`) {
    window.location.assign(webUpdate.destination)
    return
  }

  window.location.reload()
}
