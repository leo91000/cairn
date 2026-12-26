<script setup lang="ts">
import type { AccountSession } from '../beacon-session'
import {
  nextTick,
  onScopeDispose,
  ref,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import {
  ArrowLeft,
  ArrowUp,
  LoaderCircle,
  Pencil,
} from '../icons'
import { focusIsUnclaimed, useBusyFocus } from '../navigation-focus'
import CairnStones from './CairnStones.vue'
import Icon from './Icon.vue'
import OtpCodeInput from './OtpCodeInput.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

/** Signs in with a code sent by email. The slot holds the other ways to sign in, offered next. */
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

// After a refusal, what was used gets the keyboard back.
useBusyFocus(() => busy.value)
// Each step replaces the field that was just used: the next one takes over.
const emailField = ref<HTMLInputElement>()
let stepChanged = false
const codeField = ref<InstanceType<typeof OtpCodeInput>>()
watch([() => Boolean(challenge.value), busy], async ([coding, sending], [wasCoding]) => {
  if (coding !== wasCoding)
    stepChanged = true
  if (sending || !stepChanged)
    return

  stepChanged = false
  await nextTick()
  if (focusIsUnclaimed(document))
    (coding ? codeField.value : emailField.value)?.focus()
}, { flush: 'post' })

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
    // The button waits before the next code: this one is typed now.
    stepChanged = true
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
    <div class="mb-5 flex items-start gap-3">
      <span class="grid size-9.5 shrink-0 place-items-center rounded-xl border border-line bg-surface"><CairnStones class="w-6.5" /></span>
      <div class="min-w-0 pt-1.5">
        <div class="flex min-w-0 items-center gap-1">
          <h1 class="text-[17px]! leading-normal! font-semibold! tracking-normal!">
            Hello. What is your email address?
          </h1>
          <UiHelp about="signing in" text="New here or coming back, it is the same way in." />
        </div>
      </div>
    </div>

    <form @submit.prevent="submit">
      <div class="auth-field flex h-15 items-center gap-2 rounded-full border border-control bg-surface pr-2 pl-5 shadow-card">
        <input
          ref="emailField"
          v-model="email"
          class="min-w-0 flex-1 text-base! phone:text-[16px]!"
          type="email"
          aria-label="Email address"
          autocomplete="email"
          placeholder="you@example.com"
          required
          maxlength="254"
          :disabled="busy"
        >
        <button
          type="submit"
          class="grid size-11 shrink-0 place-items-center rounded-full bg-primary text-on-primary transition-colors focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent enabled:hover:bg-primary-hover disabled:opacity-50"
          :disabled="busy"
          aria-label="Send code"
          title="Send code"
        >
          <Icon :name="busy ? LoaderCircle : ArrowUp" :size="20" :class="{ 'animate-spin motion-reduce:animate-none': busy }" />
        </button>
      </div>
      <UiAlert v-if="error" class="mt-3! mb-0!">
        {{ error }}
      </UiAlert>
    </form>

    <slot />
  </template>
  <template v-else>
    <button
      type="button"
      class="mb-5 ml-auto flex max-w-full items-center gap-2 rounded-[20px] rounded-br-md bg-bubble px-4 py-2.5 text-sm text-on-bubble disabled:opacity-60 phone:min-h-11"
      :aria-label="`Change email address (${email})`"
      title="Change email address"
      :disabled="busy"
      @click="changeEmail"
    >
      <span class="truncate">{{ email }}</span>
      <Icon :name="Pencil" :size="13" class="shrink-0 opacity-70" />
    </button>
    <div class="mb-5 flex items-start gap-3">
      <span class="grid size-9.5 shrink-0 place-items-center rounded-xl border border-line bg-surface"><CairnStones class="w-6.5" /></span>
      <div class="min-w-0 pt-1.5">
        <h1 class="text-[17px]! leading-normal! font-semibold! tracking-normal!">
          Check your email
        </h1>
        <p class="text-sm leading-relaxed text-muted">
          I sent you an eight-digit code. Type it or paste it here.
        </p>
      </div>
    </div>

    <form class="grid min-w-0 grid-cols-1 gap-4" @submit.prevent="submit">
      <OtpCodeInput
        ref="codeField"
        v-model="code"
        label="Email code"
        :length="8"
        :disabled="busy"
      />
      <UiAlert v-if="error" class="my-0!">
        {{ error }}
      </UiAlert>
      <UiButton
        type="submit"
        variant="primary"
        class="h-12 w-full rounded-full"
        :disabled="busy || !/^\d{8}$/.test(code)"
      >
        {{ busy ? 'Please wait…' : 'Sign in' }}
      </UiButton>
    </form>

    <div class="mt-4 flex flex-wrap items-center justify-between gap-2">
      <UiButton
        size="small"
        class="-ml-2 rounded-full border-transparent"
        :disabled="busy"
        @click="changeEmail"
      >
        <Icon :name="ArrowLeft" :size="15" />Use another email
      </UiButton>
      <div class="flex items-center">
        <UiButton
          size="small"
          class="rounded-full border-transparent disabled:border-transparent! disabled:bg-transparent!"
          :disabled="busy || resendCooldown > 0"
          @click="resendCode"
        >
          {{ resendCooldown > 0 ? `Try again in ${resendCooldown}s` : 'Request a code' }}
        </UiButton>
        <UiHelp about="requesting a code" text="Codes are valid for up to 10 minutes after sending. Cairn sends a new code after the previous one expires." />
      </div>
    </div>
  </template>
</template>
