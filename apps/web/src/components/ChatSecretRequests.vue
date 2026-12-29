<script setup lang="ts">
import type {
  CheckedReference,
  ConsentSource,
  ReferenceCatalog,
  SecretRequest,
} from '../secret-references'
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { ApiError } from '../api'
import { references, requests } from '../secret-references'
import Modal from './Modal.vue'
import SecretReferencePicker from './SecretReferencePicker.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ chatId: string, agent: string, active: boolean }>()
const pending = ref<SecretRequest[]>([])
const agentId = ref('')
const error = ref('')
const busy = ref(false)
const reviewing = ref<SecretRequest>()
const catalog = ref<ReferenceCatalog>()
const profileId = ref('')
const field = ref<CheckedReference>()
const profile = computed(() => catalog.value?.profiles.find(entry => entry.profileId === profileId.value))
const source = computed<ConsentSource | undefined>(() => {
  if (!field.value)
    return
  if (profile.value)
    return { profileId: profile.value.profileId, revision: profile.value.revision, verification: field.value.verification }
  return field.value
})
watch(profileId, () => field.value = undefined, { flush: 'sync' })

let clock: ReturnType<typeof setTimeout> | undefined
let listing: AbortController | undefined
let reading: AbortController | undefined
const lifetime = new AbortController()

function close() {
  reading?.abort()
  reviewing.value = undefined
  catalog.value = undefined
  field.value = undefined
  profileId.value = ''
  error.value = ''
}

async function refresh() {
  clearTimeout(clock)
  listing?.abort()
  if (document.hidden || lifetime.signal.aborted)
    return
  const controller = new AbortController()
  listing = controller
  let retry = false
  try {
    const result = await requests<{ requests: SecretRequest[], agentId: string }>(props.chatId, { action: 'list' }, controller.signal)
    if (controller.signal.aborted)
      return
    const next = result.requests.filter(item => item.status === 'pending' || item.status === 'approved')
    const current = reviewing.value
    if (current && (result.agentId !== agentId.value || !next.some(item =>
      item.requestId === current.requestId && item.status === 'pending'
      && item.origin === current.origin && item.selector === current.selector && item.expiresAt === current.expiresAt))) {
      close()
    }

    agentId.value = result.agentId
    pending.value = next
  }
  catch (failure) {
    if (controller.signal.aborted)
      return
    if (failure instanceof ApiError && [401, 403, 404].includes(failure.status)) {
      pending.value = []
      close()
      return
    }

    // A disconnected list says nothing about pending requests between turns.
    retry = true
  }

  if (!controller.signal.aborted && (retry || props.active || pending.value.length))
    clock = setTimeout(refresh, 5000)
}

watch(() => props.active, refresh, { immediate: true })
document.addEventListener('visibilitychange', refresh)
onBeforeUnmount(() => {
  document.removeEventListener('visibilitychange', refresh)
  clearTimeout(clock)
  listing?.abort()
  reading?.abort()
  lifetime.abort()
})

async function review(item: SecretRequest) {
  close()
  reviewing.value = item
  const controller = new AbortController()
  reading = controller
  try {
    const result = await references<ReferenceCatalog>(agentId.value, { action: 'list' }, controller.signal)
    if (!controller.signal.aborted)
      catalog.value = result
  }
  catch {
    if (!controller.signal.aborted)
      error.value = 'Could not load references. Check the saved grants and try again.'
  }
}

async function decide(item: SecretRequest, action: 'approve' | 'deny' | 'revoke') {
  if (busy.value)
    return
  error.value = ''
  busy.value = true
  const requestId = item.requestId
  try {
    if (action === 'approve') {
      if (!source.value || reviewing.value !== item)
        return
      await requests(props.chatId, { action, requestId, ...source.value }, lifetime.signal)
    }
    else {
      await requests(props.chatId, { action, requestId }, lifetime.signal)
    }

    analytics.track('secret_request_decided', { action })
    close()
    pending.value = pending.value.flatMap(entry =>
      entry.requestId !== requestId ? [entry] : action === 'approve' ? [{ ...entry, status: 'approved' as const }] : [])
  }
  catch {
    error.value = 'Could not confirm this decision. Check the request and retry if it is still available.'
  }
  finally {
    busy.value = false
    void refresh()
  }
}
</script>

<template>
  <section v-if="pending.length" aria-label="Private requests" class="mb-2 grid max-h-[28dvh] gap-2 overflow-auto rounded-card border border-line bg-surface p-3 text-sm">
    <article v-for="item in pending" :key="item.requestId" class="flex min-w-0 flex-wrap items-center gap-2">
      <div class="min-w-0 grow">
        <strong>{{ item.status === 'approved' ? 'One browser fill approved' : 'Private 1Password request' }}</strong>
        <p class="text-xs wrap-anywhere">
          {{ agent }} · <bdi>{{ item.origin }}</bdi> · {{ new Date(item.expiresAt).toLocaleTimeString() }}
        </p>
        <code dir="ltr" class="block text-xs wrap-anywhere">{{ item.selector }}</code>
      </div>
      <template v-if="item.status === 'pending'">
        <UiButton size="small" :disabled="busy" @click="decide(item, 'deny')">
          Deny
        </UiButton>
        <UiButton size="small" :disabled="busy" @click="review(item)">
          Review fill
        </UiButton>
      </template>
      <UiButton
        v-else
        size="small"
        :disabled="busy"
        @click="decide(item, 'revoke')"
      >
        Revoke fill
      </UiButton>
    </article>
    <UiAlert v-if="!reviewing && error">
      {{ error }}
    </UiAlert>
  </section>
  <Modal v-if="reviewing" title="Private 1Password request" @close="close">
    <div class="grid min-w-0 gap-4 p-5 text-sm">
      <p class="wrap-anywhere">
        {{ agent }} requests one browser fill before {{ new Date(reviewing.expiresAt).toLocaleString() }}.
      </p>
      <div class="grid min-w-0 gap-1 rounded-xl bg-soft p-3 wrap-anywhere">
        <strong><bdi>{{ reviewing.origin }}</bdi></strong>
        <code dir="ltr">{{ reviewing.selector }}</code>
      </div>
      <p>Only approve a website and field you trust. The site receives the value. Cairn keeps it out of chat. The agent retains its existing 1Password access.</p>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <template v-if="catalog">
        <label v-if="catalog.profiles.length">Saved reference
          <select v-model="profileId">
            <option value="">Choose directly from 1Password</option>
            <option v-for="entry in catalog.profiles" :key="entry.profileId" :value="entry.profileId">{{ entry.name }}</option>
          </select>
        </label>
        <SecretReferencePicker
          :key="profileId"
          v-model="field"
          :initial="profile"
          :fixed="!!profile"
          :agent-id="agentId"
          :accounts="catalog.accounts"
        />
      </template>
      <UiButton v-else-if="error" @click="review(reviewing)">
        Retry
      </UiButton>
      <p v-else role="status">
        Loading references…
      </p>
      <div class="flex flex-wrap gap-2">
        <UiButton :disabled="busy" @click="decide(reviewing, 'deny')">
          Deny
        </UiButton>
        <UiButton variant="primary" :disabled="!source || busy" @click="decide(reviewing, 'approve')">
          Approve one fill
        </UiButton>
      </div>
    </div>
  </Modal>
</template>
