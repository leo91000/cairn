<script setup lang="ts">
import type { LiveFrame, VisualSource } from '../visual-context'
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { apiOnce } from '../api'
import { liveSource } from '../visual-context'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

interface Session {
  id: string
  title: string
  kind: 'browser' | 'nodeBrowser' | 'android' | 'web'
  remaining: number
  ready: boolean
  shared: boolean
  controlled: boolean
}

const props = defineProps<{ chatId: string, canCapture: boolean }>()
const emit = defineEmits<{ close: [], capture: [source: VisualSource] }>()
const viewport = ref<Record<string, string>>({})
const lifetime = new AbortController()
onBeforeUnmount(() => lifetime.abort())
const sessions = ref<Session[]>([])
const disabled = ref(false)
const busy = ref(false)
const error = ref('')
const sharing = ref<Session>()
const sharedLink = ref('')
const names = {
  web: 'Web preview',
  android: 'Android emulator',
  browser: 'Private browser on Beacon',
  nodeBrowser: 'Test browser on the machine',
}

async function capture(session: Session) {
  if (busy.value || !props.canCapture || !session.ready || session.controlled)
    return
  busy.value = true
  error.value = ''
  const size = viewport.value[session.id]
  const event = size ? { action: 'viewport', size } : undefined
  try {
    const frame = await apiOnce<LiveFrame>(`/chats/${props.chatId}/live`, {
      method: 'POST',
      signal: lifetime.signal,
      body: JSON.stringify({
        action: event ? 'input' : 'frame',
        id: session.id,
        chatId: props.chatId,
        event,
      }),
    })
    if (!lifetime.signal.aborted && props.canCapture)
      emit('capture', liveSource(frame))
  }
  catch {
    error.value = 'Capture unavailable. Refresh and check whether someone has control.'
  }
  finally {
    busy.value = false
  }
}

async function run(action: 'list' | 'open' | 'stop' | 'share' | 'revoke', session?: Session) {
  if (busy.value)
    return
  busy.value = true
  error.value = ''
  sharing.value = undefined
  sharedLink.value = ''
  const tab = action === 'open' ? window.open('about:blank', '_blank') : null
  if (tab)
    tab.opener = null

  try {
    const call = (operation: string, id?: string) => apiOnce<{ sessions: Session[], disabled?: boolean, url?: string }>(
      `/chats/${props.chatId}/live`,
      { method: 'POST', body: JSON.stringify({ action: operation, id, chatId: props.chatId }) },
    )
    if (action !== 'list') {
      const result = await call(action, session?.id)
      if (action === 'open' || action === 'share') {
        const url = new URL(result.url ?? '')
        if (url.protocol !== 'https:' || !url.hostname.startsWith(`${session?.id}.`))
          throw new Error('Invalid Live address.')
        if (action === 'open') {
          if (tab)
            tab.location.replace(url.href)
          else
            window.location.assign(url.href)
          return
        }

        sharedLink.value = url.href
      }
    }

    const result = await call('list')
    sessions.value = result.sessions
    disabled.value = result.disabled ?? false
  }
  catch (cause) {
    tab?.close()
    error.value = cause instanceof Error ? cause.message : 'Live is unavailable.'
  }
  finally {
    busy.value = false
  }
}

onMounted(() => run('list'))
</script>

<template>
  <Modal title="Live sessions" sheet @close="$emit('close')">
    <div class="grid gap-4 px-6.5 py-6 text-sm phone:p-5">
      <p v-if="error" role="alert" class="text-danger">
        {{ error }}
      </p>
      <p v-if="disabled" class="text-muted">
        Live is unavailable on this Beacon. Contact the Beacon operator to enable it.
      </p>
      <p v-else-if="!sessions.length && !error" role="status" class="text-muted">
        {{ busy ? 'Checking sessions…' : 'Ask the agent to start a web preview, private browser, test browser on the machine or Android emulator.' }}
      </p>
      <section v-for="session in sessions" :key="session.id" class="grid gap-3 rounded-xl border border-line p-4">
        <div>
          <h3 class="break-words font-semibold">
            {{ session.title }}
          </h3>
          <p class="text-xs text-muted">
            {{ names[session.kind] }} · {{ session.ready ? session.controlled ? 'In control' : 'Ready' : 'Connecting…' }} · {{ Math.ceil(session.remaining / 60) }} min left
          </p>
        </div>
        <div class="flex flex-wrap gap-2">
          <UiButton
            variant="primary"
            size="small"
            :disabled="busy || !session.ready || session.controlled"
            @click="run('open', session)"
          >
            Open
          </UiButton>
          <UiButton
            v-if="session.kind === 'web'"
            size="small"
            :disabled="busy || !session.ready"
            @click="sharing = session"
          >
            Share
          </UiButton>
          <UiButton
            v-if="session.shared"
            size="small"
            :disabled="busy"
            @click="run('revoke', session)"
          >
            Revoke access
          </UiButton>
          <UiButton
            size="small"
            variant="danger-outline"
            :disabled="busy"
            @click="run('stop', session)"
          >
            Stop
          </UiButton>
        </div>
        <div v-if="session.kind !== 'web' && canCapture" class="flex flex-wrap items-center gap-2">
          <select
            v-if="session.kind !== 'android'"
            :value="viewport[session.id] || ''"
            aria-label="Browser viewport"
            class="rounded-lg border border-line p-2 text-sm"
            :disabled="busy || !session.ready || session.controlled"
            @change="viewport[session.id] = ($event.target as HTMLSelectElement).value"
          >
            <option value="">
              Current viewport
            </option>
            <option value="phone">
              Phone · 390 × 844
            </option>
            <option value="tablet">
              Tablet · 768 × 1024
            </option>
            <option value="desktop">
              Desktop · 1280 × 800
            </option>
          </select>
          <UiButton size="small" :disabled="busy || !session.ready || session.controlled" @click="capture(session)">
            {{ viewport[session.id] ? 'Resize and capture' : 'Capture for draft' }}
          </UiButton>
        </div>
        <div v-if="sharing?.id === session.id" class="grid gap-2">
          Anyone with the link can use this app once for up to five minutes, including making changes.
          <UiButton size="small" @click="run('share', session)">
            Create single-use link
          </UiButton>
        </div>
      </section>
      <label v-if="sharedLink" class="grid gap-1">
        Single-use link · expires in five minutes
        <input
          readonly
          :value="sharedLink"
          class="rounded-lg border border-line p-2"
          @focus="($event.target as HTMLInputElement).select()"
        >
      </label>
      <div v-if="sessions.length" class="flex items-start gap-1">
        <p class="text-xs text-muted">
          Access lasts five minutes. Closing a controlled session ends it. Sign in only in the private browser: machines can see the others.
        </p>
        <UiHelp class="-my-1" about="Live sessions" text="Access lasts up to five minutes. Reopen from here to reconnect. Closing a controlled session ends it. Use the private browser for sign-in. Machines can see test browsers, web previews and emulators." />
      </div>
      <UiButton size="small" :disabled="busy" @click="run('list')">
        Refresh
      </UiButton>
    </div>
  </Modal>
</template>
