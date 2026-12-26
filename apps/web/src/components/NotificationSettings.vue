<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { analytics } from '../analytics'
import { accountApi, redirect, state } from '../api'
import { accountSettingsUrl, installationHost } from '../beacon-location'
import { BellRing } from '../icons'
import { useSwappedFocus } from '../navigation-focus'
import AccountConfirmation from './AccountConfirmation.vue'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

// Settings give it a card of its own; a dialog already is one, with their name on it.
defineProps<{ embedded?: boolean }>()
const root = ref<HTMLElement>()
const deviceKey = `cairn-push-device:${state.accountId}`
const signedIn = !!state.accountId
const supported = 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window && window.isSecureContext
const enabled = ref(false)
const busy = ref(false)
const loading = ref(true)
const error = ref('')
const denied = ref(supported && Notification.permission === 'denied')
const confirmingIdentity = ref(false)
useSwappedFocus(() => confirmingIdentity.value, root)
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
  <div :id="embedded ? 'notifications' : undefined" ref="root" class="min-w-0 scroll-mt-7">
    <div v-if="confirmingIdentity" class="settings-card" :class="{ 'rounded-[20px] border border-line bg-surface p-5 phone:p-4': embedded }">
      <AccountConfirmation
        title="Confirm identity before enabling notifications"
        return-label="Back to notifications"
        @close="confirmingIdentity = false"
        @confirmed="confirmingIdentity = false; error = ''"
      />
    </div>
    <SettingsSection
      v-show="!confirmingIdentity"
      :title="embedded ? 'Notifications' : 'This device'"
      :label="embedded ? 'Notifications' : 'This device'"
      :bare="!embedded"
    >
      <SettingsRow
        :icon="BellRing"
        label="Agent notifications"
        help="Know when your agent asks you something or finishes what you asked, across all your installations, even with the app closed. Questions and replies stay private."
      >
        <template #label>
          <h3 class="text-sm! font-semibold!">
            Agent notifications
          </h3>
        </template>
        <span v-if="enabled" class="rounded-full bg-success-surface px-2.5 py-1 text-xs font-semibold text-success" role="status">Notifications on</span>
      </SettingsRow>
      <div class="grid min-w-0 grid-cols-1 gap-3 border-t border-line py-4 text-[13px] leading-relaxed text-muted">
        <p v-if="!signedIn">
          Sign in to your Cairn account to manage push notifications on this device.
        </p>
        <div v-else-if="installationHost">
          <UiButton size="small" class="rounded-full" @click="redirect(accountSettingsUrl(installationHost, false, state.accountId, state.installationId))">
            Manage notifications
          </UiButton>
        </div>
        <p v-else-if="ios && !installed">
          On iPhone or iPad, add Cairn to your Home Screen from Safari’s Share menu, then enable notifications in that app.
        </p>
        <p v-else-if="!supported">
          This browser doesn’t support push notifications. Use a browser with Web Push on HTTPS.
        </p>
        <p v-else-if="denied">
          Notifications are blocked. Allow them in this site’s browser settings, then reopen this panel.
        </p>
        <div v-else class="flex flex-wrap items-center gap-2">
          <UiButton
            v-if="!enabled"
            size="small"
            class="rounded-full"
            :disabled="busy || loading"
            @click="confirmingIdentity = true"
          >
            Confirm identity
          </UiButton>
          <UiButton
            size="small"
            class="rounded-full"
            :variant="enabled ? 'default' : 'primary'"
            :disabled="busy || loading"
            @click="toggle"
          >
            {{ busy ? 'Updating…' : enabled ? 'Disable on this device' : 'Enable on this device' }}
          </UiButton>
        </div>
        <div v-if="signedIn && supported && !enabled && !installationHost" class="flex min-w-0 items-center gap-1">
          <p>Confirm with an email code or passkey first.</p>
          <UiHelp about="enabling notifications" text="Confirm with an email code or passkey before enabling notifications. Google or GitHub sign-in alone doesn’t confirm this action." />
        </div>
        <UiAlert v-if="error" class="my-0!">
          {{ error }}
        </UiAlert>
      </div>
    </SettingsSection>
  </div>
</template>
