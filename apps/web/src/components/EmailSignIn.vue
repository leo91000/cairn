<script setup lang="ts">
import type { AccountSession } from '../beacon-session'
import { onScopeDispose, ref } from 'vue'
import { analytics } from '../analytics'
import { Mail, Pencil } from '../icons'
import Icon from './Icon.vue'
import OtpCodeInput from './OtpCodeInput.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

/** Signs in with a code sent by email. The slot holds the other ways to sign in, offered first. */
const props = defineProps<{ request: (route: string, body?: unknown) => Promise<any> }>()
const emit = defineEmits<{ signedIn: [session: AccountSession] }>()
const email = defineModel<string>('email', { required: true })
const busy = defineModel<boolean>('busy', { required: true })
const error = defineModel<string>('error', { required: true })
const code = ref('')
const challenge = ref('')
const resendCooldown = ref(0)
let resendTimer: ReturnType<typeof setTimeout> | undefined
let resendAvailableAt = 0

function stopResendTimer() {
  clearTimeout(resendTimer)
  resendTimer = undefined
  resendAvailableAt = 0
  resendCooldown.value = 0
}

function tickResendCooldown() {
  const remaining = resendAvailableAt - Date.now()
  if (remaining <= 0) {
    stopResendTimer()
    return
  }

  resendCooldown.value = Math.ceil(remaining / 1000)
  resendTimer = setTimeout(tickResendCooldown, Math.min(remaining, 1000))
}

function startResendCooldown() {
  stopResendTimer()
  resendAvailableAt = Date.now() + 30_000
  tickResendCooldown()
}

onScopeDispose(stopResendTimer)

async function submit() {
  if (busy.value || (challenge.value && !/^\d{8}$/.test(code.value)))
    return

  busy.value = true
  error.value = ''
  try {
    if (challenge.value) {
      emit('signedIn', await props.request('verify', { challenge: challenge.value, code: code.value }))
      code.value = ''
      challenge.value = ''
      stopResendTimer()
    }
    else {
      analytics.track('sign_in_started', { method: 'email' })
      const value = await props.request('email-code', { email: email.value })
      challenge.value = value.challenge
      startResendCooldown()
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to reach Cairn. Please try again.'
  }
  finally {
    busy.value = false
  }
}

async function resendCode() {
  if (busy.value || resendCooldown.value > 0 || !email.value)
    return
  busy.value = true
  error.value = ''
  try {
    const value = await props.request('email-code', { email: email.value })
    challenge.value = value.challenge
    startResendCooldown()
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to reach Cairn. Please try again.'
  }
  finally {
    busy.value = false
  }
}

function changeEmail() {
  challenge.value = ''
  code.value = ''
  error.value = ''
  stopResendTimer()
}
</script>

<template>
  <template v-if="!challenge">
    <h1 class="font-heading text-[23px] font-bold tracking-tight mb-1.5">
      Sign in to Cairn
    </h1>
    <p class="text-sm text-muted mb-6">
      Create your Cairn account or sign in to reach your installations and agents.
    </p>

    <slot />

    <form class="grid gap-4" @submit.prevent="submit">
      <label>
        Email address
        <input
          v-model="email"
          type="email"
          autocomplete="email"
          placeholder="you@example.com"
          required
          maxlength="254"
          :disabled="busy"
        >
      </label>
      <UiAlert v-if="error" class="my-0!">
        {{ error }}
      </UiAlert>
      <UiButton
        type="submit"
        variant="primary"
        class="h-11 w-full rounded-[11px]"
        :disabled="busy"
      >
        {{ busy ? 'Please wait…' : 'Send code' }}
      </UiButton>
    </form>
  </template>
  <template v-else>
    <span class="mb-4 grid size-10.5 place-items-center rounded-xl bg-soft text-accent" aria-hidden="true">
      <Icon :name="Mail" :size="18" />
    </span>
    <h1 class="font-heading text-[23px] font-bold tracking-tight mb-1.5">
      Check your email
    </h1>
    <p class="text-sm text-muted mb-3">
      Enter the 8-digit code sent to:
    </p>
    <button
      type="button"
      class="mb-5 inline-flex max-w-full items-center gap-2 rounded-full border border-line bg-inset px-3 py-1.5 text-xs font-medium text-ink transition-colors hover:bg-hover disabled:opacity-50"
      :aria-label="`Change email address (${email})`"
      :disabled="busy"
      @click="changeEmail"
    >
      <span class="truncate">{{ email }}</span>
      <Icon :name="Pencil" :size="12" class="shrink-0 text-muted" />
    </button>

    <form class="grid gap-4" @submit.prevent="submit">
      <OtpCodeInput
        v-model="code"
        label="Email code"
        :length="8"
        :disabled="busy"
      />
      <p class="-mt-2 text-xs text-subtle">
        Codes are valid for up to 10 minutes after sending. Cairn sends a new code after the previous one expires.
      </p>
      <UiAlert v-if="error" class="my-0!">
        {{ error }}
      </UiAlert>
      <UiButton
        type="submit"
        variant="primary"
        class="h-11 w-full rounded-[11px]"
        :disabled="busy || !/^\d{8}$/.test(code)"
      >
        {{ busy ? 'Please wait…' : 'Sign in' }}
      </UiButton>
    </form>

    <div class="mt-4 flex flex-wrap items-center justify-between gap-2 text-xs text-muted">
      <button
        type="button"
        class="font-medium transition-colors enabled:text-ink enabled:hover:text-accent disabled:opacity-60"
        :disabled="busy || resendCooldown > 0"
        @click="resendCode"
      >
        {{ resendCooldown > 0 ? `Try again in ${resendCooldown}s` : 'Request a code' }}
      </button>
      <button
        type="button"
        class="font-semibold text-accent hover:underline"
        :disabled="busy"
        @click="changeEmail"
      >
        Use another email
      </button>
    </div>
  </template>
</template>
