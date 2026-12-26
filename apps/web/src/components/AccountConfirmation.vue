<script setup lang="ts">
import {
  nextTick,
  onMounted,
  ref,
  watch,
} from 'vue'
import {
  accountApi,
  accountSessionEnded,
  redirect,
  state,
} from '../api'
import { accountSettingsUrl, installationHost } from '../beacon-location'
import { restoreUnclaimedFocus } from '../navigation-focus'
import AccountSecurity from './AccountSecurity.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ title: string, returnLabel: string }>()
const emit = defineEmits<{ close: [], confirmed: [] }>()
const account = ref<{ email: string }>()
const passkeys = ref(false)
const error = ref('')
const root = ref<HTMLElement>()

// What opened it is gone, and its own title changes once the account is known: the keyboard follows it.
async function followTitle() {
  await nextTick()
  // Safari leaves the focus on a control just hidden until it draws the page again.
  const held = document.activeElement
  if (held instanceof HTMLElement && held !== document.body && !held.getClientRects().length)
    held.blur()
  restoreUnclaimedFocus(document, root.value?.querySelector<HTMLElement>('[data-confirmation-title]'))
}

watch([account, error], followTitle)

async function load() {
  if (installationHost) {
    redirect(accountSettingsUrl(installationHost, true, state.accountId, state.installationId))
    return
  }

  error.value = ''
  try {
    const [session, options] = await Promise.all([accountApi('/session'), accountApi('/options')])
    if (!session.authenticated) {
      accountSessionEnded()
      return
    }

    account.value = session.account
    passkeys.value = options.passkeys
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to load account confirmation.'
  }
}

onMounted(() => {
  void followTitle()
  void load()
})
</script>

<template>
  <div ref="root" class="min-w-0">
    <AccountSecurity
      v-if="account"
      :email="account.email"
      :passkeys="passkeys"
      embedded
      confirmation-only
      :confirmation-title="props.title"
      :return-label="props.returnLabel"
      @close="emit('close')"
      @confirmed="emit('confirmed')"
      @signed-out="accountSessionEnded"
    />
    <div v-else class="grid min-w-0 grid-cols-1 gap-3">
      <h2 class="text-[21px]! leading-tight! font-bold! outline-none" tabindex="-1" data-confirmation-title>
        Confirm identity
      </h2>
      <UiAlert v-if="error" class="my-0!">
        {{ error }}
      </UiAlert>
      <p v-else role="status" class="text-[13px] text-muted">
        Loading account confirmation…
      </p>
      <UiButton v-if="error" class="rounded-full" @click="load">
        Try again
      </UiButton>
      <UiButton class="rounded-full border-transparent" @click="emit('close')">
        {{ props.returnLabel }}
      </UiButton>
    </div>
  </div>
</template>
