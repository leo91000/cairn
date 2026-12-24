<script setup lang="ts">
import type { ChatQuestion } from '../../../../packages/contracts/chats'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { QuestionOption } from '../../../../packages/contracts/generated/typescript/QuestionOption'
import type { FilItem } from '../signal'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  useId,
  watch,
} from 'vue'
import { answerChatQuestion } from '../../../../packages/contracts/generated/answerChatQuestion'
import { getChat } from '../../../../packages/contracts/generated/getChat'
import { listHookRules } from '../../../../packages/contracts/generated/listHookRules'
import { analytics } from '../analytics'
import { api, state } from '../api'
import { comingUp, needsAnswer, quickQuestion } from '../fil-home'
import { ArrowUpRight, MessageCircle } from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { pageSession, rulePreview } from '../page-previews'
import { ruleAgenda } from '../rule-agenda'
import { typingTarget } from '../shortcuts'
import { shortAge } from '../signal'
import { workspaceFilKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'

// What the home page shows below its composer: what waits for the person, answered in place when
// one choice settles it, then what will happen on its own.
const shell = inject(workspaceFilKey)!
const id = useId()
const root = ref<HTMLElement>()
const waiting = computed(() => needsAnswer(shell.fil.value))
const SHOWN = 3
const cards = computed(() => waiting.value.slice(0, SHOWN))

// The list only counts pending questions: each card reads its conversation again when
// a question joins them or leaves.
const questions = shallowRef<Record<string, { version: string, questions: ChatQuestion[] }>>({})
const answered = ref<Record<string, true>>({})
const reading = new Map<string, string>()
let disposed = false
onBeforeUnmount(() => disposed = true)
watch(cards, (items) => {
  for (const item of items) {
    const version = `${item.readAt ?? item.at}:${item.pendingQuestions}`
    if (item.kind !== 'question' || questions.value[item.chatId]?.version === version || reading.get(item.chatId) === version)
      continue

    reading.set(item.chatId, version)
    void getChat(api, { chatId: item.chatId })
      .then((chat) => {
        // A later read of the same conversation has the last word.
        if (!disposed && reading.get(item.chatId) === version)
          questions.value = { ...questions.value, [item.chatId]: { version, questions: chat.questions } }
      })
      // The card still opens the conversation, which shows its own error.
      .catch(() => {})
      .finally(() => {
        if (reading.get(item.chatId) === version)
          reading.delete(item.chatId)
      })
  }
}, { immediate: true })

const quick = (item: FilItem) => item.kind === 'question' ? quickQuestion(questions.value[item.chatId]?.questions ?? []) : null

const busy = ref<string>()
const failed = ref<{ chatId: string, message: string }>()
// A retry of the same answer keeps its identifier, so an uncertain reply is never sent twice.
let submission: { id: string, key: string } | undefined

async function answer(item: FilItem, question: ChatQuestion, fieldId: string, option: QuestionOption) {
  if (busy.value || answered.value[question.id])
    return

  // The choices are disabled meanwhile, which drops the focus.
  const choice = document.activeElement
  const card = choice?.closest<HTMLElement>('[data-home-question]')
  busy.value = question.id
  failed.value = undefined
  const key = `${question.id}:${option.id}`
  if (submission?.key !== key)
    submission = { id: crypto.randomUUID(), key }
  try {
    await answerChatQuestion(api, {
      chatId: question.chatId,
      questionId: question.id,
      answer: { id: submission.id, answers: { [fieldId]: { selected: [option.id], comment: '' } } },
    })
    analytics.track('conversation_question_answered', { question_count: 1, has_comment: false, source: 'home' })
    navigator.serviceWorker?.controller?.postMessage({ type: 'question-answered', installationId: state.installationId, questionId: question.id })
    // The live list removes the card once the server has it.
    answered.value = { ...answered.value, [question.id]: true }
    submission = undefined
  }
  catch (error) {
    failed.value = { chatId: item.chatId, message: (error as Error).message }
  }
  finally {
    busy.value = undefined
    await nextTick()
    if (choice instanceof HTMLElement && document.activeElement === document.body)
      (choice.isConnected ? choice : card?.querySelector<HTMLElement>('[data-home-answered]'))?.focus({ preventScroll: true })
  }
}

const kinds: Partial<Record<FilItem['kind'], { label: string, tone: string }>> = {
  question: { label: 'Question', tone: 'text-answer' },
  failed: { label: 'Failed', tone: 'text-danger' },
  reconnect: { label: 'Waiting for an account', tone: 'text-warning' },
  review: { label: 'Blocked', tone: 'text-warning' },
}

// The label above already says the kind: only what adds to it is worth a line.
function body(item: FilItem) {
  const text = item.kind === 'question' ? quick(item)?.title || item.subtitle : item.subtitle.replace(/^Blocked · /, '')
  return text === kinds[item.kind]?.label ? '' : text
}

const choices = computed(() => Math.max(0, ...cards.value.map(item => quick(item)?.options.length ?? 0)))
// A card with choices takes the whole row; the others go two by two, and a lone last one fills its row.
const wide = computed(() => {
  const keys = new Set(cards.value.filter(item => quick(item)?.options.length).map(item => item.key))
  const rest = cards.value.filter(item => !keys.has(item.key))
  if (rest.length % 2)
    keys.add(rest.at(-1)!.key)
  return keys
})

// The live list takes an answered card away: its reader goes on to the next one, or to the composer.
watch(cards, async () => {
  const card = document.activeElement?.closest<HTMLElement>('[data-home-card]')
  if (!card)
    return

  await nextTick()
  if (!card.isConnected && document.activeElement === document.body)
    (root.value?.querySelector<HTMLElement>('[data-home-card]') ?? document.querySelector<HTMLElement>('.chat-composer textarea'))?.focus({ preventScroll: true })
})

// Number keys point at a choice of the focused card, or of the first question; Enter confirms it.
function pick(event: KeyboardEvent) {
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || !/^[1-4]$/.test(event.key)
    || typingTarget(event.target) || document.querySelector('dialog:modal, [popover]:popover-open')) {
    return
  }

  const focused = document.activeElement?.closest<HTMLElement>('[data-home-question]')
  const card = focused ?? root.value?.querySelector<HTMLElement>('[data-home-question]')
  if (focusAndReveal(card?.querySelectorAll<HTMLElement>('[data-home-choice]')[Number(event.key) - 1]))
    event.preventDefault()
}

const rules = shallowRef<HookRuleSummary[]>([])
const ruleScope = JSON.stringify([pageSession.value, {}])

async function loadRules() {
  try {
    const output = await listHookRules(api, {})
    rulePreview.save(output.rules, ruleScope)
    if (!disposed)
      rules.value = output.rules
  }
  catch {
    // The Rules page reports its own errors; here the section only stays shorter.
  }
}

// A run whose time has passed gets its next date from the server, which may take a moment to start it.
watch(shell.now, (now) => {
  if (ruleAgenda(rules.value).upcoming.some(({ date }) => date.getTime() <= now))
    void loadRules()
})

onMounted(() => {
  document.addEventListener('keydown', pick)
  const saved = rulePreview.read(ruleScope)
  if (saved)
    rules.value = saved
  void loadRules()
})
onBeforeUnmount(() => document.removeEventListener('keydown', pick))

const next = computed(() => comingUp(shell.fil.value, rules.value, agentId => state.agents.find(agent => agent.id === agentId)?.name ?? 'Agent', shell.now.value))
const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const day = new Intl.DateTimeFormat('en', { weekday: 'short' })
const date = new Intl.DateTimeFormat('en', { day: 'numeric', month: 'short' })

function when(at: number) {
  const target = new Date(at)
  if (target.toDateString() === new Date(shell.now.value).toDateString())
    return time.format(target)
  return `${at - shell.now.value < 6 * 86_400_000 ? day.format(target) : date.format(target)} ${time.format(target)}`
}
</script>

<template>
  <div v-if="cards.length || next.length" ref="root" class="grid grid-cols-1 gap-8 pt-9 text-left">
    <section v-if="cards.length" :aria-labelledby="`${id}-answers`">
      <div class="mb-2.5 flex items-center gap-3">
        <h2 :id="`${id}-answers`" class="text-base! font-bold!">
          Answer from here
        </h2>
        <p v-if="choices" aria-hidden="true" class="ml-auto flex items-center gap-1.5 text-xs text-muted">
          <kbd class="keycap">1</kbd><template v-if="choices > 1">
            –<kbd class="keycap">{{ choices }}</kbd>
          </template> to pick, <kbd class="keycap">↵</kbd> to answer
        </p>
      </div>
      <div class="grid grid-flow-dense grid-cols-2 gap-3 max-[1000px]:grid-cols-1">
        <article
          v-for="item in cards"
          :key="item.key"
          class="flex min-w-0 flex-col rounded-[18px] border border-line bg-surface p-4.5"
          :class="{ 'col-span-full': wide.has(item.key) }"
          :aria-label="item.title"
          data-home-card
          tabindex="-1"
          :data-home-question="quick(item)?.options.length ? '' : undefined"
        >
          <header class="flex items-center gap-2.5">
            <AgentAvatar :name="item.agent" :identity="item.agentKey" :size="30" />
            <div class="min-w-0 flex-1">
              <h3 class="truncate font-sans text-sm! font-semibold text-ink">
                {{ item.title }}
              </h3>
              <p class="truncate text-xs leading-snug text-muted">
                <span class="font-semibold" :class="kinds[item.kind]?.tone">{{ kinds[item.kind]?.label ?? 'Needs you' }}</span>
                · {{ item.project || item.agent }} · {{ shortAge(item.at, shell.now.value) }}
              </p>
            </div>
            <RouterLink
              :to="item.to"
              class="grid size-9 shrink-0 place-items-center rounded-full text-muted hover:bg-hover hover:text-ink"
              :aria-label="`Open “${item.title}”`"
            >
              <Icon :name="ArrowUpRight" :size="18" />
            </RouterLink>
          </header>
          <p v-if="body(item)" class="mt-3 text-sm leading-relaxed wrap-anywhere text-ink/85" :class="{ 'line-clamp-3': !quick(item)?.options.length }">
            {{ body(item) }}
          </p>
          <UiAlert v-if="failed?.chatId === item.chatId" class="mt-3">
            {{ failed.message }}
          </UiAlert>
          <div class="mt-3.5 flex flex-wrap items-center gap-2">
            <template v-if="quick(item) && !answered[quick(item)!.question.id]">
              <button
                v-for="(option, choice) in quick(item)!.options"
                :key="option.id"
                type="button"
                data-home-choice
                class="press inline-flex min-h-9 max-w-full items-center gap-2 rounded-xl border border-line px-3 py-1.5 text-left text-[13px] font-semibold text-ink hover:border-transparent hover:bg-primary hover:text-on-primary focus-visible:border-transparent focus-visible:bg-primary focus-visible:text-on-primary disabled:opacity-50"
                :disabled="!!busy"
                @click="answer(item, quick(item)!.question, quick(item)!.fieldId, option)"
              >
                <span aria-hidden="true" class="grid size-5 shrink-0 place-items-center rounded-md border border-current/35 text-2xs">{{ choice + 1 }}</span>
                <span class="min-w-0 wrap-anywhere">{{ option.label }}</span>
                <span v-if="option.recommended" class="shrink-0 text-2xs font-medium opacity-75">Recommended</span>
              </button>
              <RouterLink :to="{ path: item.to, query: { question: quick(item)!.question.id } }" class="ml-auto inline-flex min-h-9 items-center gap-2 rounded-xl px-3 text-[13px] font-semibold text-muted hover:bg-hover hover:text-ink">
                <Icon :name="MessageCircle" :size="16" />{{ quick(item)!.options.length ? 'Reply in words' : 'Answer' }}
              </RouterLink>
            </template>
            <p
              v-else-if="quick(item)"
              role="status"
              data-home-answered
              tabindex="-1"
              class="outline-none text-[13px] font-semibold text-success"
            >
              Answer sent
            </p>
            <template v-else>
              <RouterLink v-if="item.kind === 'reconnect' && state.installationRole === 'owner'" to="/connections" class="inline-flex min-h-9 items-center rounded-xl bg-primary px-3.5 text-[13px] font-semibold text-on-primary hover:bg-primary-hover">
                Reconnect
              </RouterLink>
              <RouterLink :to="item.to" class="inline-flex min-h-9 items-center rounded-xl border border-line px-3.5 text-[13px] font-semibold text-ink hover:bg-hover">
                {{ item.kind === 'question' ? 'Answer' : 'See what happened' }}
              </RouterLink>
            </template>
          </div>
        </article>
      </div>
      <p v-if="waiting.length > SHOWN" class="mt-3 text-[13px] text-muted">
        {{ waiting.length - SHOWN }} more in the Fil, under Needs you.
      </p>
    </section>
    <section v-if="next.length" :aria-labelledby="`${id}-next`">
      <div class="mb-1 flex items-center gap-3">
        <h2 :id="`${id}-next`" class="text-base! font-bold!">
          Coming up
        </h2>
        <RouterLink to="/rules" class="ml-auto rounded-lg px-2 py-1 text-[13px] font-semibold text-muted hover:bg-hover hover:text-ink">
          Open the week
        </RouterLink>
      </div>
      <ul class="@container divide-y divide-line">
        <li v-for="item in next" :key="item.key">
          <RouterLink :to="item.to" class="-mx-2.5 flex min-h-12 items-center gap-3 rounded-xl px-2.5 text-sm hover:bg-hover">
            <time :datetime="new Date(item.at).toISOString()" class="w-20 shrink-0 text-[13px] font-semibold tabular-nums">{{ when(item.at) }}</time>
            <AgentAvatar :name="item.agent" :identity="item.agentKey" :size="24" />
            <span class="min-w-0 flex-1 truncate text-ink">{{ item.title }}</span>
            <span class="max-w-[35%] shrink-0 truncate text-xs text-muted @max-md:sr-only">{{ item.agent }}</span>
          </RouterLink>
        </li>
      </ul>
    </section>
  </div>
</template>
