import type { Ref } from 'vue'
import type { AccountSession } from './beacon-session'
import { onScopeDispose, ref, watch } from 'vue'
import { endUnauthenticatedBeaconSession, redirect, state } from './api'
import { installationHost } from './beacon-location'

/** Keeps the status of the account's installations current. `addressChanged` tells that the open one moved. */
export function useInstallationAvailability(session: Ref<AccountSession | null>) {
  const addressChanged = ref(false)
  let availabilityFailures = 0
  watch(session, () => {
    availabilityFailures = 0
  }, { flush: 'sync' })

  let availabilityTimer: ReturnType<typeof setTimeout> | undefined
  let availabilityRequest: AbortController | undefined
  let availabilityStopped = false

  async function refreshAvailability() {
    clearTimeout(availabilityTimer)
    if (availabilityStopped || !session.value?.authenticated || document.hidden || state.redirecting || state.signingOut)
      return
    availabilityRequest?.abort()
    const controller = new AbortController()
    availabilityRequest = controller
    const current = session.value
    let timedOut = false
    const deadline = setTimeout(() => {
      timedOut = true
      controller.abort()
    }, 10_000)
    try {
      const response = await fetch('/api/installations', { credentials: 'same-origin', signal: controller.signal })
      if (controller.signal.aborted)
        return
      if (response.status === 401 && session.value === current && !availabilityStopped) {
        availabilityStopped = true
        endUnauthenticatedBeaconSession()
        redirect(window.location.href)
        return
      }

      if (installationHost && response.status === 410 && session.value === current) {
        addressChanged.value = true
        return
      }

      if (!response.ok)
        throw new Error('Installation status unavailable')
      const statuses = await response.json() as AccountSession['installations']
      if (controller.signal.aborted || session.value !== current || availabilityStopped)
        return
      addressChanged.value = false
      for (const item of current.installations) {
        const status = statuses.find(status => status.id === item.id)
        if (status?.slug && status.slug !== item.slug) {
          // Account pages stay on Beacon and still have the old slug in their route.
          if (item.id === state.installationId)
            addressChanged.value = true
          else
            item.slug = status.slug
        }

        item.online = status?.online ?? false
        item.updateRequired = status?.updateRequired ?? false
      }

      const currentInstallation = current.installations.find(item => item.id === state.installationId)
      state.installationOnline = currentInstallation?.online
      state.installationUpdateRequired = currentInstallation?.updateRequired ?? false

      availabilityFailures = 0
    }
    catch {
      if (availabilityRequest !== controller || (controller.signal.aborted && !timedOut) || session.value !== current)
        return
      // A single lost Beacon poll says nothing about a working direct channel.
      availabilityFailures++
      if (availabilityFailures >= 2) {
        for (const item of current.installations)
          item.online = false
        state.installationOnline = false
      }
    }
    finally {
      clearTimeout(deadline)
      if (availabilityRequest === controller) {
        availabilityRequest = undefined
        if (!availabilityStopped && (!controller.signal.aborted || timedOut) && !state.signingOut && session.value?.authenticated)
          availabilityTimer = setTimeout(refreshAvailability, Math.min(15000, 3000 * 2 ** Math.min(availabilityFailures, 3)))
      }
    }
  }

  watch(() => [session.value?.authenticated, state.signingOut, state.redirecting], () => {
    if (state.signingOut || state.redirecting || !session.value?.authenticated)
      availabilityRequest?.abort()
    void refreshAvailability()
  }, { flush: 'sync' })

  function visibleAvailability() {
    if (!document.hidden)
      void refreshAvailability()
  }

  document.addEventListener('visibilitychange', visibleAvailability)
  onScopeDispose(() => {
    availabilityStopped = true
    availabilityRequest?.abort()
    clearTimeout(availabilityTimer)
    document.removeEventListener('visibilitychange', visibleAvailability)
  })

  return { addressChanged, refreshAvailability }
}
