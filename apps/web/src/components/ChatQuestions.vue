<script setup lang="ts">
import type { ChatQuestion } from '../../../../packages/contracts/chats'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
  watch,
} from 'vue'
import { validQuestionAnswer } from '../../../../packages/contracts/chats'
import { answerChatQuestion } from '../../../../packages/contracts/generated/answerChatQuestion'
import { cancelChatQuestion } from '../../../../packages/contracts/generated/cancelChatQuestion'
import { analytics } from '../analytics'
import { api, state } from '../api'
import { guardChatInput } from '../guard-chat-input'
import {
  ArrowLeft,
  ArrowRight,
  ChevronDown,
  CircleCheck,
  MessageCircleQuestion,
  Send,
  X,
} from '../icons'
import { useLiveMoments } from '../live-moments'
import { focusAndReveal } from '../navigation-focus'
import { questionDrafts } from '../question-drafts'
import { exclusiveSuspensionLabel } from '../run-status'
import { typingTarget } from '../shortcuts'
import { iconButton } from '../ui'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import MotionCollapse from './MotionCollapse.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  questions: ChatQuestion[]
  active: boolean
  suspended?: boolean
  /** The conversation on screen, whether or not it asks something. */
  conversation: string
  highlighted?: string
  // Only people who may use the agent answer its questions (ADR-0075).
  readOnly?: boolean
  /** The questionnaire takes the composer's place, one question at a time; phones open a sheet. */
  inline?: boolean
  /** The person is writing: a question that arrives waits in its banner. */
  writing?: boolean
  agent?: string
}>()
const emit = defineEmits<{ answered: [], place: [taken: boolean], release: [] }>()
const pending = computed(() => props.questions.filter(question => question.status === 'pending'))
const live = useLiveMoments()
const open = ref(false)
const selected = ref('')
const question = computed(() => pending.value.find(question => question.id === selected.value) ?? pending.value[0])
const fields = computed(() => {
  const fields = question.value?.fields
  if (!fields?.length || fields.some(field => !['single', 'multiple'].includes(field.mode) || !Array.isArray(field.options) || field.options.some(option => !option.id) || new Set(field.options.map(option => option.id)).size !== field.options.length))
    return null
  return fields
})
// The conversation can change while an answer is prepared or on its way: its state stays with its question.
const {
  answers,
  comments: custom,
  steps,
  sending,
  errors,
  submissions,
} = questionDrafts(state.accountId, state.installationId)
const id = useId()
const card = ref<HTMLFormElement>()
const banner = ref<HTMLButtonElement>()
const step = computed({
  get: () => steps.value[question.value?.id ?? ''] ?? 0,
  set: (value) => {
    if (question.value)
      steps.value[question.value.id] = value
  },
})
const announcement = ref('')
const taken = computed(() => !!props.inline && open.value && !!question.value && !props.readOnly)
watch(taken, value => emit('place', value), { immediate: true })
onMounted(() => document.addEventListener('keydown', pick))
onBeforeUnmount(() => document.removeEventListener('keydown', pick))
// The page outlives this card: leaving the conversation gives the composer its place back.
onBeforeUnmount(() => emit('place', false))

// A secret is typed again rather than kept out of sight, so its question returns to that field.
function dropSecrets(questions: readonly ChatQuestion[]) {
  for (const { id, fields } of questions) {
    for (const [index, field] of fields.entries()) {
      if (!field.secret || !custom.value[id]?.[field.id])
        continue

      delete custom.value[id][field.id]
      steps.value[id] = Math.min(steps.value[id] ?? 0, index)
    }
  }
}

watch(() => props.questions, (questions, previous) => {
  const waiting = new Set(questions.filter(question => question.status === 'pending').map(question => question.id))
  dropSecrets(previous.filter(question => !waiting.has(question.id)))
})
onBeforeUnmount(() => dropSecrets(props.questions))
// Answered from another device while the person was in it: the card goes, their place does not.
watch(taken, (value) => {
  if (value)
    return

  announcement.value = ''
  if (focusedInCard()) {
    void nextTick(() => {
      if (document.activeElement === document.body)
        emit('release')
    })
  }
})
// In place of the composer the fields come one by one; a sheet scrolls through all of them.
const shown = computed(() => fields.value ? props.inline ? fields.value.slice(step.value, step.value + 1) : fields.value : [])
const last = computed(() => !props.inline || !fields.value || step.value >= fields.value.length - 1)
const busy = computed(() => !!sending.value[question.value?.id ?? ''])
const error = computed(() => errors.value[question.value?.id ?? ''])
let dismissedHighlight: string | undefined
// Whether the open question opened without the person asking for it.
let unasked = false
const announced = new Set<string>()

function prepare(question: ChatQuestion) {
  answers.value[question.id] ??= {}
  custom.value[question.id] ??= {}
}

// Each conversation decides for itself whether its question opens.
watch(() => props.conversation, () => {
  open.value = false
  announced.clear()
})
watch(() => props.readOnly, (readOnly) => {
  if (readOnly) {
    open.value = false
    dismissedHighlight = props.highlighted
  }
}, { immediate: true })
watch(question, (value) => {
  // The one on screen was settled elsewhere: another that waits is not opened in its place.
  if (!value || (open.value && selected.value && value.id !== selected.value))
    open.value = false
  if (value)
    prepare(value)
}, { immediate: true })
watch([() => props.highlighted, () => pending.value.some(question => question.id === props.highlighted)], ([highlighted, available], [previousHighlighted]) => {
  if (highlighted !== previousHighlighted)
    dismissedHighlight = undefined

  if (props.readOnly) {
    dismissedHighlight = highlighted
    return
  }

  if (highlighted && available && highlighted !== dismissedHighlight) {
    selected.value = highlighted
    open.value = true
    unasked = false
    if (props.inline)
      void focusCard()
  }
}, { immediate: true })
// A question opens by itself with its conversation, or when it arrives while nobody is in the
// message field or its menus. It takes the focus only from the field it hides.
watch([() => pending.value.map(item => item.id).join(), () => props.conversation, () => props.inline], ([, conversation], [previous, from]) => {
  const opening = previous === undefined || conversation !== from
  const active = document.activeElement
  const inField = !card.value?.contains(active) && (active instanceof HTMLTextAreaElement || !!active?.closest('.chat-composer'))
  // A menu or a dialog opened from the message field returns there.
  const engaged = inField || !!document.querySelector('dialog:modal, :popover-open')
  const arrived = pending.value.filter(item => !announced.has(item.id))
  for (const item of pending.value)
    announced.add(item.id)
  if (!arrived.length || !props.inline || props.readOnly || props.writing || (engaged && !opening))
    return
  // A question the person is on stays: the count tells about the new one.
  if (open.value && pending.value.some(item => item.id === selected.value))
    return

  selected.value = arrived[0]!.id
  open.value = true
  unasked = true
  void nextTick(() => announcement.value = taken.value ? `${props.agent || 'Your agent'} asks: ${question.value!.fields[0]?.title ?? ''}` : '')
  if (inField)
    void focusCard()
}, { immediate: true })
// A window that becomes a phone shows a sheet only for a question the person is answering.
watch(() => props.inline, (inline) => {
  if (!inline && unasked)
    open.value = false
})

function answered(field: ChatQuestion['fields'][number]) {
  return validQuestionAnswer(field, {
    selected: answers.value[question.value!.id]?.[field.id] ?? [],
    comment: custom.value[question.value!.id]?.[field.id] ?? '',
  })
}

const ready = computed(() => last.value ? fields.value?.every(answered) : shown.value.every(answered))

async function focusCard() {
  await nextTick()
  focusAndReveal(card.value?.querySelector<HTMLElement>('input:checked') ?? card.value?.querySelector<HTMLElement>('input, textarea'))
}

async function show() {
  if (!question.value)
    return

  prepare(question.value)
  selected.value = question.value.id
  open.value = true
  unasked = false
  if (props.inline)
    await focusCard()
}

// The same key cancels a word being composed.
function escape(event: KeyboardEvent) {
  if (event.isComposing)
    return

  event.preventDefault()
  event.stopPropagation()
  void later()
}

async function later() {
  const focused = card.value?.contains(document.activeElement)
  open.value = false
  await nextTick()
  if (focused)
    banner.value?.focus({ preventScroll: true })
}

// The card leaves: the person who was in it goes back to the message field.
function close(focused: HTMLElement | null) {
  open.value = false
  if (focused && !movedAway())
    void nextTick(() => emit('release'))
}

// Sending disables the button that was pressed, which drops the focus: remember where it was.
function focusedInCard() {
  const element = document.activeElement
  return element instanceof HTMLElement && card.value?.contains(element) ? element : null
}

function movedAway() {
  const element = document.activeElement
  return !!element && element !== document.body && !card.value?.contains(element)
}

async function keepFocus(focused: HTMLElement | null) {
  await nextTick()
  if (focused?.isConnected && !movedAway())
    focused.focus({ preventScroll: true })
}

function setAside() {
  open.value = false
}

defineExpose({ setAside, open })

async function move(direction: number) {
  step.value += direction
  await focusCard()
}

function submit() {
  if (last.value)
    void send()
  else if (ready.value)
    void move(1)
}

// The same Enter as the composer: it confirms a word being composed, and adds a line on touch keyboards.
function enter(event: KeyboardEvent) {
  if (event.isComposing || event.shiftKey || event.altKey)
    return
  if (window.matchMedia('(pointer: coarse)').matches && !event.ctrlKey && !event.metaKey)
    return

  event.preventDefault()
  submit()
}

// Number keys pick a choice of the question on screen, wherever the focus is, as on the home page.
function pick(event: KeyboardEvent) {
  if (!taken.value || event.defaultPrevented || document.querySelector('dialog:modal, [popover]:popover-open'))
    return

  const field = shown.value[0]
  const writing = typingTarget(event.target) && !(event.target instanceof HTMLInputElement && ['radio', 'checkbox'].includes(event.target.type))
  if (!/^[1-9]$/.test(event.key) || !field || writing || event.ctrlKey || event.metaKey || event.altKey)
    return

  const option = field.options[Number(event.key) - 1]
  if (!option)
    return

  event.preventDefault()
  unasked = false
  toggle(field, option.id)
}

function toggle(field: ChatQuestion['fields'][number], id: string) {
  const current = question.value
  if (!current)
    return

  const selected = answers.value[current.id]![field.id] ?? []
  answers.value[current.id]![field.id] = field.mode === 'single'
    ? [id]
    : selected.includes(id) ? selected.filter(value => value !== id) : [...selected, id]
}

function selectionHint(field: ChatQuestion['fields'][number]) {
  if (field.mode === 'single')
    return 'Choose one option, or answer using text only'

  const minimum = field.minChoices ?? 1
  const maximum = field.maxChoices ?? field.options.length
  const range = minimum === maximum ? `${minimum}` : `${minimum}–${maximum}`
  return `Choose ${range} options, or answer using text only`
}

function selectionFeedback(field: ChatQuestion['fields'][number]) {
  const count = answers.value[question.value!.id]?.[field.id]?.length ?? 0
  const minimum = field.minChoices ?? 1
  const maximum = field.mode === 'single' ? 1 : (field.maxChoices ?? field.options.length)
  if (count > maximum)
    return `${count} selected · Remove ${count - maximum}`
  if (count > 0 && count < minimum)
    return `${count} selected · Choose ${minimum - count} more`
  return `${count} selected`
}

async function send() {
  const current = question.value
  const answering = fields.value
  if (props.readOnly || !current || !answering || !ready.value || busy.value)
    return

  await settle(current, async () => {
    const values = Object.fromEntries(answering.map(field => [field.id, {
      selected: field.options.filter(option => answers.value[current.id]?.[field.id]?.includes(option.id)).map(option => option.id),
      comment: custom.value[current.id]?.[field.id]?.trim() ?? '',
    }]))
    const serialized = JSON.stringify(values)
    // A retry of the same answer keeps its identifier.
    let submission = submissions.get(current.id)
    if (submission?.serialized !== serialized) {
      submission = { id: crypto.randomUUID(), serialized }
      submissions.set(current.id, submission)
    }

    await answerChatQuestion(api, { chatId: current.chatId, questionId: current.id, answer: { id: submission.id, answers: values } })
    analytics.track('conversation_question_answered', {
      question_count: answering.length,
      has_comment: Object.values(values).some(value => Boolean(value.comment)),
      source: 'conversation',
    })
  })
}

async function withdraw() {
  const current = question.value
  if (props.readOnly || !current || busy.value)
    return

  await settle(current, () => cancelChatQuestion(api, { chatId: current.chatId, questionId: current.id }))
}

async function settle(current: ChatQuestion, request: () => Promise<unknown>) {
  const focused = focusedInCard()
  // The person may be on another question, here or elsewhere, by the time the server replies: it stays as it is.
  const shown = () => selected.value === current.id && (!question.value || question.value.chatId === current.chatId)
  sending.value[current.id] = true
  delete errors.value[current.id]
  try {
    await request()
    navigator.serviceWorker?.controller?.postMessage({ type: 'question-answered', installationId: state.installationId, questionId: current.id })
    // The card can still show it until the live list follows.
    answers.value[current.id] = {}
    custom.value[current.id] = {}
    delete steps.value[current.id]
    submissions.delete(current.id)
    emit('answered')
    if (shown())
      close(focused)
  }
  catch (e) {
    errors.value[current.id] = (e as Error).message
    if (shown())
      void keepFocus(focused)
  }
  finally { delete sending.value[current.id] }
}
</script>

<template>
  <MotionCollapse>
    <div v-if="question && !taken" class="mb-3 flex items-center gap-3 rounded-card border border-accent/30 bg-soft px-3 py-3" role="status">
      <span class="grid size-8 shrink-0 place-items-center rounded-lg bg-accent text-on-brand"><Icon :name="MessageCircleQuestion" :size="16" /></span>
      <div v-if="readOnly" class="min-w-0 flex-1">
        <span class="mb-0.5 block text-[10px] font-semibold text-accent"><Transition name="question-count" mode="out-in" :css="live()"><span :key="pending.length" class="inline-block">{{ pending.length > 1 ? `${pending.length} questions` : 'Question' }}</span></Transition> · Waiting for someone with access to this agent</span>
        <span class="block truncate text-xs font-medium">{{ question.fields[0]?.title }}</span>
      </div>
      <template v-else>
        <button
          ref="banner"
          class="min-w-0 flex-1 text-left"
          aria-label="Answer pending questions"
          @click="show"
        >
          <span class="mb-0.5 block text-[10px] font-semibold text-accent"><Transition name="question-count" mode="out-in" :css="live()"><span :key="pending.length" class="inline-block">{{ pending.length > 1 ? `${pending.length} questions` : 'Your input' }}</span></Transition> · {{ suspended ? exclusiveSuspensionLabel : question.blocking && active ? 'Waiting for you' : 'Answer when ready' }}</span>
          <span class="block truncate text-xs font-medium">{{ question.fields[0]?.title }}</span>
        </button>
        <UiButton size="small" @click="show">
          Answer
        </UiButton>
      </template>
    </div>
  </MotionCollapse>
  <p class="sr-only" aria-live="polite">
    {{ announcement }}
  </p>
  <form
    v-if="taken && question"
    ref="card"
    class="question-card mb-1 flex max-h-[min(70vh,640px)] flex-col overflow-hidden rounded-[22px] border-[1.5px] border-answer bg-surface shadow-pop"
    :aria-labelledby="`${id}-asks`"
    @submit.prevent="submit"
    @focusin="unasked = false"
    @keydown.esc="escape"
  >
    <header class="flex shrink-0 items-center gap-2 pt-3 pr-3 pl-5 text-[13px]">
      <Icon :name="MessageCircleQuestion" :size="17" class="shrink-0 text-answer" />
      <h2 :id="`${id}-asks`" class="m-0! min-w-0 truncate font-sans text-[13px]! font-semibold! text-answer">
        {{ agent || 'Your agent' }} asks
      </h2>
      <span class="min-w-0 truncate text-xs text-muted">{{ suspended ? exclusiveSuspensionLabel : question.blocking && active ? 'and is waiting' : active ? 'and keeps working' : '' }}</span>
      <span v-if="fields && fields.length > 1" class="ml-auto shrink-0 text-xs tabular-nums text-muted">{{ step + 1 }} of {{ fields.length }}</span>
      <div v-if="pending.length > 1" class="flex shrink-0 items-center text-xs text-muted" :class="{ 'ml-auto': !fields || fields.length < 2 }">
        <button
          type="button"
          :class="iconButton"
          aria-label="Previous question"
          @click="selected = pending[(pending.indexOf(question) + pending.length - 1) % pending.length]!.id"
        >
          <Icon :name="ChevronDown" :size="14" class="rotate-90" />
        </button>
        <span class="tabular-nums">{{ pending.indexOf(question) + 1 }} / {{ pending.length }}</span>
        <button
          type="button"
          :class="iconButton"
          aria-label="Next question"
          @click="selected = pending[(pending.indexOf(question) + 1) % pending.length]!.id"
        >
          <Icon :name="ChevronDown" :size="14" class="-rotate-90" />
        </button>
      </div>
      <button
        type="button"
        :class="[iconButton, { 'ml-auto': pending.length < 2 && (!fields || fields.length < 2) }]"
        aria-label="Answer later"
        title="Answer later"
        @click="later"
      >
        <Icon :name="X" :size="16" />
      </button>
    </header>
    <div class="min-h-0 overflow-y-auto overscroll-contain px-5 pt-1.5 pb-1">
      <UiAlert v-if="!fields">
        This question uses an unsupported format. Update the Cairn installation, then ask the agent to ask again. You can withdraw this question below.
      </UiAlert>
      <fieldset v-for="field in shown" :key="`${question.id}:${field.id}`" class="m-0! min-w-0 border-0! p-0!">
        <legend :id="`${id}-${field.id}`" class="mb-3 font-heading text-lg! leading-snug! font-bold! wrap-anywhere text-ink!">
          {{ field.title }}
        </legend>
        <div class="grid gap-1.5">
          <label
            v-for="(option, index) in field.options"
            :key="option.id"
            class="relative flex! min-h-13 cursor-pointer flex-row! items-center gap-3.5! rounded-[14px] border-[1.5px] px-3.5 py-2.5 transition-colors has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-accent"
            :class="answers[question.id]?.[field.id]?.includes(option.id) ? 'border-accent bg-soft' : 'border-transparent bg-canvas hover:bg-hover'"
          >
            <input
              :checked="answers[question.id]?.[field.id]?.includes(option.id) ?? false"
              :type="field.mode === 'multiple' ? 'checkbox' : 'radio'"
              :name="`${question.id}:${field.id}`"
              :value="option.id"
              class="absolute inset-0 z-1 m-0 size-full cursor-inherit opacity-0"
              @change="toggle(field, option.id)"
            >
            <span aria-hidden="true" class="keycap shrink-0">{{ index + 1 }}</span>
            <span class="min-w-0 flex-1 wrap-anywhere">
              <span class="block text-sm font-semibold text-ink">{{ option.label }}</span>
              <span v-if="option.recommended || option.description" class="block text-xs leading-relaxed text-muted">{{ [option.recommended && 'Recommended', option.description].filter(Boolean).join('. ') }}</span>
            </span>
            <Icon
              v-if="answers[question.id]?.[field.id]?.includes(option.id)"
              :name="CircleCheck"
              :size="19"
              class="shrink-0 text-accent"
            />
          </label>
        </div>
        <p v-if="field.mode === 'multiple' && field.options.length" class="mt-2! mb-0! flex justify-between gap-3 text-xs text-muted">
          <span>{{ selectionHint(field) }}</span>
          <span role="status" :class="{ 'text-danger': answers[question.id]?.[field.id]?.length && !validQuestionAnswer(field, { selected: answers[question.id]?.[field.id] ?? [], comment: '' }) }">{{ selectionFeedback(field) }}</span>
        </p>
      </fieldset>
      <UiAlert v-if="error" class="mt-3">
        {{ error }}
      </UiAlert>
    </div>
    <div class="flex shrink-0 items-end gap-2 px-5 pt-2.5">
      <button
        v-if="step"
        type="button"
        :class="iconButton"
        class="size-11!"
        aria-label="Previous step"
        @click="move(-1)"
      >
        <Icon :name="ArrowLeft" :size="17" />
      </button>
      <template v-for="field in shown" :key="`${question.id}:${field.id}`">
        <input
          v-if="field.secret"
          v-model="custom[question.id]![field.id]"
          type="password"
          autocomplete="off"
          :aria-describedby="`${id}-${field.id}`"
          aria-label="Your answer"
          class="min-h-11 min-w-0 flex-1 rounded-[14px]!"
          maxlength="10000"
          @paste.capture="guardChatInput"
          @input.capture="guardChatInput"
        >
        <textarea
          v-else
          v-model="custom[question.id]![field.id]"
          rows="1"
          maxlength="10000"
          class="field-sizing-content max-h-32 min-h-11! min-w-0 flex-1 resize-none rounded-[14px]! bg-canvas! px-3.5! py-2.5! text-sm"
          :aria-label="field.options.length ? 'Comment or your own answer (optional with choices)' : 'Your answer'"
          :aria-describedby="`${id}-${field.id}`"
          :placeholder="field.options.length ? 'Or answer in your own words…' : 'Your answer…'"
          @paste.capture="guardChatInput"
          @input.capture="guardChatInput"
          @keydown.enter="enter"
        />
      </template>
      <UiButton
        type="submit"
        variant="primary"
        class="ml-auto min-h-11 rounded-[14px]"
        :disabled="busy || !ready || !fields"
      >
        <template v-if="last">
          <Icon :name="Send" :size="15" />{{ busy ? 'Sending…' : 'Send answer' }}
        </template>
        <template v-else>
          Next<Icon :name="ArrowRight" :size="16" />
        </template>
      </UiButton>
    </div>
    <footer class="flex shrink-0 items-center gap-4 px-5 pt-1.5 pb-3">
      <button
        type="button"
        class="min-h-7 text-xs text-muted hover:text-ink hover:underline"
        :disabled="busy"
        @click="withdraw"
      >
        No longer needed
      </button>
      <button
        v-if="shown[0] && answers[question.id]?.[shown[0].id]?.length"
        type="button"
        class="min-h-7 text-xs text-muted hover:text-ink hover:underline"
        @click="answers[question.id]![shown[0].id] = []"
      >
        Clear choices
      </button>
    </footer>
  </form>
  <Modal v-if="open && !inline && question && !readOnly" title="Your input" @close="open = false">
    <form class="space-y-5 p-6 phone:p-4" @submit.prevent="send">
      <div class="flex items-center justify-between gap-3">
        <span class="inline-flex items-center gap-1.5 rounded-full bg-accent/10 px-2.5 py-1 text-[11px] font-medium text-accent"><span class="size-1.5 rounded-full bg-accent" />{{ suspended ? exclusiveSuspensionLabel : question.blocking && active ? 'Agent is waiting' : active ? 'Agent keeps working' : 'Continue the conversation' }}</span>
        <div v-if="pending.length > 1" class="flex items-center gap-2 text-xs text-muted">
          <button
            type="button"
            aria-label="Previous question"
            class="p-1"
            @click="selected = pending[(pending.indexOf(question) + pending.length - 1) % pending.length]!.id"
          >
            <Icon :name="ChevronDown" :size="14" class="rotate-90" />
          </button>
          {{ pending.indexOf(question) + 1 }} / {{ pending.length }}
          <button
            type="button"
            aria-label="Next question"
            class="p-1"
            @click="selected = pending[(pending.indexOf(question) + 1) % pending.length]!.id"
          >
            <Icon :name="ChevronDown" :size="14" class="-rotate-90" />
          </button>
        </div>
      </div>
      <UiAlert v-if="!fields">
        This question uses an unsupported format. Update the Cairn installation, then ask the agent to ask again. You can withdraw this question below.
      </UiAlert>
      <fieldset v-for="field in fields ?? []" :key="`${question.id}:${field.id}`" class="min-w-0 space-y-2.5">
        <legend class="mb-3 text-base! leading-relaxed! font-semibold! text-ink! break-words">
          {{ field.title }}
        </legend>
        <label
          v-for="option in field.options"
          :key="option.id"
          class="flex! flex-row! cursor-pointer items-start gap-3 rounded-card border p-3.5 transition-colors hover:border-accent/50"
          :class="answers[question.id]?.[field.id]?.includes(option.id) ? 'border-accent bg-accent/8' : 'border-line bg-surface'"
        >
          <input
            :checked="answers[question.id]?.[field.id]?.includes(option.id) ?? false"
            :type="field.mode === 'multiple' ? 'checkbox' : 'radio'"
            :name="`${question.id}:${field.id}`"
            :value="option.id"
            class="mt-1! size-4! shrink-0 p-0! accent-accent"
            @change="toggle(field, option.id)"
          >
          <span class="min-w-0 break-words"><span class="block text-sm font-medium">{{ option.label }} <span v-if="option.recommended" class="ml-1 inline-flex rounded-full bg-accent/10 px-2 py-0.5 text-[10px] font-semibold text-accent">Recommended</span></span><span v-if="option.description" class="mt-1 block text-xs leading-relaxed text-muted">{{ option.description }}</span></span>
        </label>
        <div v-if="field.options.length" class="flex items-center justify-between gap-2 text-xs text-muted">
          <span>{{ selectionHint(field) }}</span>
          <button
            v-if="answers[question.id]?.[field.id]?.length"
            type="button"
            class="shrink-0 underline"
            @click="answers[question.id]![field.id] = []"
          >
            Clear choices
          </button>
        </div>
        <p
          v-if="field.mode === 'multiple' && field.options.length"
          role="status"
          aria-live="polite"
          class="text-xs"
          :class="answers[question.id]?.[field.id]?.length && !validQuestionAnswer(field, { selected: answers[question.id]?.[field.id] ?? [], comment: '' }) ? 'text-danger' : 'text-muted'"
        >
          {{ selectionFeedback(field) }}
        </p>
        <label class="block text-xs text-muted">
          {{ field.options.length ? 'Comment or your own answer (optional with choices)' : 'Your answer' }}
          <input
            v-if="field.secret"
            v-model="custom[question.id]![field.id]"
            type="password"
            autocomplete="off"
            class="mt-2!"
            maxlength="10000"
            @paste.capture="guardChatInput"
            @input.capture="guardChatInput"
          >
          <textarea
            v-else
            v-model="custom[question.id]![field.id]"
            rows="2"
            maxlength="10000"
            class="mt-2! max-h-40 resize-y"
            placeholder="What do you have in mind?"
            @paste.capture="guardChatInput"
            @input.capture="guardChatInput"
          />
        </label>
      </fieldset>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <button
        type="button"
        class="text-sm text-muted underline hover:text-ink"
        :disabled="busy"
        @click="withdraw"
      >
        No longer needed
      </button>
      <div class="flex items-center justify-between gap-3 border-t border-line pt-4">
        <button type="button" class="text-xs text-muted hover:text-ink" @click="open = false">
          Answer later
        </button>
        <UiButton type="submit" variant="primary" :disabled="busy || !ready">
          <Icon :name="Send" :size="15" />{{ busy ? 'Sending…' : 'Send answer' }}
        </UiButton>
      </div>
    </form>
  </Modal>
</template>

<style scoped>
.question-count-enter-active,
.question-count-leave-active {
  transition: opacity var(--duration-quick) var(--ease-settle);
}
.question-count-enter-from,
.question-count-leave-to {
  opacity: 0;
}
@media (prefers-reduced-motion: reduce) {
  .question-count-enter-active,
  .question-count-leave-active {
    transition: none;
  }
}
</style>
