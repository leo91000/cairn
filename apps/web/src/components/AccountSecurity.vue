<script setup lang="ts">
import {
  computed,
  onMounted,
  onScopeDispose,
  ref,
  watch,
} from 'vue'
import { state } from '../api'
import { beaconAccountFetch } from '../beacon-account-fetch'
import { describeDevice } from '../devices'
import { Fingerprint, Mail } from '../icons'
import { useBusyFocus } from '../navigation-focus'
import { date as dateTime } from '../time'
import Icon from './Icon.vue'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

interface AccountDevice {
  id: string
  device: string
  createdAt: string
  expiresAt: string
  current: boolean
}

const props = defineProps<{
  email: string
  passkeys: boolean
  embedded?: boolean
  confirmationOnly?: boolean
  confirmationTitle?: string
  returnLabel?: string
  /** Settings show the devices and the deletion of the account apart. */
  part?: 'devices' | 'deletion'
}>()
const emit = defineEmits<{
  close: []
  signedOut: []
  confirmed: []
  confirmIdentity: []
}>()
const confirmDelete = ref(false)
const confirmation = ref('')
const sessions = ref<AccountDevice[]>([])
const audit = ref<Array<{ id: string, action: string, createdAt: string }>>([])
const recent = 6
const wholeHistory = ref(false)
const loaded = ref(false)
const historyFailed = ref(false)
const historyShown = computed(() => wholeHistory.value ? audit.value : audit.value.slice(0, recent))
const busy = ref(false)
// Each part of the page says its own failures, beside what was asked.
const devicesError = ref('')
const devicesRequest = ref<string>()
const error = ref('')
const root = ref<HTMLElement>()
// Signing out a device takes its row away, and a confirmed identity its form: the title above takes over.
let usedSection: Element | null | undefined
let confirming = false
watch(busy, (acting) => {
  if (acting) {
    usedSection = document.activeElement?.closest('.settings-section')
    confirming = Boolean(props.confirmationOnly)
  }
})
// A confirmation that ends gives the page back to what opened it.
useBusyFocus(() => busy.value, () => confirming && !props.confirmationOnly ? undefined : (usedSection?.isConnected ? usedSection : root.value)?.querySelector<HTMLElement>('[data-confirmation-title], [data-section-title]'), () => root.value)
const challenge = ref('')
const code = ref('')
const identityConfirmed = ref(false)
let confirmationTimer: ReturnType<typeof setTimeout> | undefined
onScopeDispose(() => clearTimeout(confirmationTimer))

async function request(route: string, method = 'GET', body?: unknown) {
  const response = await beaconAccountFetch(`/api/account/${route}`, {
    method,
    headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': state.csrf },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (response.status === 401) {
    const confirmingIdentity = route.startsWith('reauth/') || route.startsWith('passkeys/reauth/')
    if (confirmingIdentity) {
      // A rejected proof also uses 401; sign out only if the session is gone.
      const current = await beaconAccountFetch('/api/account/session').then((response) => {
        return response.headers.get('content-type')?.includes('application/json') ? response.json() : undefined
      }).catch(() => undefined)
      if (current?.authenticated === false)
        emit('signedOut')
    }
    else {
      emit('signedOut')
    }
  }

  const hasJson = response.headers.get('content-type')?.includes('application/json')
  const value = response.status === 204 || !hasJson ? undefined : await response.json().catch(() => undefined)
  if (!response.ok)
    throw new Error(value?.error || 'Unable to update account security.')
  if (response.status !== 204 && value === undefined)
    throw new Error('Unable to update account security.')
  return value
}

async function update(route?: string, current = false) {
  busy.value = true
  devicesError.value = ''
  devicesRequest.value = route
  try {
    if (route)
      await request(route, route === 'sessions/revoke-others' ? 'POST' : 'DELETE')
    if (current) {
      emit('signedOut')
      return
    }

    // What was asked is done: a device that left is gone, even when the list cannot be read again.
    devicesRequest.value = undefined
    if (route)
      sessions.value = sessions.value.filter(session => route === 'sessions/revoke-others' ? session.current : revocation(session) !== route)

    await Promise.all([readDevices(Boolean(route)), readHistory()])
  }
  catch (cause) {
    devicesError.value = cause instanceof Error ? cause.message : 'Unable to update account security.'
  }
  finally {
    busy.value = false
  }
}

async function readDevices(again: boolean) {
  try {
    sessions.value = (await request('sessions')).sessions
  }
  catch (cause) {
    devicesError.value = again
      ? 'Signed out, but your devices could not be read again.'
      : cause instanceof Error ? cause.message : 'Unable to update account security.'
  }
}

async function readHistory() {
  historyFailed.value = false
  try {
    audit.value = (await request('audit')).events
    loaded.value = true
  }
  catch {
    historyFailed.value = true
  }
}

function resetDeletion() {
  error.value = ''
  confirmDelete.value = false
  confirmation.value = ''
  challenge.value = ''
  code.value = ''
  identityConfirmed.value = false
  clearTimeout(confirmationTimer)
}

async function confirmIdentity(method: 'send-code' | 'email' | 'passkey') {
  busy.value = true
  error.value = ''
  try {
    if (method === 'send-code') {
      challenge.value = (await request('email-code', 'POST', { email: props.email })).challenge
      code.value = ''
      return
    }

    if (method === 'email') {
      await request('reauth/email', 'POST', { challenge: challenge.value, code: code.value })
    }
    else {
      if (!window.PublicKeyCredential?.parseRequestOptionsFromJSON)
        throw new Error('Passkeys are unavailable in this browser. Use an email code.')
      const start = await request('passkeys/reauth/start', 'POST', {})
      const credential = await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(start.options.publicKey) })
      if (!(credential instanceof PublicKeyCredential))
        throw new Error('Passkey confirmation cancelled. Please try again.')
      await request('passkeys/reauth/finish', 'POST', { challenge: start.challenge, credential: credential.toJSON() })
    }

    challenge.value = ''
    code.value = ''
    // What asked for this confirmation can be tried again.
    devicesError.value = ''
    if (props.confirmationOnly) {
      emit('confirmed')
      return
    }

    identityConfirmed.value = true
    clearTimeout(confirmationTimer)
    confirmationTimer = setTimeout(() => identityConfirmed.value = false, 5 * 60 * 1000)
  }
  catch (cause) {
    error.value = cause instanceof DOMException
      ? 'Passkey confirmation cancelled or unavailable. You can use an email code.'
      : cause instanceof Error ? cause.message : 'Unable to confirm your identity.'
  }
  finally {
    busy.value = false
  }
}

async function deleteAccount() {
  if (!identityConfirmed.value)
    return
  busy.value = true
  error.value = ''
  try {
    await request('delete', 'POST', { email: confirmation.value })
    emit('signedOut')
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to delete account.'
  }
  finally {
    busy.value = false
  }
}

function revocation(session: AccountDevice) {
  return `sessions/${encodeURIComponent(session.id)}`
}

// A refusal is said beside what was asked, and a list that could not be read under it.
const failedRequest = computed(() => devicesError.value ? devicesRequest.value ?? 'sessions' : undefined)

// The identity can be confirmed in a dialog of its own: what asked for it can then be tried again.
defineExpose({
  forgetRefusal() {
    devicesError.value = ''
  },
})

/** Another device has the same short name: this one also shows its own words. */
function alike(session: AccountDevice) {
  const { name } = describeDevice(session.device)
  return name !== session.device && sessions.value.some(other => other.id !== session.id && describeDevice(other.device).name === name)
}

function date(value: string) {
  return dateTime(new Date(value).getTime())
}

onMounted(() => {
  if (!props.confirmationOnly && props.part !== 'deletion')
    void update()
})
</script>

<template>
  <div
    v-if="confirmationOnly"
    ref="root"
    class="grid min-w-0 grid-cols-1 gap-4"
    :aria-busy="busy"
  >
    <component
      :is="embedded ? 'h2' : 'h1'"
      class="text-[21px]! leading-tight! font-bold! outline-none"
      tabindex="-1"
      data-confirmation-title
    >
      Confirm identity
    </component>
    <section class="grid min-w-0 grid-cols-1 gap-3">
      <h2 class="text-[15px]! font-semibold!">
        {{ confirmationTitle || 'Confirm identity before changing sign-in methods' }}
      </h2>
      <form class="grid min-w-0 grid-cols-1 gap-3" @submit.prevent="confirmIdentity(challenge ? 'email' : 'send-code')">
        <p class="text-[13px] text-muted">
          Confirm your identity with an email code or passkey to continue.
        </p>
        <UiButton
          v-if="passkeys"
          class="rounded-full"
          :disabled="busy"
          @click="confirmIdentity('passkey')"
        >
          <Icon :name="Fingerprint" :size="17" />
          Confirm with a passkey
        </UiButton>
        <UiButton class="rounded-full" :disabled="busy" @click="confirmIdentity('send-code')">
          <Icon :name="Mail" :size="17" />
          {{ challenge ? 'Request another confirmation code' : 'Send confirmation code' }}
        </UiButton>
        <template v-if="challenge">
          <label>Confirmation code<input
            v-model="code"
            autocomplete="one-time-code"
            inputmode="numeric"
            :disabled="busy"
          ></label>
          <UiButton class="rounded-full" :disabled="busy || !code.trim()" @click="confirmIdentity('email')">
            Verify confirmation code
          </UiButton>
        </template>
      </form>
    </section>
    <UiAlert v-if="error" class="my-0!">
      {{ error }}
    </UiAlert>
    <UiButton class="rounded-full border-transparent" :disabled="busy" @click="emit('close')">
      {{ returnLabel || 'Back to sign-in methods' }}
    </UiButton>
  </div>
  <div
    v-else
    ref="root"
    class="grid min-w-0 grid-cols-1 gap-8"
    :aria-busy="busy"
  >
    <h1 v-if="!embedded" class="text-[25px]! leading-tight! font-bold! outline-none" tabindex="-1">
      Account security
    </h1>
    <template v-if="part !== 'deletion'">
      <SettingsSection
        title="Where you are signed in"
        help="Sign out a lost device to close its live views. Agent work continues on your installations."
      >
        <ul>
          <SettingsRow
            v-for="session in sessions"
            :key="session.id"
            tag="li"
            :icon="describeDevice(session.device).icon"
          >
            <template #label>
              <p class="text-sm font-semibold wrap-anywhere text-ink">
                {{ describeDevice(session.device).name }}
              </p>
            </template>
            <template #detail>
              <p class="mt-0.5 text-[13px] leading-relaxed text-muted">
                Signed in {{ date(session.createdAt) }} · until {{ date(session.expiresAt) }}
              </p>
              <p v-if="alike(session)" class="mt-0.5 text-xs leading-relaxed wrap-anywhere text-muted">
                {{ session.device }}
              </p>
            </template>
            <div class="flex items-center gap-3">
              <span v-if="session.current" class="rounded-full bg-soft px-2.5 py-1 text-xs font-semibold text-accent">You are here</span>
              <UiButton
                size="small"
                class="rounded-full"
                :disabled="busy"
                :aria-label="session.current ? 'Sign out this device' : `Sign out ${describeDevice(session.device).name}${alike(session) ? `, signed in ${date(session.createdAt)}` : ''}`"
                @click="update(revocation(session), session.current)"
              >
                Sign out
              </UiButton>
            </div>
            <UiAlert v-if="failedRequest === revocation(session)" class="my-0! basis-full">
              {{ devicesError }}
            </UiAlert>
          </SettingsRow>
        </ul>
        <UiAlert v-if="failedRequest === 'sessions'" class="my-4!">
          {{ devicesError }}
        </UiAlert>
        <p v-if="!sessions.length" role="status" class="py-4 text-[13px] text-muted">
          {{ busy ? 'Loading your devices…' : 'Your devices could not be read.' }}
        </p>
        <SettingsRow
          label="signing out other devices"
          help="Signing out the others needs an email code or passkey confirmed in the last five minutes."
          class="border-t!"
        >
          <template #label>
            <p class="text-[13px] leading-relaxed text-muted">
              Needs a recent identity confirmation.
            </p>
          </template>
          <div class="flex flex-wrap gap-2">
            <UiButton
              size="small"
              class="rounded-full"
              :disabled="busy"
              data-opens="confirmation"
              @click="emit('confirmIdentity')"
            >
              Confirm identity
            </UiButton>
            <UiButton
              size="small"
              class="rounded-full"
              :disabled="busy || !sessions.some(session => !session.current)"
              @click="update('sessions/revoke-others')"
            >
              Sign out other devices
            </UiButton>
          </div>
          <UiAlert v-if="failedRequest === 'sessions/revoke-others'" class="my-0! basis-full">
            {{ devicesError }}
          </UiAlert>
        </SettingsRow>
      </SettingsSection>
      <SettingsSection
        title="Access history"
        help="Account and installation access changes from the last 90 days."
      >
        <ul class="text-[13px]">
          <li v-for="event in historyShown" :key="event.id" class="flex flex-wrap justify-between gap-x-4 gap-y-1 border-t border-line py-3 first:border-t-0">
            <span>{{ event.action.replaceAll('.', ' · ') }}</span>
            <time :datetime="event.createdAt" class="text-muted">{{ date(event.createdAt) }}</time>
          </li>
        </ul>
        <div v-if="audit.length > recent" class="border-t border-line py-2.5">
          <UiButton size="small" class="-ml-2 rounded-full border-transparent" @click="wholeHistory = !wholeHistory">
            {{ wholeHistory ? 'Show recent changes only' : `Show all ${audit.length} changes` }}
          </UiButton>
        </div>
        <p v-if="historyFailed || !audit.length" class="py-4 text-[13px] text-muted">
          {{ historyFailed ? audit.length ? 'Newer access changes could not be read.' : 'Your access history could not be read.' : loaded ? 'No recent access changes.' : 'Loading recent access changes…' }}
        </p>
      </SettingsSection>
    </template>
    <SettingsSection v-if="part !== 'devices'" title="Delete account" danger>
      <SettingsRow
        v-if="!confirmDelete"
        detail="Your account, its sessions and its sign-in methods are removed. Your installations stay on their machines."
      >
        <template #label />
        <UiButton
          size="small"
          variant="danger-outline"
          class="rounded-full"
          :disabled="busy"
          @click="confirmDelete = true"
        >
          Delete account
        </UiButton>
      </SettingsRow>
      <form v-else class="grid min-w-0 grid-cols-1 gap-3 py-5 text-sm" @submit.prevent="deleteAccount">
        <p>Your installations become unclaimed. Their data stays on their machines; all members lose access.</p>
        <p class="text-muted">
          Your sessions and sign-in methods are removed. Running agent work continues. You can claim the installations again from their machines.
        </p>
        <label>Account email to confirm deletion<input
          v-model="confirmation"
          type="email"
          autocomplete="off"
          required
          :disabled="busy"
        ></label>
        <p class="text-[13px] wrap-anywhere text-muted">
          Enter {{ email }} to confirm.
        </p>
        <p v-if="identityConfirmed" role="status">
          Identity confirmed for five minutes.
        </p>
        <template v-else>
          <p>Confirm your identity with an email code or passkey to continue.</p>
          <div class="flex flex-wrap gap-2">
            <UiButton
              v-if="passkeys"
              size="small"
              class="rounded-full"
              :disabled="busy"
              @click="confirmIdentity('passkey')"
            >
              Confirm with a passkey
            </UiButton>
            <UiButton
              size="small"
              class="rounded-full"
              :disabled="busy"
              @click="confirmIdentity('send-code')"
            >
              {{ challenge ? 'Request another confirmation code' : 'Send confirmation code' }}
            </UiButton>
          </div>
          <template v-if="challenge">
            <label>Confirmation code<input
              v-model="code"
              autocomplete="one-time-code"
              inputmode="numeric"
              :disabled="busy"
            ></label>
            <UiButton
              size="small"
              class="justify-self-start rounded-full"
              :disabled="busy || !code.trim()"
              @click="confirmIdentity('email')"
            >
              Verify confirmation code
            </UiButton>
          </template>
        </template>
        <UiAlert v-if="error" class="my-0!">
          {{ error }}
        </UiAlert>
        <div class="flex flex-wrap gap-2">
          <UiButton
            size="small"
            class="rounded-full"
            :disabled="busy"
            @click="resetDeletion"
          >
            Cancel deletion
          </UiButton>
          <UiButton
            type="submit"
            size="small"
            variant="danger"
            class="rounded-full"
            :disabled="busy || !identityConfirmed || confirmation.trim() !== email"
          >
            Confirm account deletion
          </UiButton>
        </div>
      </form>
    </SettingsSection>
    <UiButton
      v-if="!embedded"
      class="rounded-full"
      :disabled="busy"
      @click="emit('close')"
    >
      Back to installations
    </UiButton>
  </div>
</template>
