<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { analytics } from '../analytics'
import { accountApi, redirect, state } from '../api'
import { accountSettingsUrl, installationHost } from '../beacon-location'
import { BellRing } from '../icons'
import AccountConfirmation from './AccountConfirmation.vue'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const deviceKey = `cairn-push-device:${state.accountId}`
const signedIn = !!state.accountId
const supported = 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window && window.isSecureContext
const enabled = ref(false)
const busy = ref(false)
const loading = ref(true)
const error = ref('')
const denied = ref(supported && Notification.permission === 'denied')
const confirmingIdentity = ref(false)
const ios = /iPad|iPhone|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1)
const installed = window.matchMedia('(display-mode: standalone)').matches || (navigator as Navigator & { standalone?: boolean }).standalone
let registration: ServiceWorkerRegistration | undefined
onMounted(async () => {
  try {
    if (installationHost || !supported || !signedIn)
      return
    registration = await navigator.serviceWorker.getRegistration()
    const subscription = await registration?.pushManager.getSubscription()
    const id = localStorage.getItem(deviceKey)
    enabled.value = !!subscription && !!id && (await accountApi(`/notifications/subscriptions/${id}`)).registered
  }
  catch (e) { error.value = (e as Error).message }
  finally { loading.value = false }
})

async function toggle() {
  if (busy.value)
    return
  busy.value = true
  error.value = ''
  try {
    // Permission must be requested from the click itself (including on iOS).
    if (!enabled.value && await Notification.requestPermission() !== 'granted') {
      denied.value = Notification.permission === 'denied'
      return
    }

    registration ??= await navigator.serviceWorker.register('/sw.js')
    await navigator.serviceWorker.ready
    let subscription = await registration.pushManager.getSubscription()
    if (enabled.value) {
      const id = localStorage.getItem(deviceKey)
      if (id)
        await accountApi(`/notifications/subscriptions/${id}`, { method: 'DELETE' })
      await subscription?.unsubscribe()
      localStorage.removeItem(deviceKey)
      enabled.value = false
      analytics.track('notifications_toggled', { enabled: false })
      return
    }

    const { publicKey } = await accountApi<{ publicKey: string }>('/notifications')
    const key = Uint8Array.from(atob(publicKey.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0))
    const currentKey = subscription?.options.applicationServerKey
    const currentKeyBytes = currentKey ? new Uint8Array(currentKey) : undefined
    const usesBeaconKey = !!currentKeyBytes
      && currentKeyBytes.length === key.length
      && currentKeyBytes.every((byte, index) => byte === key[index])

    if (subscription && !usesBeaconKey) {
      await subscription.unsubscribe()
      subscription = null
    }

    subscription ??= await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key })
    let id: string
    try {
      ({ id } = await accountApi<{ id: string }>('/notifications/subscriptions', { method: 'POST', body: JSON.stringify(subscription.toJSON()) }))
    }
    catch (cause) {
      await subscription.unsubscribe()
      localStorage.removeItem(deviceKey)
      throw cause
    }

    localStorage.setItem(deviceKey, id)
    enabled.value = true
    analytics.track('notifications_toggled', { enabled: true })
  }
  catch (e) { error.value = (e as Error).message }
  finally { busy.value = false }
}
</script>

<template>
  <AccountConfirmation
    v-if="confirmingIdentity"
    title="Confirm identity before enabling notifications"
    return-label="Back to notifications"
    @close="confirmingIdentity = false"
    @confirmed="confirmingIdentity = false; error = ''"
  />
  <div v-show="!confirmingIdentity" class="space-y-3">
    <div class="flex items-start gap-3">
      <span class="grid size-10 shrink-0 place-items-center rounded-xl bg-accent/10 text-accent"><Icon :name="BellRing" :size="20" /></span>
      <div>
        <h3 class="text-sm font-semibold">
          Agent notifications
        </h3>
        <p class="mt-1! mb-0! text-xs leading-relaxed text-muted">
          Know when your agent asks you something or finishes what you asked, across all your installations, even with the app closed. Questions and replies stay private.
        </p>
      </div>
    </div>
    <p v-if="!signedIn" class="text-xs text-muted">
      Sign in to your Cairn account to manage push notifications on this device.
    </p>
    <div v-else-if="installationHost">
      <UiButton size="small" @click="redirect(accountSettingsUrl(installationHost, false, state.accountId, state.installationId))">
        Manage notifications
      </UiButton>
    </div>
    <p v-else-if="ios && !installed" class="text-xs text-muted">
      On iPhone or iPad, add Cairn to your Home Screen from Safari’s Share menu, then enable notifications in that app.
    </p>
    <p v-else-if="!supported" class="text-xs text-muted">
      This browser doesn’t support push notifications. Use a browser with Web Push on HTTPS.
    </p>
    <p v-else-if="denied" class="text-xs text-muted">
      Notifications are blocked. Allow them in this site’s browser settings, then reopen this panel.
    </p>
    <div v-else class="flex items-center gap-3">
      <UiButton
        v-if="!enabled"
        size="small"
        :disabled="busy || loading"
        @click="confirmingIdentity = true"
      >
        Confirm identity
      </UiButton>
      <UiButton
        size="small"
        :variant="enabled ? 'default' : 'primary'"
        :disabled="busy || loading"
        @click="toggle"
      >
        {{ busy ? 'Updating…' : enabled ? 'Disable on this device' : 'Enable on this device' }}
      </UiButton><span v-if="enabled" class="text-[11px] text-accent" role="status">Notifications on</span>
    </div>
    <p v-if="signedIn && supported && !enabled && !installationHost" class="text-xs text-muted">
      Confirm with an email code or passkey before enabling notifications. Google or GitHub sign-in alone doesn’t confirm this action.
    </p>
    <UiAlert v-if="error">
      {{ error }}
    </UiAlert>
  </div>
</template>
