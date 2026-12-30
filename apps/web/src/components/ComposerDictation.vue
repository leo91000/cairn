<script setup lang="ts">
import type { Capture } from '../dictation'
import type { Destination, Session } from '../dictation-sessions'
import type { DraftTarget } from '../workspace-drafts'
import {
  computed,
  onBeforeUnmount,
  shallowReactive,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { apiOnce, state } from '../api'
import {
  correctFrench,
  encodeAudio,
  insertSpeech,
  listenLocally,
  localFrench,
  moveInsertion,
} from '../dictation'
import { clear, useDictations } from '../dictation-sessions'
import { guardChatInput } from '../guard-chat-input'
import { recordForNode } from '../record-dictation'
import { redactSecrets } from '../sensitive-text'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  target: string
  projectKey: string
  projectName?: string
  chatId?: string
  draft: string
  disabled: boolean
  covered: boolean
  suggestions: string[]
}>()
const emit = defineEmits<{ insert: [draft: string, caret: number] }>()

// Only the originating draft can show or insert its result. Switching conversations
// stops the microphone; the review stays here until explicitly inserted or discarded.
const sessions = useDictations()
const current = computed(() => sessions.get(props.target))
const remote = computed(() => !!props.chatId && state.installationRole === 'owner')
const active = computed(() => !!current.value)
const labels = {
  choose: 'French dictation',
  starting: 'Waiting for microphone…',
  listening: 'Listening in French…',
  processing: 'Transcribing…',
  confirm: 'Recording ready',
  review: 'Review French dictation',
  failed: 'Dictation failed',
}

function discard(session: Session) {
  clear(session)
  if (sessions.get(session.key) === session)
    sessions.delete(session.key)
}

function fail(session: Session, error: string) {
  if (session.controller.signal.aborted)
    return
  clear(session)
  session.error = error
  session.phase = 'failed'
  analytics.track('dictation_failed', { destination: session.node ? 'node' : 'local' })
}

function pause(session?: Session) {
  if (!session)
    return
  session.modal = false
  if (session.phase === 'choose' || session.phase === 'starting')
    discard(session)
  else if (session.phase === 'listening')
    session.stop?.()
}

watch(current, (session, previous) => {
  pause(previous)
  if (session && props.disabled)
    discard(session)
}, { immediate: true })
// A project selection can change without loading a different draft. Never
// reuse the previous project's vocabulary or pending review in that case.
watch([current, () => props.projectKey], ([session, projectKey]) => {
  if (session && session.projectKey !== projectKey)
    discard(session)
}, { immediate: true })
watch(() => props.covered, (covered) => {
  if (covered)
    pause(current.value)
})
watch(() => props.disabled, (disabled) => {
  if (disabled && current.value)
    discard(current.value)
})
watch([current, () => props.draft], ([session, draft]) => {
  if (session) {
    session.at = moveInsertion(session.draft, draft, session.at)
    session.draft = draft
  }
}, { immediate: true })

// A native modal makes Stop and Discard inaccessible. Cover both the shared
// Modal component (including private fill review) and standalone viewers.
watch(() => current.value?.phase, (phase, _, cleanup) => {
  if (phase !== 'starting' && phase !== 'listening')
    return
  const session = current.value
  const dialogs = new MutationObserver((changes) => {
    if (changes.some(({ target }) => target instanceof HTMLDialogElement && target.open))
      pause(session)
  })
  dialogs.observe(document, { subtree: true, attributeFilter: ['open'] })
  cleanup(() => dialogs.disconnect())
})

function visibilityChanged() {
  if (document.hidden)
    pause(current.value)
}

document.addEventListener('visibilitychange', visibilityChanged)
onBeforeUnmount(() => {
  document.removeEventListener('visibilitychange', visibilityChanged)
  pause(current.value)
})

function open(at: number, destination: DraftTarget) {
  if (!props.target || props.disabled || props.covered)
    return
  if (current.value) {
    current.value.modal = true
    return
  }

  let vocabulary = ''
  try {
    vocabulary = redactSecrets(localStorage.getItem(props.projectKey) ?? '')
  }
  catch {}

  const session = shallowReactive<Session>({
    key: props.target,
    destination,
    projectKey: props.projectKey,
    chatId: props.chatId,
    draft: props.draft,
    at,
    vocabulary,
    phase: 'choose',
    modal: true,
    error: '',
    original: '',
    text: '',
    controller: new AbortController(),
  })
  sessions.set(session.key, session)
  void localFrench().then(engine => session.local = !!engine).catch(() => session.local = false)
  if (remote.value) {
    void apiOnce<{ nodes: Destination[] }>(`/chats/${session.chatId}/dictation`, {
      method: 'POST',
      signal: session.controller.signal,
      body: JSON.stringify({ chatId: session.chatId, action: 'status' }),
    }).then(result => session.nodes = result.nodes).catch(() => session.nodes = [])
  }
}

function validateVocabulary(session: Session) {
  if (current.value !== session || session.projectKey !== props.projectKey || props.disabled)
    return false
  session.savedVocabulary = undefined
  try {
    correctFrench('', session.vocabulary)
  }
  catch (error) {
    session.error = (error as Error).message
    return false
  }

  session.error = ''
  return true
}

function saveVocabulary(session: Session) {
  if (!validateVocabulary(session))
    return

  try {
    if (session.vocabulary.trim())
      localStorage.setItem(session.projectKey, session.vocabulary)
    else
      localStorage.removeItem(session.projectKey)
    session.savedVocabulary = session.vocabulary
  }
  catch {
    session.error = 'Browser storage unavailable. Changes apply to this recording only.'
  }
}

function review(session: Session, text: string) {
  if (session.controller.signal.aborted)
    return
  if (session.permission?.state !== 'granted')
    return fail(session, 'Microphone access was revoked. Dictation cancelled.')
  if (!text.trim())
    return fail(session, 'No speech detected. Try again.')
  clear(session)
  session.original = redactSecrets(text.trim())
  session.text = correctFrench(session.original, session.vocabulary)
  session.phase = 'review'
  analytics.track('dictation_completed', { destination: session.node ? 'node' : 'local' })
}

async function start(session: Session, node?: Destination) {
  if (current.value !== session || session.phase !== 'choose' || props.disabled || props.covered || (node && !remote.value) || !validateVocabulary(session))
    return
  const { signal } = session.controller
  session.node = node
  session.phase = 'starting'
  session.modal = false
  session.timer = window.setTimeout(fail, 30000, session, 'Microphone timed out.')
  analytics.track('dictation_started', { destination: node ? 'node' : 'local' })

  try {
    const permission = await navigator.permissions.query({ name: 'microphone' as PermissionName })
    signal.throwIfAborted()
    session.permission = permission
    const revoked = () => {
      if (permission.state !== 'granted')
        fail(session, 'Microphone access was revoked. Dictation cancelled.')
    }

    permission.addEventListener('change', revoked, { signal })
    if (permission.state === 'denied')
      return revoked()
    const capture: Capture = {
      signal,
      listening(stop) {
        if (signal.aborted)
          return
        window.clearTimeout(session.timer)
        session.phase = 'listening'
        session.stop = () => {
          if (session.phase !== 'listening')
            return
          session.phase = 'processing'
          window.clearTimeout(session.timer)
          session.timer = window.setTimeout(fail, 15000, session, 'Recording timed out.')
          stop()
        }

        session.timer = window.setTimeout(session.stop, 30000)
      },
    }

    if (!node)
      return review(session, await listenLocally(capture))

    const audio = await recordForNode(capture)
    signal.throwIfAborted()
    if (permission.state !== 'granted')
      return revoked()
    if (!audio.length)
      return fail(session, 'Recording empty. Try again.')
    window.clearTimeout(session.timer)
    session.stop = undefined
    session.audio = audio
    session.phase = 'confirm'
    session.timer = window.setTimeout(fail, 120000, session, 'Recording expired.')
  }
  catch {
    fail(session, node ? 'Recording failed. Check microphone access and audio support.' : 'Local recognition failed. Check microphone access and the installed French language pack.')
  }
}

async function transcribe(session: Session) {
  if (current.value !== session || !remote.value || props.disabled || props.covered || !session.audio || !session.node || session.phase !== 'confirm')
    return
  if (session.permission?.state !== 'granted')
    return fail(session, 'Microphone access was revoked. Dictation cancelled.')

  window.clearTimeout(session.timer)
  session.phase = 'processing'
  session.modal = false
  session.timer = window.setTimeout(fail, 120000, session, 'Node timed out.')
  const audio = encodeAudio(session.audio)
  session.audio.fill(0)
  session.audio = undefined
  const requestId = crypto.randomUUID()
  const { accountId, installationId } = state
  const cancel = () => {
    if (state.accountId !== accountId || state.installationId !== installationId)
      return
    void apiOnce(`/chats/${session.chatId}/dictation`, {
      method: 'POST',
      signal: AbortSignal.timeout(10000),
      body: JSON.stringify({ chatId: session.chatId, action: 'cancel', requestId }),
    }).catch(() => {})
  }

  session.controller.signal.addEventListener('abort', cancel, { once: true })
  try {
    const result = await apiOnce<{ text: string }>(`/chats/${session.chatId}/dictation`, {
      method: 'POST',
      signal: session.controller.signal,
      body: JSON.stringify({
        chatId: session.chatId,
        action: 'transcribe',
        requestId,
        nodeId: session.node.id,
        audio,
        consent: true,
      }),
    })
    session.controller.signal.removeEventListener('abort', cancel)
    review(session, result.text)
  }
  catch {
    session.controller.signal.removeEventListener('abort', cancel)
    fail(session, 'Node transcription failed. Check node availability or choose another destination.')
  }
}

function retry(session: Session) {
  discard(session)
  open(session.at, session.destination)
}

function insert(session: Session) {
  if (current.value !== session || props.disabled || props.covered || session.phase !== 'review' || !session.text.trim())
    return
  const next = insertSpeech(props.draft, session.at, session.text.trim())
  if (next.draft.length > 50000) {
    session.error = 'Shorten the transcript to keep this message under 50,000 characters.'
    return
  }

  emit('insert', next.draft, next.caret)
  discard(session)
}

function reset() {
  if (current.value)
    discard(current.value)
}

defineExpose({
  open,
  active,
  pause: () => pause(current.value),
  reset,
})
</script>

<template>
  <div v-if="current && !disabled && !covered" class="mb-2 flex flex-wrap items-center gap-2 rounded-xl bg-soft px-3 py-2 text-sm">
    <span role="status" class="mr-auto">{{ labels[current.phase] }}</span>
    <UiButton
      v-if="current.phase === 'listening'"
      size="small"
      variant="primary"
      @click="current.stop?.()"
    >
      Stop dictation
    </UiButton>
    <UiButton
      v-else-if="!['starting', 'processing'].includes(current.phase)"
      size="small"
      variant="primary"
      @click="current.modal = true"
    >
      {{ current.phase === 'confirm' ? 'Confirm destination' : 'Review' }}
    </UiButton>
    <UiButton size="small" @click="discard(current)">
      Discard
    </UiButton>
    <Modal
      v-if="current.modal"
      title="French dictation"
      sheet
      @close="pause(current)"
    >
      <div class="grid gap-4 px-6 py-5 text-sm phone:px-4">
        <p v-if="current.error" role="alert" class="text-danger">
          {{ current.error }}
        </p>
        <template v-if="current.phase === 'choose'">
          <p>Speak for up to 30 seconds. Review and edit the transcript before adding it to this draft.</p>
          <div class="grid gap-2">
            <UiButton variant="primary" :disabled="!current.local" @click="start(current)">
              Dictate on this device
            </UiButton>
            <p class="text-xs text-muted">
              {{ current.local === undefined ? 'Checking French language support…' : current.local ? 'Audio stays on this device.' : 'Local dictation requires a compatible browser and an installed fr-FR speech pack.' }}
            </p>
          </div>
          <div v-if="remote" class="grid gap-2">
            <p v-if="!current.nodes?.length" class="text-muted">
              {{ current.nodes ? 'No transcription node available. Check the node and its French model.' : 'Checking transcription nodes…' }}
            </p>
            <p v-else>
              Choose a node. You’ll confirm before audio leaves this device.
            </p>
            <UiButton v-for="node in current.nodes" :key="node.id" @click="start(current, node)">
              <span class="grid min-w-0 whitespace-normal">
                <span class="break-words">Record for {{ node.name }}</span>
                <span class="break-all font-mono text-xs">{{ node.id }}</span>
              </span>
            </UiButton>
          </div>
          <p v-else-if="!chatId && state.installationRole === 'owner'" class="text-xs text-muted">
            Open an existing conversation to choose a transcription node.
          </p>
        </template>
        <div v-else-if="current.phase === 'confirm'" class="grid gap-3">
          <p>Send this recording to {{ current.node?.name }} through your installation for French transcription? It expires on this device after two minutes.</p>
          <p class="break-all font-mono text-xs">
            {{ current.node?.id }}
          </p>
          <UiButton variant="primary" @click="transcribe(current)">
            Send audio to {{ current.node?.name }}
          </UiButton>
        </div>
        <template v-else-if="current.phase === 'review'">
          <details class="break-words">
            <summary class="cursor-pointer">
              Original transcript
            </summary>
            <p class="whitespace-pre-wrap">
              {{ current.original }}
            </p>
          </details>
          <label class="grid gap-2">
            Reviewed transcript
            <textarea
              v-model="current.text"
              lang="fr"
              spellcheck="false"
              rows="4"
              class="w-full rounded-xl border border-line p-3"
              @paste.capture="guardChatInput"
              @input.capture="guardChatInput"
            />
          </label>
          <UiButton @click="current.text = current.original">
            Restore original
          </UiButton>
        </template>
        <details v-if="current.phase === 'choose' || current.phase === 'review'">
          <summary class="cursor-pointer">
            Vocabulary · {{ projectName || 'All projects' }}
          </summary>
          <label class="mt-3 grid gap-2 text-xs text-muted">
            One alias=term per line. The longest matching alias wins. Choose Save vocabulary to keep these terms in this browser for the project.
            <textarea
              v-model="current.vocabulary"
              rows="4"
              spellcheck="false"
              placeholder="carne=Cairn&#10;a c p=ACP"
              maxlength="10500"
              aria-label="Project vocabulary"
              class="w-full rounded-xl border border-line p-3 text-ink"
              @paste.capture="guardChatInput"
              @input.capture="guardChatInput"
            />
          </label>
          <details v-if="suggestions.length" class="my-2">
            <summary class="cursor-pointer">
              Suggest project terms
            </summary>
            <div class="flex flex-wrap gap-2 pt-2">
              <UiButton
                v-for="term in suggestions"
                :key="term"
                size="small"
                @click="current.vocabulary += `${(current.vocabulary ? '\n' : '') + term.toLocaleLowerCase('fr')}=${term}`"
              >
                {{ term }}
              </UiButton>
            </div>
          </details>
          <div class="mt-2 flex flex-wrap items-center gap-2">
            <UiButton size="small" @click="saveVocabulary(current)">
              Save vocabulary
            </UiButton>
            <UiButton v-if="current.phase === 'review'" size="small" @click="validateVocabulary(current) && (current.text = correctFrench(current.original, current.vocabulary))">
              Reapply to original
            </UiButton>
            <span v-if="current.savedVocabulary === current.vocabulary" role="status" class="text-xs text-muted">
              {{ current.vocabulary.trim() ? 'Vocabulary saved.' : 'Vocabulary cleared.' }}
            </span>
          </div>
        </details>
        <div v-if="current.phase !== 'choose'" class="flex flex-wrap justify-end gap-2">
          <UiButton @click="discard(current)">
            Discard
          </UiButton>
          <UiButton v-if="current.phase === 'failed'" @click="retry(current)">
            Choose destination
          </UiButton>
          <UiButton
            v-if="current.phase === 'review'"
            variant="primary"
            :disabled="!current.text.trim()"
            @click="insert(current)"
          >
            Insert into draft
          </UiButton>
        </div>
      </div>
    </Modal>
  </div>
</template>
