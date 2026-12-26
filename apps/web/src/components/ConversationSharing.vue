<script setup lang="ts">
import type { ChatShare } from '../../../../packages/contracts/generated/typescript/ChatShare'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  ref,
} from 'vue'
import { getChatShare } from '../../../../packages/contracts/generated/getChatShare'
import { revokeChatShare } from '../../../../packages/contracts/generated/revokeChatShare'
import { setChatShare } from '../../../../packages/contracts/generated/setChatShare'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import { Copy } from '../icons'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiSegments from './UiSegments.vue'

const props = defineProps<{ chatId: string }>()
const emit = defineEmits<{ close: [] }>()
const share = ref<ChatShare>()
const durations = [
  { value: '1', label: '1 hour' },
  { value: '24', label: '1 day' },
  { value: '168', label: '7 days' },
  { value: '720', label: '30 days' },
  { value: 'other', label: 'Other' },
]
const duration = ref('24')
const other = ref<number | string>(48)
const hours = computed(() => Number(duration.value === 'other' ? other.value || Number.NaN : duration.value))
const valid = computed(() => Number.isInteger(hours.value) && hours.value >= 1 && hours.value <= 720)
const create = ref<InstanceType<typeof UiButton>>()
const busy = ref(true)
const told = ref('')
const error = ref('')
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())

function request<T>(path: string, options: RequestInit) {
  return api<T>(path, { ...options, signal: controller.signal })
}

async function update(action: 'get' | 'set' | 'revoke') {
  if (action !== 'get' && (busy.value || (action === 'set' && !valid.value)))
    return
  busy.value = true
  error.value = ''
  told.value = ''
  try {
    const input = { chatId: props.chatId }
    const chosen = hours.value
    share.value = action === 'get'
      ? await getChatShare(request, input)
      : action === 'revoke'
        ? await revokeChatShare(request, input)
        : await setChatShare(request, { ...input, expiresInHours: chosen })
    if (action === 'set') {
      told.value = 'The link is ready.'
      analytics.track('conversation_share_link_created', { expires_hours: chosen })
    }
    else if (action === 'revoke') {
      told.value = 'The link no longer works.'
      analytics.track('conversation_share_link_revoked')
      // The button that revoked it is gone.
      await nextTick()
      create.value?.$el.focus()
    }
  }
  catch (cause) {
    if (!controller.signal.aborted)
      error.value = (cause as Error).message
  }
  finally { busy.value = false }
}

async function copy() {
  try {
    await navigator.clipboard.writeText(share.value!.publicUrl!)
    error.value = ''
    notify('Conversation link copied.')
  }
  catch { error.value = 'Could not copy the link. Select it and copy it yourself.' }
}

const expires = (at: number) => new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })

void update('get')
</script>

<template>
  <Modal title="Share conversation" @close="emit('close')">
    <div class="grid gap-5 px-6.5 py-6 phone:p-5">
      <p class="m-0! text-sm leading-relaxed text-muted">
        Anyone with the link can read this conversation and its published files, <strong class="font-semibold text-ink">future ones included</strong>, without signing in. Search engines are asked not to list it.
      </p>

      <div v-if="share?.publicUrl" class="grid gap-3 rounded-xl border border-line bg-inset p-3.5">
        <div class="flex min-w-0 items-center gap-2 phone:flex-wrap">
          <input
            :value="share.publicUrl"
            aria-label="Conversation public link"
            readonly
            class="min-w-0 flex-1 text-sm phone:basis-full"
            @focus="($event.target as HTMLInputElement).select()"
          >
          <UiButton variant="primary" class="phone:w-full" @click="copy">
            <Icon :name="Copy" :size="16" />Copy link
          </UiButton>
        </div>
        <div class="flex flex-wrap items-center justify-between gap-2">
          <p class="m-0! text-xs text-muted">
            Works until {{ expires(share.expiresAt!) }}
          </p>
          <UiButton
            variant="danger-outline"
            size="small"
            :aria-disabled="busy || undefined"
            @click="update('revoke')"
          >
            Revoke link
          </UiButton>
        </div>
      </div>

      <div class="grid gap-2">
        <p class="m-0! text-sm font-semibold">
          {{ share?.publicUrl ? 'New link, expiring after' : 'Expires after' }}
        </p>
        <UiSegments
          v-model="duration"
          label="Expires after"
          :options="durations"
          stretch
          class="rounded-lg border border-line bg-inset p-0.5 phone:[&>button]:px-1 [&>.selected]:bg-surface [&>.selected]:shadow-sm"
        />
        <label v-if="duration === 'other'" class="mt-1 flex-row! items-center gap-3 text-sm">
          <input
            v-model.number="other"
            type="number"
            min="1"
            max="720"
            step="1"
            class="w-28!"
            :aria-invalid="!valid || undefined"
          >
          hours, from 1 to 720
        </label>
      </div>

      <UiAlert v-if="error" class="my-0">
        {{ error }}
      </UiAlert>
      <div class="flex flex-wrap items-center justify-end gap-3">
        <p v-if="share?.publicUrl" class="m-0! min-w-0 flex-1 basis-48 text-xs text-muted">
          The current link stops working. Copies already downloaded remain.
        </p>
        <UiButton v-if="error && !share" @click="update('get')">
          Retry
        </UiButton>
        <UiButton
          v-else
          ref="create"
          :variant="share?.publicUrl ? 'default' : 'primary'"
          :disabled="!share"
          :aria-disabled="busy || !valid || undefined"
          @click="update('set')"
        >
          {{ share?.publicUrl ? 'Replace link' : 'Create link' }}
        </UiButton>
      </div>
      <div role="status" class="sr-only">
        {{ told }}
      </div>
    </div>
  </Modal>
</template>
