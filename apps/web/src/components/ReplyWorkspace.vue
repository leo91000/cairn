<script setup lang="ts">
import type {
  WorkspaceBlock,
  WorkspaceDeps,
  WorkspaceItem,
  WorkspaceOutput,
  WorkspacePartition,
  WorkspaceSession,
} from '../reply-workspace'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  useId,
  watch,
} from 'vue'
import { manageReplyWorkspace } from '../../../../packages/contracts/generated/manageReplyWorkspace'
import { readReplyWorkspace } from '../../../../packages/contracts/generated/readReplyWorkspace'
import interactive from '../../../../packages/interactive/reply.js'
// @ts-expect-error packages/interactive/workspace.js has no declaration file yet.
import workspaceProgram from '../../../../packages/interactive/workspace.js'
import { api, notify } from '../api'
import { avatar, toneClass } from '../reply-look'
import { blockLink, replyWorkspace, workspaceAnnouncement } from '../reply-workspace'

const props = defineProps<{
  partition: WorkspacePartition
  block: WorkspaceBlock
  owner: boolean
  fr: boolean
}>()
const emit = defineEmits<{ restore: [restore: NonNullable<WorkspaceOutput['restore']>] }>()

const deps: WorkspaceDeps = {
  program: workspaceProgram as WorkspaceDeps['program'],
  interactive,
  request: async (manage, chatId, args) => {
    const call = manage ? manageReplyWorkspace : readReplyWorkspace
    const output = await call(api, { chatId, args })
    return output.data
  },
}

const uid = useId()
const panel = ref<HTMLElement>()
const session = shallowRef<WorkspaceSession>()
const view = shallowRef<WorkspaceItem[]>([])
const busy = ref(false)
const form = shallowRef<Record<string, string>>({})
const t = (en: string, french: string) => props.fr ? french : en

// The outcome lines are plain text, so two always-mounted live regions repeat the message
// line when it changes: politely for outcomes and warnings, assertively for refusals and
// unknown outcomes. Re-renders that keep the message say nothing, and neither does the
// state a panel opens with.
const polite = ref('')
const assertive = ref('')
let spoken: string | undefined

function announce() {
  const next = workspaceAnnouncement(session.value?.model ?? {}, view.value)
  if (next.text === spoken)
    return
  const first = spoken === undefined
  spoken = next.text
  polite.value = !first && !next.assertive ? next.text : ''
  assertive.value = !first && next.assertive ? next.text : ''
}

// Buttons stay focusable while a request is in flight (aria-disabled, not disabled), but a
// render may still replace the focused button: focus then returns to the button with the
// same action, or to the panel, never to the page body.
function keepFocus() {
  const root = panel.value
  const focused = document.activeElement
  if (!root || !(focused instanceof HTMLElement) || !root.contains(focused))
    return
  const action = focused.dataset.action
  void nextTick(() => {
    if (!root.isConnected)
      return
    const current = document.activeElement
    if (root.contains(current) && (!action || (current instanceof HTMLElement && current.dataset.action === action)))
      return
    const same = action ? [...root.querySelectorAll<HTMLElement>('[data-action]')].find(button => button.dataset.action === action) : undefined
    const target = same ?? root
    target.focus()
  })
}

function sync() {
  keepFocus()
  view.value = session.value?.view ?? []
  busy.value = !!session.value?.busy
  form.value = { ...session.value?.model.form }
  announce()
}

async function copyLink(blockId: string) {
  try {
    await navigator.clipboard.writeText(blockLink(window.location.href, blockId))
    notify(t('Link copied', 'Lien copié'))
  }
  catch {
    notify(t('Clipboard unavailable.', 'Presse-papiers indisponible.'))
  }
}

let detach: (() => void) | undefined
let observer: IntersectionObserver | undefined
const onScreen = ref(false)
const key = computed(() => JSON.stringify([props.partition.installationId, props.partition.accountId, props.partition.role, props.partition.chatId, props.partition.messageId, props.partition.blockId, props.partition.revision]))

function connect() {
  detach?.()
  spoken = undefined
  const next = replyWorkspace(props.partition, deps)
  session.value = next
  detach = next.attach({
    get owner() { return props.owner },
    get fr() { return props.fr },
    block: () => props.block,
    restore: restore => emit('restore', restore),
    copyLink: blockId => void copyLink(blockId),
    changed: sync,
  })
  next.setVisibility({ pageVisible: !document.hidden, onScreen: onScreen.value })
  next.show()
  sync()
}

function pageVisibility() {
  session.value?.setVisibility({ pageVisible: !document.hidden })
}

onMounted(() => {
  connect()
  document.addEventListener('visibilitychange', pageVisibility)
  if (typeof IntersectionObserver === 'undefined') {
    onScreen.value = true
    session.value?.setVisibility({ onScreen: true })
    return
  }

  observer = new IntersectionObserver((entries) => {
    onScreen.value = !!entries.at(-1)?.isIntersecting
    session.value?.setVisibility({ onScreen: onScreen.value })
  })
  observer.observe(panel.value!)
})

onBeforeUnmount(() => {
  document.removeEventListener('visibilitychange', pageVisibility)
  observer?.disconnect()
  detach?.()
  detach = undefined
})

watch(key, connect)
// The program compares saved views with the block's current edits and selection.
watch(() => JSON.stringify([props.block, props.owner, props.fr]), () => session.value?.dispatch('render'))

function act(action: string) {
  if (!busy.value)
    session.value?.dispatch(action)
}

function edit(name: string, event: Event) {
  session.value?.setField(name, (event.target as HTMLInputElement | HTMLTextAreaElement).value)
}

// Symbol-only buttons get a spoken name, as Android's content descriptions do.
function buttonLabel(item: WorkspaceItem) {
  if (!('action' in item) || item.action !== 'desc')
    return undefined
  return item.text === '↓' ? t('Descending order · reverse', 'Ordre décroissant · inverser') : t('Ascending order · reverse', 'Ordre croissant · inverser')
}

function isTab(item: WorkspaceItem) {
  return 'action' in item && (item.style === 'tab' || item.action.startsWith('tab:'))
}

interface Entry {
  item: WorkspaceItem
  key: string
}

// Consecutive items sharing a card render inside it; consecutive tabs form one segmented
// control. Other items stay at the top level, so fields keep their elements (and focus).
type Segment
  = | { kind: 'item', key: string, entries: Entry[] }
    | { kind: 'tabs', key: string, entries: Entry[] }
    | {
      kind: 'card'
      key: string
      card: string
      entries: Entry[]
    }

// A leading outcome ("Saved", "Recorded") sits in the header row, as a pill on the right.
const headline = computed(() => {
  const first = view.value[0]
  return first && !('name' in first) && !('action' in first) && first.style === 'status' && !first.card ? first : undefined
})

const segments = computed(() => {
  const out: Segment[] = []
  const cards = new Map<string, number>()
  const seenKeys = new Map<string, number>()
  let tabs = 0
  view.value.forEach((item, index) => {
    if (index === 0 && headline.value)
      return
    const base = 'name' in item
      ? `field:${item.name}`
      : 'action' in item
        ? `action:${item.action}`
        : `line:${item.style ?? 'text'}:${item.card ?? ''}`
    const count = seenKeys.get(base) ?? 0
    seenKeys.set(base, count + 1)
    const entry = { item, key: count ? `${base}:${count}` : base }
    const card = 'name' in item ? undefined : item.card
    const last = out.at(-1)
    if (card) {
      if (last?.kind === 'card' && last.card === card) {
        last.entries.push(entry)
        return
      }

      const seen = cards.get(card) ?? 0
      cards.set(card, seen + 1)
      out.push({
        kind: 'card',
        key: `card:${card}:${seen}`,
        card,
        entries: [entry],
      })
      return
    }

    if (isTab(item)) {
      if (last?.kind === 'tabs')
        last.entries.push(entry)
      else
        out.push({ kind: 'tabs', key: `tabs:${tabs++}`, entries: [entry] })
      return
    }

    out.push({ kind: 'item', key: entry.key, entries: [entry] })
  })
  return out
})

const buttonStyles: Record<string, string> = {
  primary: 'reply-btn reply-btn-primary',
  danger: 'reply-btn reply-btn-danger',
  quiet: 'reply-btn reply-btn-quiet',
  chip: 'reply-btn reply-chip',
}

function buttonClass(item: WorkspaceItem) {
  if (isTab(item))
    return 'reply-segment'
  return buttonStyles[('style' in item && item.style) || ''] ?? 'reply-btn'
}

function who(item: WorkspaceItem) {
  return avatar(('who' in item && item.who) || '?')
}

defineExpose({ focus: () => panel.value?.focus() })
</script>

<template>
  <section
    ref="panel"
    tabindex="-1"
    data-reply-workspace
    :aria-label="t('Workspace', 'Espace de travail')"
    :aria-busy="busy"
    class="space-y-3 rounded-card border border-line bg-surface p-4 text-sm text-ink shadow-soft phone:p-3"
  >
    <div class="flex flex-wrap items-center gap-x-2.5 gap-y-1">
      <span class="reply-badge" aria-hidden="true">🧭</span>
      <p class="font-heading text-base font-extrabold leading-tight">
        {{ t('Workspace', 'Espace de travail') }}
      </p>
      <div class="ms-auto flex min-w-0 flex-wrap items-center justify-end gap-1.5">
        <p
          v-if="headline"
          :title="headline.title"
          class="reply-pill"
          :class="toneClass(headline.tone, 'ok')"
        >
          <span v-if="headline.icon" aria-hidden="true">{{ headline.icon }}</span>
          <span dir="auto">{{ headline.text }}</span>
        </p>
        <p
          role="status"
          aria-live="polite"
          :class="busy ? 'reply-pill reply-tone-sun' : 'sr-only'"
        >
          <span v-if="busy" aria-hidden="true">⏳</span>{{ busy ? t('Waiting for Cairn…', 'En attente de Cairn…') : '' }}
        </p>
        <p
          data-workspace-announce="polite"
          aria-live="polite"
          aria-atomic="true"
          class="sr-only"
        >
          {{ polite }}
        </p>
        <p
          data-workspace-announce="assertive"
          aria-live="assertive"
          aria-atomic="true"
          class="sr-only"
        >
          {{ assertive }}
        </p>
      </div>
    </div>
    <div class="flex min-w-0 flex-wrap items-center gap-2">
      <div
        v-for="segment in segments"
        :key="segment.key"
        :data-card="segment.kind === 'card' ? segment.card : undefined"
        :class="{
          'contents': segment.kind === 'item',
          'reply-segments w-full': segment.kind === 'tabs',
          'reply-card flex w-full flex-wrap items-center gap-2': segment.kind === 'card',
          'border-dashed': segment.kind === 'card' && segment.card === 'saved',
        }"
      >
        <template v-for="{ item, key: itemKey } in segment.entries" :key="itemKey">
          <label v-if="'name' in item" :for="`${uid}-${item.name}`" class="block w-full min-w-0 space-y-1">
            <span class="block text-xs font-semibold text-muted">{{ item.text }}</span>
            <textarea
              v-if="item.multiline"
              :id="`${uid}-${item.name}`"
              :value="form[item.name] ?? ''"
              :maxlength="item.limit"
              rows="3"
              dir="auto"
              autocomplete="off"
              class="w-full"
              @input="edit(item.name, $event)"
            />
            <input
              v-else
              :id="`${uid}-${item.name}`"
              type="text"
              :value="form[item.name] ?? ''"
              :maxlength="item.limit"
              dir="auto"
              autocomplete="off"
              class="w-full"
              @input="edit(item.name, $event)"
            >
          </label>
          <button
            v-else-if="'action' in item"
            type="button"
            :class="buttonClass(item)"
            :aria-current="isTab(item) && item.selected ? 'true' : undefined"
            :aria-label="buttonLabel(item)"
            :title="item.title"
            :data-action="item.action"
            :aria-disabled="busy ? 'true' : undefined"
            @click="act(item.action)"
          >
            <span v-if="item.icon" aria-hidden="true">{{ item.icon }}</span>
            <span class="min-w-0">{{ item.text }}</span>
          </button>
          <p v-else-if="item.style === 'status'" class="w-full" :title="item.title">
            <span class="reply-pill" :class="toneClass(item.tone, 'ok')">
              <span v-if="item.icon" aria-hidden="true">{{ item.icon }}</span>
              <span dir="auto">{{ item.text }}</span>
            </span>
          </p>
          <p
            v-else-if="item.style === 'callout'"
            class="reply-callout w-full"
            :class="toneClass(item.tone, 'info')"
            :title="item.title"
          >
            <span v-if="item.icon" aria-hidden="true">{{ item.icon }}</span>
            <span dir="auto" class="min-w-0 whitespace-pre-wrap">{{ item.text }}</span>
          </p>
          <p v-else-if="item.style === 'title'" class="flex w-full min-w-0 items-center gap-2 font-heading text-[15px] font-extrabold" :title="item.title">
            <span v-if="item.icon" aria-hidden="true">{{ item.icon }}</span>
            <span dir="auto" class="min-w-0 break-words [overflow-wrap:anywhere]">{{ item.text }}</span>
          </p>
          <p v-else-if="item.style === 'meta'" class="flex w-full min-w-0 gap-1.5 text-xs text-muted" :title="item.title">
            <span v-if="item.icon" aria-hidden="true">{{ item.icon }}</span>
            <span dir="auto" class="min-w-0 break-words [overflow-wrap:anywhere]">{{ item.text }}</span>
          </p>
          <p
            v-else-if="item.style === 'note'"
            dir="auto"
            class="w-full rounded-card bg-surface px-3 py-2.5 whitespace-pre-wrap break-words text-ink [overflow-wrap:anywhere]"
            :title="item.title"
          >
            {{ item.text }}
          </p>
          <span
            v-else-if="item.style === 'chip'"
            class="reply-pill"
            :class="toneClass(item.tone)"
            :title="item.title"
          >
            <span v-if="item.icon" aria-hidden="true">{{ item.icon }}</span>
            <span dir="auto">{{ item.text }}</span>
          </span>
          <div v-else-if="item.style === 'bubble' || item.style === 'decision'" class="flex w-full min-w-0 items-start gap-2.5" :title="item.title">
            <span class="reply-avatar" aria-hidden="true" :style="{ background: who(item).background, color: who(item).color }">{{ who(item).text }}</span>
            <div
              class="reply-bubble"
              :class="{ 'reply-bubble-decision': item.style === 'decision', 'reply-bubble-ok': item.style === 'bubble' && item.tone === 'ok' }"
            >
              <p v-if="item.style === 'decision'" class="text-[11px] font-extrabold tracking-wider text-mint-ink uppercase">
                <span aria-hidden="true" class="me-1">{{ item.icon || '✅' }}</span>{{ t('Decision', 'Décision') }}
              </p>
              <p v-if="item.who || item.meta" class="text-xs break-words text-muted [overflow-wrap:anywhere]">
                <strong v-if="item.who" class="font-semibold text-ink">{{ item.who }}</strong><template v-if="item.who && item.meta">
                  ·
                </template>{{ item.meta }}
              </p>
              <p dir="auto" class="whitespace-pre-wrap break-words [overflow-wrap:anywhere]">
                {{ item.text }}
              </p>
            </div>
          </div>
          <p
            v-else-if="item.style === 'code' || item.style === 'added' || item.style === 'removed'"
            dir="auto"
            class="reply-mono w-full"
            :class="{ 'reply-mono-added': item.style === 'added', 'reply-mono-removed': item.style === 'removed' }"
            :title="item.title"
          >
            {{ item.text }}
          </p>
          <p
            v-else
            dir="auto"
            class="w-full whitespace-pre-wrap break-words [overflow-wrap:anywhere]"
            :title="item.title"
          >
            <span v-if="item.icon" aria-hidden="true" class="me-1.5">{{ item.icon }}</span>{{ item.text }}
          </p>
        </template>
      </div>
    </div>
  </section>
</template>
