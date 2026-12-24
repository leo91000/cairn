<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { ChatSideQuestion } from '../../../../packages/contracts/chats'
import type { TimelineEntry } from '../../../../packages/contracts/live'
import {
  computed,
  nextTick,
  onBeforeUpdate,
  onUpdated,
  ref,
  watch,
  watchEffect,
} from 'vue'
import { providers } from '../../../../packages/contracts/accounts'
import { askChatSideQuestion } from '../../../../packages/contracts/generated/askChatSideQuestion'
import { cancelChatSideQuestion } from '../../../../packages/contracts/generated/cancelChatSideQuestion'
import { analytics } from '../analytics'
import { api } from '../api'
import {
  ArrowUpRight,
  ChevronLeft,
  Info,
  MessageSquareQuote,
  Send,
  X,
} from '../icons'
import { sideQuestionAuthor, sideQuestionIndicator } from '../side-questions'
import { iconButton } from '../ui'
import Icon from './Icon.vue'
import Markdown from './Markdown.vue'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiNotice from './UiNotice.vue'

const props = defineProps<{
  chatId: string
  questions: ChatSideQuestion[]
  timeline: TimelineEntry[]
  /** The running reply can answer a side question now. */
  canAsk: boolean
  /** Why a side question cannot be asked now, from the server. */
  reason?: string | null
  provider?: Provider | null
  /** A file beside the conversation has its place for now. */
  covered?: boolean
  docked: boolean
}>()
const emit = defineEmits<{
  close: []
  back: []
  /** Something is asked for here, though a file may cover the panel. */
  show: []
  /** Follow a side question back to the reply it is about. */
  reveal: [reply: { itemId: string, replyEventId: number | null }]
}>()

const open = ref(false)
const openedFromDefault = ref(false)
const explain = ref(false)
const form = ref<HTMLFormElement>()
const field = ref<HTMLTextAreaElement>()
const closeButton = ref<HTMLButtonElement>()
const history = ref<HTMLElement>()
let opener: HTMLElement | null = null

function close(back = false) {
  open.value = false
  if (back && openedFromDefault.value)
    emit('back')
  else if (openedFromDefault.value)
    void nextTick(() => emit('close'))
  else if (opener?.isConnected)
    opener.focus({ preventScroll: true })
}

// A live update can remove a focused Withdraw button or the entire composer.
// Keep Escape available, without pulling focus back from the conversation.
let focusedControl: Element | null = null
onBeforeUpdate(() => {
  const active = document.activeElement
  focusedControl = history.value?.contains(active) || form.value?.contains(active) ? active : null
})
onUpdated(() => {
  if (open.value && focusedControl && !focusedControl.isConnected && document.activeElement === document.body)
    closeButton.value?.focus({ preventScroll: true })
  focusedControl = null
})

watch(open, (visible) => {
  if (visible) {
    explain.value = false
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
  }
}, { flush: 'sync' })

const text = ref('')
const quote = ref('')
const itemId = ref('')
const replyEventId = ref<number | null>(null)
/** Shows only the side questions about one reply. */
const focus = ref('')
const focusEvents = ref<number[]>([])
// A reply keeps its identity while later snapshots extend its event range.
watchEffect(() => {
  const anchor = focusEvents.value[0]
  if (!focus.value || anchor === undefined)
    return
  const card = props.timeline.find(card =>
    card.content.kind === 'agentMessage' && card.content.itemId === focus.value
    && anchor >= card.position && anchor <= card.source,
  )
  if (card && (card.position !== focusEvents.value[0] || card.source !== focusEvents.value[1]))
    focusEvents.value = [card.position, card.source]
})
const busy = ref(false)
const error = ref('')
/** The dialog focuses the question field when it opens to ask. */
const asking = ref(false)
watch([open, () => props.docked], async ([visible, docked]) => {
  if (visible && docked) {
    await nextTick()
    const target = asking.value && field.value ? field.value : closeButton.value
    target?.focus({ preventScroll: true })
  }
})
let submission: { id: string, serialized: string } | undefined
let draftRevision = 0
watch([text, quote, itemId, replyEventId, focus], () => {
  draftRevision++
}, { flush: 'sync' })

// Answers that arrived while the panel was closed are highlighted until read.
const seen = ref(new Set<string>())
let known = ''
watch(() => [props.chatId, props.questions, focusEvents.value] as const, ([chatId, questions]) => {
  if (known !== chatId) {
    draftRevision++
    known = chatId
    seen.value = new Set(questions.filter(question => question.status !== 'pending').map(question => question.id))
    open.value = false
    text.value = ''
    quote.value = ''
    itemId.value = ''
    replyEventId.value = null
    focus.value = ''
    focusEvents.value = []
    error.value = ''
    submission = undefined
  }

  if (open.value)
    markSeen()
}, { immediate: true })

const shown = computed(() => props.questions.filter((question) => {
  if (!focus.value)
    return true
  if (question.itemId !== focus.value)
    return false
  if (!question.replyEventId)
    return true
  const id = Number(question.replyEventId)
  const [start, end] = focusEvents.value
  return start !== undefined && end !== undefined && id >= start && id <= end
}).toReversed())

function markSeen() {
  seen.value = new Set([...seen.value, ...shown.value.filter(question => question.status !== 'pending').map(question => question.id)])
}

const engine = computed(() => props.provider ? providers[props.provider].label : 'The agent')
const indicator = computed(() => sideQuestionIndicator({
  questions: props.questions,
  seen: seen.value,
  canAsk: props.canAsk,
  provider: props.provider,
}))

function openDefault() {
  if (props.questions.length)
    show()
  else
    ask({ itemId: '', replyEventId: null, quote: '' })
  openedFromDefault.value = true
}

function ask(about: { itemId: string, replyEventId: number | null, quote: string }) {
  emit('show')
  draftRevision++
  if (!open.value)
    openedFromDefault.value = false
  else
    void nextTick(() => field.value?.focus({ preventScroll: true }))
  itemId.value = about.itemId
  replyEventId.value = about.replyEventId
  quote.value = about.quote
  error.value = ''
  open.value = true
  asking.value = true
  focus.value = ''
  markSeen()
}

/** Opens the panel, on the side questions about one reply when `item` is given. */
function show(reply?: {
  itemId: string
  replyEventId: number | null
  replyEventIds: number[]
  opener?: HTMLElement
}) {
  emit('show')
  draftRevision++
  if (!open.value)
    openedFromDefault.value = false
  const item = reply?.itemId ?? ''
  // Questions asked from a reply's panel are about that reply.
  if (item && (item !== itemId.value || reply?.replyEventId !== replyEventId.value)) {
    itemId.value = item
    quote.value = ''
  }

  if (reply)
    replyEventId.value = reply.replyEventId

  focus.value = item
  focusEvents.value = reply?.replyEventIds ?? []
  open.value = true
  asking.value = false
  if (reply?.opener) {
    openedFromDefault.value = false
    opener = reply.opener
    explain.value = false
    resetListFocus()
  }

  markSeen()
}

function resetListFocus() {
  void nextTick(() => {
    if (history.value)
      history.value.scrollTop = 0
    closeButton.value?.focus({ preventScroll: true })
  })
}

function showAll() {
  focus.value = ''
  markSeen()
  resetListFocus()
}

/** Each question's status, shown while it waits or was withdrawn and always read out. */
function spoken(question: ChatSideQuestion) {
  return {
    pending: 'Answering…',
    answered: 'Answered',
    failed: 'Not answered',
    cancelled: 'Withdrawn',
  }[question.status]
}

function toggleExplanation() {
  explain.value = !explain.value
  if (explain.value && history.value)
    history.value.scrollTop = 0
}

function key(event: KeyboardEvent) {
  if (event.shiftKey || event.isComposing)
    return
  // Touch keyboards keep Enter for newlines, as in the conversation composer.
  if (window.matchMedia('(pointer: coarse)').matches && !event.ctrlKey && !event.metaKey)
    return
  event.preventDefault()
  void send()
}

async function send() {
  const question = text.value.trim()
  if (!question || busy.value || !props.canAsk)
    return
  if (form.value?.contains(document.activeElement))
    field.value?.focus({ preventScroll: true })
  busy.value = true
  error.value = ''
  const chatId = props.chatId
  const revision = draftRevision
  try {
    const body = {
      text: question,
      quote: quote.value,
      itemId: itemId.value,
      replyEventId: replyEventId.value?.toString() ?? '',
    }
    const serialized = JSON.stringify({ chatId, ...body })
    if (submission?.serialized !== serialized)
      submission = { id: crypto.randomUUID(), serialized }
    const sent = submission
    await askChatSideQuestion(api, { chatId, question: { id: sent.id, ...body } })
    analytics.track('conversation_side_question_asked', {
      coding_agent: props.provider,
      has_selection: Boolean(body.quote),
    })
    if (submission === sent)
      submission = undefined
    if (props.chatId === chatId && draftRevision === revision) {
      if (history.value)
        history.value.scrollTop = 0
      text.value = ''
      quote.value = ''
      itemId.value = focus.value
      if (!focus.value)
        replyEventId.value = null
    }
  }
  catch (e) {
    if (props.chatId === chatId && draftRevision === revision)
      error.value = (e as Error).message
  }
  finally { busy.value = false }
}

async function withdraw(question: ChatSideQuestion) {
  error.value = ''
  try {
    await cancelChatSideQuestion(api, { chatId: props.chatId, sideQuestionId: question.id })
  }
  catch (e) { error.value = (e as Error).message }
}

/** Reopens the panel when the reply a question is about is not loaded. */
function unreachable(reply: { itemId: string, replyEventId: number | null }) {
  show({ ...reply, replyEventIds: reply.replyEventId ? [reply.replyEventId, reply.replyEventId] : [] })
  error.value = 'This reply is not in the loaded conversation. Scroll up to load earlier messages, then try again.'
}

function sourcePreview(question: ChatSideQuestion) {
  if (question.quote)
    return question.quote

  const anchor = Number(question.replyEventId)
  for (const card of props.timeline) {
    if (card.content.kind !== 'agentMessage' || card.content.itemId !== question.itemId)
      continue
    if (anchor && (anchor < card.position || anchor > card.source))
      continue
    return card.content.text.trim().slice(0, 240) || 'Original message'
  }

  return 'Original message'
}

function reveal(question: ChatSideQuestion) {
  if (!question.itemId)
    return
  open.value = false
  emit('reveal', { itemId: question.itemId, replyEventId: Number(question.replyEventId) || null })
}

defineExpose({
  open,
  close,
  ask,
  show,
  unreachable,
  indicator,
  openDefault,
})
</script>

<template>
  <component
    :is="docked ? 'section' : Modal"
    v-if="open"
    v-bind="docked
      ? { 'class': ['side-thread absolute right-6 top-1/2 z-20 flex max-h-[calc(100%-168px)] w-100 -translate-y-1/2 flex-col overflow-hidden rounded-[22px] border border-line bg-raised shadow-lg', { 'hidden!': covered }], 'role': 'dialog', 'aria-label': 'Side questions' }
      : { title: 'Side questions', drawer: true, floating: true, mobileFullscreen: true, headless: true }"
    @close="close(true)"
  >
    <div class="flex min-h-0 grow flex-col text-ink" @keydown.esc.stop.prevent="close(true)">
      <header class="flex min-h-14 shrink-0 items-center gap-1 border-b border-line/70 px-2">
        <button
          v-if="openedFromDefault"
          :class="iconButton"
          aria-label="Back to conversation panel"
          @click="close(true)"
        >
          <Icon :name="ChevronLeft" />
        </button>
        <Icon v-else :name="MessageSquareQuote" class="mx-2.5 text-accent" />
        <strong class="mr-auto text-base font-semibold">Side questions</strong>
        <button
          :class="iconButton"
          aria-label="How side questions work"
          :aria-expanded="explain"
          @click="toggleExplanation"
        >
          <Icon :name="Info" :size="16" />
        </button>
        <button
          ref="closeButton"
          :class="iconButton"
          aria-label="Close dialog"
          @click="close()"
        >
          <Icon :name="X" :size="17" />
        </button>
      </header>
      <div
        ref="history"
        role="region"
        aria-label="Side question history"
        tabindex="0"
        class="min-h-0 grow overflow-y-auto overscroll-contain px-4 py-3 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-focus-ring"
      >
        <div v-if="explain" class="mb-3 space-y-2 rounded-xl bg-inset p-3">
          <p class="text-xs leading-relaxed text-muted">
            {{ engine }} answers from the conversation so far and denies requested tools while it keeps working. Side questions never steer the reply and are not added to the conversation.
          </p>
          <p v-if="provider === 'claude'" class="text-xs leading-relaxed text-muted">
            Claude denies attempted tools, but an operator’s managed-policy hooks can run before the denial and may have side effects. Withdrawing cannot undo effects already performed.
          </p>
          <p v-else-if="provider === 'antigravity'" class="text-xs leading-relaxed text-muted">
            Antigravity answers from the conversation recorded up to its last finished step, not the step in progress.
          </p>
          <p v-else-if="provider === 'codex'" class="text-xs leading-relaxed text-muted">
            Codex answers in a single reply. If it tries to run a tool, such as a command, the tool does not run and the question fails. A web search enabled for the agent can still run on OpenAI’s servers within that reply; it is read-only.
          </p>
        </div>
        <div v-if="focus" class="mb-3 flex items-center justify-between gap-3 text-xs text-muted">
          About one reply
          <button type="button" class="rounded-lg px-2 py-1.5 font-medium text-accent hover:bg-hover" @click="showAll">
            Show all
          </button>
        </div>
        <UiNotice v-if="!canAsk" :icon="MessageSquareQuote" class="mb-3">
          {{ reason || `Side questions are answered while ${engine} works on a reply.` }}
        </UiNotice>
        <div v-if="!shown.length && canAsk" class="flex flex-col items-center gap-2 px-4 py-5 text-center">
          <span class="grid size-10 place-items-center rounded-2xl bg-soft text-accent">
            <Icon :name="MessageSquareQuote" :size="20" />
          </span>
          <strong class="text-sm font-semibold">Ask without interrupting</strong>
          <span class="max-w-60 text-xs leading-relaxed text-muted">{{ engine }} keeps working. Your question and its answer stay here.</span>
        </div>
        <ol v-if="shown.length" class="m-0! list-none divide-y divide-line/70 p-0!" aria-label="Asked side questions">
          <li v-for="question in shown" :key="question.id" class="side-question min-w-0 space-y-2.5 py-4 first:pt-1 last:pb-1">
            <div class="ml-auto w-fit max-w-[94%] rounded-[18px] rounded-br-sm p-1.5" :class="question.itemId ? 'bg-soft' : 'bg-variant'">
              <button
                v-if="question.itemId"
                class="group flex min-h-11 w-full items-center gap-2.5 rounded-[13px] rounded-b-md bg-raised/65 px-2.5 py-2 text-left text-xs leading-relaxed text-muted transition-colors hover:bg-raised hover:text-accent phone:text-sm"
                type="button"
                title="Go to original message"
                @click="reveal(question)"
              >
                <span class="sr-only">Go to original message</span>
                <span class="line-clamp-2 min-w-0 flex-1 border-l-2 border-accent/65 pl-2.5 wrap-anywhere">{{ sourcePreview(question) }}</span>
                <Icon :name="ArrowUpRight" :size="15" class="shrink-0 text-accent" />
              </button>
              <blockquote v-else-if="question.quote" class="line-clamp-2 border-l-2 border-accent/50 pl-2.5 text-xs text-muted wrap-anywhere">
                {{ question.quote }}
              </blockquote>
              <p class="m-0! px-2 py-1 text-sm leading-relaxed whitespace-pre-wrap wrap-anywhere phone:text-[15px]" :class="{ 'pt-2': question.itemId || question.quote }">
                {{ question.text }}
              </p>
            </div>
            <div class="flex min-w-0 items-center gap-2 text-xs text-muted">
              <span v-if="question.status === 'pending'" class="size-1.5 rounded-full bg-accent motion-safe:animate-pulse" />
              <span v-else-if="question.status === 'answered'" class="font-semibold text-ink">{{ sideQuestionAuthor(question) }}</span>
              <span role="status" :class="{ 'sr-only': question.status === 'answered' }">{{ spoken(question) }}</span>
              <button
                v-if="question.status === 'pending'"
                type="button"
                class="ml-auto rounded-lg px-2 py-1.5 hover:bg-hover hover:text-danger"
                @click="withdraw(question)"
              >
                Withdraw
              </button>
            </div>
            <Markdown v-if="question.status === 'answered'" :content="question.answer ?? ''" class="text-sm leading-relaxed wrap-anywhere" />
            <p v-else-if="question.status === 'failed'" class="text-xs text-danger">
              {{ question.error }}
            </p>
          </li>
        </ol>
      </div>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <form
        v-if="canAsk"
        ref="form"
        class="m-3 mt-0 shrink-0 rounded-[18px] border border-line bg-inset p-2 transition-colors focus-within:border-focus-ring"
        @submit.prevent="send"
      >
        <div v-if="itemId" class="mb-1 flex items-center gap-2 rounded-xl bg-raised px-2.5 py-1 text-xs">
          <blockquote class="line-clamp-2 min-w-0 flex-1 border-l-2 border-accent/50 pl-2 text-muted wrap-anywhere">
            {{ quote || 'About this reply' }}
          </blockquote>
          <button
            type="button"
            class="grid size-8 shrink-0 place-items-center rounded-full text-muted hover:bg-hover"
            :aria-label="quote ? 'Remove quoted passage' : 'Ask a general question instead'"
            @click="quote ? quote = '' : ask({ itemId: '', replyEventId: null, quote: '' })"
          >
            <Icon :name="X" :size="14" />
          </button>
        </div>
        <div class="flex items-end gap-1.5">
          <textarea
            ref="field"
            v-model="text"
            rows="2"
            maxlength="4000"
            class="min-h-10 max-h-[min(144px,calc(var(--visible-height,100dvh)*0.22))] resize-none border-0! bg-transparent! p-2! text-sm! shadow-none! [field-sizing:content] phone:text-lg!"
            :aria-label="quote ? 'Your question about this passage' : itemId ? 'Your question about this reply' : 'Your question'"
            :placeholder="itemId ? 'What would you like to clarify?' : 'Ask a side question…'"
            :autofocus="asking"
            @keydown.enter="key"
          />
          <button
            type="submit"
            class="grid size-9 shrink-0 place-items-center rounded-full bg-brand text-on-brand transition-colors hover:bg-brand-hover disabled:bg-hover disabled:text-muted"
            :disabled="busy || !text.trim()"
            :aria-label="busy ? 'Asking…' : 'Ask'"
            title="Ask"
          >
            <Icon :name="Send" :size="18" />
          </button>
        </div>
      </form>
    </div>
  </component>
</template>

<style scoped>
@media (prefers-reduced-motion: no-preference) {
  .side-thread { animation: side-thread-in 220ms var(--ease-signal); }
  @keyframes side-thread-in {
    from { opacity: 0; transform: translateX(14px); }
  }
}
</style>
