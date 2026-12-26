<script setup lang="ts">
import type { AccountSignInMethod } from '../../../../packages/contracts/generated/typescript/AccountSignInMethod'
import {
  computed,
  onMounted,
  onScopeDispose,
  ref,
  watch,
} from 'vue'
import { listAccountMethods } from '../../../../packages/contracts/generated/list-account-methods'
import { Fingerprint, Mail } from '../icons'
import { useSwappedFocus } from '../navigation-focus'
import AccountSecurity from './AccountSecurity.vue'
import Icon from './Icon.vue'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import SocialBrandIcon from './SocialBrandIcon.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

const props = defineProps<{
  email: string
  options: { google: boolean, github: boolean, passkeys: boolean }
  request: (route: string, body?: unknown) => Promise<any>
  embedded?: boolean
  busy?: boolean
  externalError?: string
}>()
const emit = defineEmits<{
  close: []
  oauth: [provider: 'google' | 'github']
  sessionUpdated: [session: any]
  signedOut: []
  busy: [value: boolean]
  clearError: []
}>()
const accountRequest = props.request
const methods = ref<AccountSignInMethod[]>([])
const passkeyName = ref('My passkey')
const challenge = ref('')
const code = ref('')
const localBusy = ref(false)
const busy = computed(() => localBusy.value || props.busy)
const error = ref('')
const confirmingIdentity = ref(false)
const root = ref<HTMLElement>()
useSwappedFocus(() => confirmingIdentity.value, root)
const methodNames: Record<string, string> = {
  email: 'Email',
  google: 'Google',
  github: 'GitHub',
  passkey: 'Passkey',
}
const oauth = (provider: 'google' | 'github') => emit('oauth', provider)

watch(localBusy, value => emit('busy', value), { flush: 'sync' })
onScopeDispose(() => emit('busy', false))

onMounted(async () => {
  localBusy.value = true
  try {
    methods.value = await loadMethods()
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to load sign-in methods.'
  }
  finally {
    localBusy.value = false
  }
})

async function loadMethods(): Promise<AccountSignInMethod[]> {
  const result = await listAccountMethods(accountRequest)
  return result.methods
}

async function removeMethod(id: string) {
  localBusy.value = true
  error.value = ''
  emit('clearError')
  try {
    await accountRequest('methods/remove', { id })
    methods.value = await loadMethods()
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to remove sign-in method.'
  }
  finally {
    localBusy.value = false
  }
}

async function registerPasskey() {
  localBusy.value = true
  error.value = ''
  emit('clearError')
  try {
    if (!window.PublicKeyCredential?.parseCreationOptionsFromJSON || !PublicKeyCredential.parseRequestOptionsFromJSON)
      throw new Error('Passkeys are unavailable in this browser. Use another sign-in method.')
    const start = await accountRequest('passkeys/register/start', {})
    const credential = await navigator.credentials.create({ publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(start.options.publicKey) })
    if (!(credential instanceof PublicKeyCredential))
      throw new Error('Passkey operation cancelled. Please try again.')
    await accountRequest('passkeys/register/finish', {
      challenge: start.challenge,
      credential: credential.toJSON(),
      label: passkeyName.value,
    })
    methods.value = await loadMethods()
    passkeyName.value = 'My passkey'
  }
  catch (cause) {
    error.value = cause instanceof DOMException
      ? 'Passkey operation cancelled or unavailable. You can use another sign-in method.'
      : cause instanceof Error ? cause.message : 'Unable to use this passkey.'
  }
  finally {
    localBusy.value = false
  }
}

async function enableEmail() {
  localBusy.value = true
  error.value = ''
  emit('clearError')
  try {
    if (challenge.value) {
      emit('sessionUpdated', await accountRequest('verify', { challenge: challenge.value, code: code.value }))
      challenge.value = ''
      code.value = ''
      methods.value = await loadMethods()
    }
    else {
      const start = await accountRequest('email-code', { email: props.email })
      challenge.value = start.challenge
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to enable email sign-in.'
  }
  finally {
    localBusy.value = false
  }
}
</script>

<template>
  <component
    :is="embedded ? 'div' : 'section'"
    :id="embedded ? 'sign-in' : undefined"
    ref="root"
    class="min-w-0 scroll-mt-7"
    :aria-label="embedded ? undefined : 'Sign-in methods'"
    :aria-busy="busy"
  >
    <div v-if="confirmingIdentity" class="settings-card" :class="{ 'rounded-[20px] border border-line bg-surface p-5 phone:p-4': embedded }">
      <AccountSecurity
        :email="email"
        :passkeys="options.passkeys"
        :embedded="embedded"
        confirmation-only
        confirmation-title="Confirm identity before changing sign-in methods"
        return-label="Back to sign-in methods"
        @close="confirmingIdentity = false"
        @confirmed="confirmingIdentity = false; error = ''; emit('clearError')"
        @signed-out="emit('signedOut')"
      />
    </div>
    <template v-else>
      <SettingsSection
        title="Sign-in methods"
        description="Keep at least one sign-in method."
        :level="embedded ? 'h2' : 'h1'"
      >
        <template v-if="error || externalError" #action>
          <UiAlert class="my-0! w-full">
            {{ error || externalError }}
          </UiAlert>
        </template>
        <ul>
          <SettingsRow
            v-for="method in methods"
            :key="method.id"
            tag="li"
            :label="method.kind === 'passkey' ? method.label : methodNames[method.kind]"
            :detail="method.kind === 'passkey' ? methodNames.passkey : method.label"
          >
            <template #mark>
              <span class="grid size-9.5 shrink-0 place-items-center rounded-xl bg-variant text-ink" aria-hidden="true">
                <SocialBrandIcon v-if="method.kind === 'google' || method.kind === 'github'" :provider="method.kind" />
                <Icon v-else :name="method.kind === 'passkey' ? Fingerprint : Mail" :size="18" />
              </span>
            </template>
            <UiButton
              size="small"
              class="rounded-full"
              :disabled="busy || methods.length === 1"
              :aria-label="`Remove ${method.kind === 'passkey' ? method.label : `${methodNames[method.kind]} ${method.label}`}`"
              @click="removeMethod(method.id)"
            >
              Remove
            </UiButton>
          </SettingsRow>
        </ul>
        <p v-if="!methods.length" role="status" class="py-4 text-[13px] text-muted">
          {{ busy ? 'Loading your sign-in methods…' : 'Your sign-in methods could not be read.' }}
        </p>
        <div class="border-t border-line py-4">
          <div v-if="methods.length && (options.google || options.github || !methods.some(method => method.kind === 'email'))" class="mb-4 flex flex-wrap items-end gap-2 empty:hidden">
            <UiButton
              v-if="options.google && !methods.some(method => method.kind === 'google')"
              size="small"
              class="rounded-full"
              :disabled="busy"
              @click="oauth('google')"
            >
              <SocialBrandIcon provider="google" />Add Google
            </UiButton>
            <UiButton
              v-if="options.github && !methods.some(method => method.kind === 'github')"
              size="small"
              class="rounded-full"
              :disabled="busy"
              @click="oauth('github')"
            >
              <SocialBrandIcon provider="github" />Add GitHub
            </UiButton>
            <form v-if="!methods.some(method => method.kind === 'email')" class="flex min-w-0 flex-wrap items-end gap-2" @submit.prevent="enableEmail">
              <label v-if="challenge">Email code<input
                v-model="code"
                autocomplete="one-time-code"
                inputmode="numeric"
                required
                maxlength="8"
                :disabled="busy"
              ></label>
              <UiButton
                type="submit"
                size="small"
                class="rounded-full"
                :disabled="busy"
              >
                {{ challenge ? 'Confirm email code' : 'Enable email sign-in' }}
              </UiButton>
            </form>
          </div>
          <form v-if="options.passkeys" class="mb-4 flex min-w-0 flex-wrap items-end gap-2" @submit.prevent="registerPasskey()">
            <label class="flex-1 basis-48">Passkey name<input
              v-model="passkeyName"
              required
              maxlength="80"
              :disabled="busy"
            ></label>
            <UiButton type="submit" class="rounded-full" :disabled="busy">
              <Icon :name="Fingerprint" :size="16" />Add passkey
            </UiButton>
          </form>
          <div class="flex flex-wrap items-center gap-x-4 gap-y-2.5">
            <div class="flex min-w-0 flex-1 basis-56 items-center gap-1">
              <p class="text-[13px] leading-relaxed text-muted">
                Needs a recent identity confirmation.
              </p>
              <UiHelp about="adding or removing a sign-in method" text="Adding or removing a sign-in method requires an email code or existing passkey confirmed in the last five minutes." />
            </div>
            <UiButton
              size="small"
              class="rounded-full"
              :disabled="busy"
              @click="confirmingIdentity = true"
            >
              Confirm identity
            </UiButton>
          </div>
        </div>
      </SettingsSection>
      <UiButton
        v-if="!embedded"
        class="mt-6 w-full rounded-full"
        :disabled="busy"
        @click="emit('close')"
      >
        Back to installations
      </UiButton>
    </template>
  </component>
</template>
