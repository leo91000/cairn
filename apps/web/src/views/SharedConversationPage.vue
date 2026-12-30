<script setup lang="ts">
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import type { SharedConversation } from '../../../../packages/contracts/generated/typescript/SharedConversation'
import type { SharedMessage } from '../../../../packages/contracts/generated/typescript/SharedMessage'
import type { ActivityEntry } from '../activity'
import type { SharedFailure } from '../shared-conversation'
import {
  computed,
  nextTick,
  onMounted,
  ref,
} from 'vue'
import { latestArtifacts } from '../../../../packages/contracts/artifacts'
import { notify, state } from '../api'
import ActivityContent from '../components/ActivityContent.vue'
import ArtifactRail from '../components/ArtifactRail.vue'
import BrandWordmark from '../components/BrandWordmark.vue'
import Icon from '../components/Icon.vue'
import SentReview from '../components/SentReview.vue'
import UiButton from '../components/UiButton.vue'
import { deliveryEntries } from '../deliverables'
import {
  Check,
  Clock,
  Eye,
  Images,
  Link,
  LoaderCircle,
  RotateCw,
} from '../icons'
import { ArtifactViewer } from '../markdown-viewers'
import { questionAnswerText } from '../question-answer'
import {
  continueSharedMessage,
  readSharedConversation,
  sharedDeliverable,
  SharedReadError,
} from '../shared-conversation'
import { sharedSource } from '../shared-source'

const url = window.location.origin + window.location.pathname.replace(/\/$/, '')
const conversation = ref<SharedConversation>()
const loading = ref(true)
const failure = ref<SharedFailure>()
const loadingOlder = ref(false)
const continuing = ref('')
const olderError = ref('')
const continueError = ref({ id: '', text: '' })
// Said to screen readers once earlier messages are in place.
const added = ref('')
const files = ref<Deliverable[]>([])
// An empty name opens the gallery of every file.
const viewing = ref<string>()
const title = ref<HTMLElement>()
const retry = ref<HTMLElement>()
const thread = ref<HTMLElement>()

const failures: Record<SharedFailure, { title: string, detail: string, retry: boolean }> = {
  gone: {
    title: 'This link no longer works',
    detail: 'It expired, was replaced or turned off, or the conversation was deleted. Ask the person who shared it for a new link.',
    retry: false,
  },
  offline: {
    title: 'This conversation is out of reach',
    detail: 'The Cairn it lives on is offline or busy. Your link stays valid: try again in a moment.',
    retry: true,
  },
  busy: {
    title: 'Too many requests',
    detail: 'Wait a minute, then try again.',
    retry: true,
  },
  failed: {
    title: 'The conversation could not be loaded',
    detail: 'Check your connection, then try again.',
    retry: true,
  },
}

function reason(error: unknown): SharedFailure {
  return error instanceof SharedReadError ? error.reason : 'failed'
}

async function load() {
  const again = !!failure.value
  loading.value = true
  failure.value = undefined
  try {
    const latest = await readSharedConversation(url)
    if (!latest) {
      window.location.replace(`${url}?plain=1`)
      return
    }

    files.value = latest.files.map(sharedDeliverable)
    sharedSource.value = { url, files: files.value }
    conversation.value = latest
    document.title = `${latest.title} · Cairn`
    loading.value = false
    // The button that asked again is gone.
    if (again) {
      await nextTick()
      title.value?.focus()
    }
  }
  catch (error) {
    failure.value = reason(error)
    loading.value = false
    if (again) {
      await nextTick()
      const next = retry.value?.querySelector('button') ?? retry.value?.querySelector('h1')
      next?.focus()
    }
  }
}

async function loadOlder() {
  const current = conversation.value
  if (!current || current.before === null || loadingOlder.value)
    return
  loadingOlder.value = true
  olderError.value = ''
  added.value = ''
  try {
    const older = await readSharedConversation(url, current.before)
    if (!older)
      throw new SharedReadError('failed')
    // The messages being read stay where they are.
    const page = document.documentElement
    const first = thread.value?.querySelector<HTMLElement>('.chat-message')
    const fromEnd = page.scrollHeight - page.scrollTop
    conversation.value = {
      ...current,
      messages: [...older.messages, ...conversation.value!.messages],
      before: older.before,
      previousAt: older.previousAt,
    }
    await nextTick()
    page.scrollTop = page.scrollHeight - fromEnd
    added.value = `${older.messages.length} earlier ${older.messages.length === 1 ? 'message' : 'messages'} added above`
    // The last page takes the button away: go on from the message that followed it.
    if (older.before === null)
      first?.focus({ preventScroll: true })
  }
  catch (error) {
    olderError.value = failures[reason(error)].title
  }
  finally {
    loadingOlder.value = false
  }
}

async function readOn(message: SharedMessage, button: EventTarget | null) {
  if (continuing.value)
    return
  const article = (button as HTMLElement).closest('article')
  continuing.value = message.id
  continueError.value = { id: '', text: '' }
  try {
    const longer = await continueSharedMessage(url, message)
    const current = conversation.value!
    conversation.value = { ...current, messages: current.messages.map(item => item.id === longer.id ? longer : item) }
    if (longer.nextOffset === null)
      article?.focus({ preventScroll: true })
  }
  catch (error) {
    continueError.value = { id: message.id, text: failures[reason(error)].title }
  }
  finally {
    continuing.value = ''
  }
}

const latestFiles = computed(() => latestArtifacts(files.value))
const messages = computed(() => new Map(conversation.value?.messages.map(message => [message.id, message])))
const entries = computed(() => {
  const list: ActivityEntry[] = conversation.value?.messages.map(message => ({
    kind: 'message',
    id: message.id,
    time: message.createdAt,
    text: message.answers ? questionAnswerText(message.text, message.id) : message.text,
    ...(message.role === 'user' ? { role: 'user' as const } : {}),
  })) ?? []
  // Files of earlier messages come with them, not under the first message at hand.
  const previousAt = conversation.value?.previousAt ?? -Infinity
  return deliveryEntries(list, files.value.filter(file => file.createdAt > previousAt))
})

function resolveArtifact(id: string) {
  return files.value.find(item => item.id === id)
}

const today = new Date().toDateString()
const clock = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' })
const day = new Intl.DateTimeFormat(undefined, {
  day: 'numeric',
  month: 'short',
  hour: '2-digit',
  minute: '2-digit',
})

function time(timestamp: number) {
  const date = new Date(timestamp)
  return {
    datetime: date.toISOString(),
    title: date.toLocaleString(),
    label: (date.toDateString() === today ? clock : day).format(date),
  }
}

const expires = computed(() => new Date(conversation.value?.expiresAt ?? 0).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }))

onMounted(() => {
  // A reader never manages the files of a conversation.
  state.installationRole = 'member'
  // A viewer loads when it opens. After an update of Cairn or offline, say why it does not.
  window.addEventListener('vite:preloadError', () => {
    viewing.value = undefined
    notify('This part of the page did not load. Reload the page to try again.')
  })
  void load()
})
</script>

<template>
  <div class="chat-page shared-page min-h-dvh bg-canvas text-ink">
    <header class="sticky top-0 z-20 bg-canvas print:static">
      <!-- As in Cairn, what scrolls under the header fades out. -->
      <span aria-hidden="true" class="pointer-events-none absolute inset-x-0 top-full h-5 print:hidden bg-linear-to-b from-canvas to-transparent" />
      <div class="mx-auto flex h-15 w-full max-w-[804px] items-center gap-3 px-[34px] phone:px-4">
        <a
          href="/"
          target="_blank"
          rel="noopener noreferrer"
          class="flex shrink-0 rounded-lg focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent"
          aria-label="Cairn"
        >
          <BrandWordmark class="[&_img]:h-7 [&_img]:w-auto" />
        </a>
        <span class="flex-1" />
        <UiButton v-if="latestFiles.length" size="small" @click="viewing = ''">
          <Icon :name="Images" :size="15" />Files<span class="text-muted tabular-nums">{{ latestFiles.length }}</span>
        </UiButton>
      </div>
    </header>

    <main v-if="conversation" class="activity-mount">
      <div ref="thread" class="activity-conversation mx-auto w-full pb-16 phone:px-4!">
        <!-- Files bring their own rule. -->
        <div class="pt-4 pb-6" :class="{ 'border-b border-line': conversation.before !== null || entries[0]?.kind !== 'deliverables' }">
          <h1 ref="title" tabindex="-1" class="m-0! outline-none text-2xl! leading-tight! font-semibold tracking-[-0.02em]! wrap-anywhere">
            {{ conversation.title }}
          </h1>
          <p class="m-0! mt-3! flex flex-wrap items-center gap-x-4 gap-y-1.5 text-xs text-muted">
            <span class="inline-flex items-center gap-1.5"><Icon :name="Eye" :size="14" />Shared conversation, read only</span>
            <span class="inline-flex items-center gap-1.5"><Icon :name="Clock" :size="14" />Link expires {{ expires }}</span>
          </p>
        </div>

        <p class="sr-only" role="status">
          {{ added }}
        </p>
        <div v-if="conversation.before !== null" class="flex flex-col items-center gap-2 pt-5">
          <UiButton size="small" :aria-disabled="loadingOlder" @click="loadOlder">
            <Icon
              v-if="loadingOlder"
              :name="LoaderCircle"
              :size="15"
              class="animate-spin motion-reduce:animate-none"
            />{{ loadingOlder ? 'Loading earlier messages…' : 'Show earlier messages' }}
          </UiButton>
          <p v-if="olderError" role="alert" class="m-0! text-xs text-danger">
            {{ olderError }}
          </p>
        </div>

        <template v-for="entry in entries" :key="entry.id">
          <div v-if="entry.kind === 'deliverables'" class="my-3">
            <ArtifactRail :items="entry.files" @open="viewing = $event.id" />
          </div>
          <article v-else-if="entry.kind === 'message' && entry.role === 'user'" tabindex="-1" class="activity-message chat-message outline-none ml-auto! flex w-fit max-w-[90%] flex-col items-end">
            <span class="sr-only">User</span>
            <div class="user-bubble w-fit max-w-full rounded-card rounded-br-sm">
              <SentReview v-if="entry.text" :text="entry.text">
                <p class="ml-auto w-fit max-w-full whitespace-pre-wrap text-lg leading-normal wrap-anywhere" v-text="entry.text" />
              </SentReview>
              <p v-else class="m-0! text-sm text-muted">
                Sent attachments, which this link does not share
              </p>
              <p class="mt-1.5! mb-0! flex justify-end text-2xs text-muted">
                <time :datetime="time(entry.time).datetime" :title="time(entry.time).title">{{ time(entry.time).label }}</time>
              </p>
            </div>
            <UiButton
              v-if="messages.get(entry.id)?.nextOffset != null"
              size="small"
              class="mt-2"
              :aria-disabled="!!continuing"
              @click="readOn(messages.get(entry.id)!, $event.currentTarget)"
            >
              {{ continuing === entry.id ? 'Loading…' : 'Show more of this message' }}
            </UiButton>
            <p v-if="continueError.id === entry.id" role="alert" class="mt-2! mb-0! text-xs text-danger">
              {{ continueError.text }}
            </p>
          </article>
          <article v-else-if="entry.kind === 'message'" tabindex="-1" class="activity-message chat-message rounded-card outline-none">
            <div class="reply-byline mb-1.5! flex items-center gap-2 text-xs text-muted">
              <span aria-hidden="true" class="reply-initial" data-initial="A" />
              <span class="truncate font-semibold text-ink">Agent</span>
              <span class="reply-time flex shrink-0 items-center">
                <time :datetime="time(entry.time).datetime" :title="time(entry.time).title">{{ time(entry.time).label }}</time>
              </span>
              <span class="flex-1" />
            </div>
            <ActivityContent reply :content="entry.text" :resolve-artifact="resolveArtifact" />
            <UiButton
              v-if="messages.get(entry.id)?.nextOffset != null"
              size="small"
              class="mt-3"
              :aria-disabled="!!continuing"
              @click="readOn(messages.get(entry.id)!, $event.currentTarget)"
            >
              {{ continuing === entry.id ? 'Loading…' : 'Show more of this message' }}
            </UiButton>
            <p v-if="continueError.id === entry.id" role="alert" class="mt-2! mb-0! text-xs text-danger">
              {{ continueError.text }}
            </p>
          </article>
        </template>

        <p v-if="!entries.length" class="py-16 text-center text-sm text-muted">
          This conversation has no messages yet.
        </p>
        <footer class="mt-10 border-t border-line pt-5 text-xs text-muted">
          Messages and files added later appear here while the link works. Reload the page to see them.
        </footer>
      </div>
    </main>

    <main v-else class="grid min-h-[calc(100dvh-60px)] place-items-center px-6 pb-20">
      <p v-if="loading" role="status" class="flex items-center gap-2.5 text-sm text-muted">
        <Icon :name="LoaderCircle" :size="17" class="animate-spin motion-reduce:animate-none" />Loading conversation…
      </p>
      <div
        v-else-if="failure"
        ref="retry"
        role="alert"
        class="flex max-w-105 flex-col items-center text-center"
      >
        <span class="mb-5 grid size-16 place-items-center rounded-[19px] border border-line bg-surface text-muted"><Icon :name="Link" :size="26" /></span>
        <h1 tabindex="-1" class="m-0! outline-none text-xl! leading-tight! font-semibold tracking-[-0.015em]!">
          {{ failures[failure].title }}
        </h1>
        <p class="mt-2.5! mb-0! text-sm text-muted">
          {{ failures[failure].detail }}
        </p>
        <UiButton v-if="failures[failure].retry" class="mt-6" @click="load">
          <Icon :name="RotateCw" :size="16" />Try again
        </UiButton>
      </div>
    </main>

    <ArtifactViewer
      v-if="viewing !== undefined"
      :items="files"
      :initial="viewing"
      @close="viewing = undefined"
    />
    <div v-if="state.toast" role="status" class="fixed bottom-[25px] left-1/2 z-100 flex max-w-[calc(100vw-30px)] -translate-x-1/2 items-center gap-[9px] rounded-full bg-bubble px-5 py-3 text-xs font-medium text-on-bubble shadow-lift">
      <Icon :name="Check" :size="17" />{{ state.toast }}
    </div>
  </div>
</template>
