<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import type { ChatWakeup } from '../../../../packages/contracts/chats'
import type { ChatEvent, TaskOutcome } from '../../../../packages/contracts/contracts'
import type { CodingAgentSwitch } from '../../../../packages/contracts/generated/typescript/CodingAgentSwitch'
import type { TimelineEntry } from '../../../../packages/contracts/live'
import type { ActivityEntry } from '../activity'
import type { SendingMessage } from '../chat-delivery'
import type { ChatQuota } from '../chat-quota'
import type { LiveWait } from '../chat-wait'
import type { ReadingPosition } from '../history-cache'
import { twMerge } from 'tailwind-merge'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onBeforeUpdate,
  onMounted,
  ref,
  shallowRef,
  useId,
  watch,
} from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate } from 'vue-router'
import { latestArtifacts } from '../../../../packages/contracts/artifacts'
import {
  activityEntries,
  ActivityGroups,
  FOLDED_ACTIVITY,
  proposedPlanApproval,
  withChatExpiration,
} from '../activity'
import { currentPlan } from '../agent-plan'
import { deliveryEntries } from '../deliverables'
import {
  flight,
  flightOf,
  RISE_MS,
  riseOf,
} from '../first-send'
import {
  ArrowDown,
  CheckCheck,
  Hammer,
  Maximize2,
  MessageSquareQuote,
  Minimize2,
  NotebookPen,
  PanelRight,
} from '../icons'
import {
  deliverableIdentity,
  reducedMotion,
  useLiveMoments,
  useRestoringMotion,
} from '../live-moments'
import { messageTimeContext } from '../message-times'
import { ARRIVAL, revealMessages } from '../motion'
import { useNoticeTimeline } from '../notices'
import { questionAnswerText } from '../question-answer'
import { exclusiveSuspensionLabel } from '../run-status'
import {
  backgroundWait,
  initial,
  waitingStep,
  workingStep,
} from '../signal'
import { mentionSegments } from '../skill-mentions'
import { currentSubagents, subagentTeams, waitingForSubagents } from '../subagents'
import { iconButton } from '../ui'
import ActivityContent from './ActivityContent.vue'
import ActivityRows from './ActivityRows.vue'
import AgentActions from './AgentActions.vue'
import ArtifactRail from './ArtifactRail.vue'
import ArtifactViewer from './ArtifactViewer.vue'
import ChatNotice from './ChatNotice.vue'
import ChatOutcome from './ChatOutcome.vue'
import ChatQuotaRecovery from './ChatQuotaRecovery.vue'
import ChatWaitCard from './ChatWaitCard.vue'
import ConversationDivider from './ConversationDivider.vue'
import Icon from './Icon.vue'
import MessageActions from './MessageActions.vue'
import MessageAttachments from './MessageAttachments.vue'
import PlanCard from './PlanCard.vue'
import PlanUpdate from './PlanUpdate.vue'
import SentReview from './SentReview.vue'
import SubagentTeam from './SubagentTeam.vue'
import UiButton from './UiButton.vue'
import WorkingIndicator from './WorkingIndicator.vue'

const props = defineProps<{
  events: ChatEvent[]
  /** Timeline cards the server interpreted: messages, the run cycle, errors and retries. */
  timeline: TimelineEntry[]
  active: boolean
  suspended?: boolean
  agent: string
  agentId?: string
  task: string
  more: boolean
  loading: boolean
  compactToolbar?: boolean
  panelOpen?: boolean
  /** The window has room for a file beside the conversation. */
  filesDocked?: boolean
  chat?: boolean
  environmentExpired?: boolean
  environmentExpiredAt?: number | null
  outcome?: TaskOutcome | null
  deliverables?: Deliverable[]
  sending?: SendingMessage[]
  cacheKey?: string
  position?: ReadingPosition
  synced?: boolean
  loadingOlder?: boolean
  olderError?: string
  skills?: string[]
  /** The open conversation panel already shows the running subagents. */
  subagentBar?: boolean
  /** The conversation's pending wakeup, which keeps its wait card live. */
  wakeup?: LiveWait
  quota?: ChatQuota | null
  chatId?: string
  forkSources?: Map<string, number>
  codingAgentSwitch?: CodingAgentSwitch | null
  canManageAccounts?: boolean
  busy?: boolean
  // Without access to the agent, recovery choices that resume it are not offered.
  readOnly?: boolean
  /** The running reply can answer a side question about an agent message. */
  canAsk?: boolean
  /** How many side questions were asked about each agent message. */
  sideQuestions?: Record<string, number>
  /** The composer can send an implementation request now. */
  canImplement?: boolean
  /** A message is on its way to an agent that will answer it: the agent is already thinking. */
  awaiting?: boolean
  /** The turn still waits for a free slot to start. */
  queued?: boolean
}>()
const emit = defineEmits<{
  togglePanel: [trigger: HTMLElement]
  fileBeside: [open: boolean]
  load: []
  fork: [source: number]
  position: [value: ReadingPosition, key?: string]
  pauseWait: []
  /** Stop the turn blocking a ready wait and continue with its result. */
  resumeWait: [wakeupId: string]
  resumeQuota: []
  implement: [sourceId: string]
  codingAgentSwitched: [provider: Provider]
  /** Ask a side question about a reply, or the passage selected in it. */
  ask: [about: { itemId: string, replyEventId: number | null, quote: string }]
  /** Show the side questions asked about a reply. */
  sideQuestions: [reply: {
    itemId: string
    replyEventId: number | null
    replyEventIds: number[]
    opener: HTMLElement
  }]
}>()

// Only messages with an embed need to re-render when the live file list changes.
function resolveArtifact(id: string) {
  return props.deliverables?.find(item => item.chatId === props.chatId && item.id === id)
}

const skillNames = computed(() => new Set(props.skills ?? []))
const activityGroups = shallowRef(new ActivityGroups())
watch([() => props.cacheKey, () => props.chat, () => props.events[0]?.chatId], () => {
  activityGroups.value = new ActivityGroups()
}, { flush: 'sync' })
// Keeps its identity while the wakeup does, so a new conversation snapshot does not rebuild the feed.
const pendingWakeup = computed<ChatWakeup | null>((previous) => {
  const next = props.wakeup?.wakeup ?? null
  return previous && next?.id === previous.id && JSON.stringify(next.observation) === JSON.stringify(previous.observation) ? previous : next
})
const noticeTimeline = useNoticeTimeline(() => props.timeline, () => !!props.chat)
// Pending sends and file updates leave the interpreted timeline intact.
const historyEntries = computed(() => {
  const history = activityEntries(props.events, props.chat, activityGroups.value, pendingWakeup.value, noticeTimeline.value)
  return withChatExpiration(history, !!props.environmentExpired, props.environmentExpiredAt ?? null, props.more)
})
const entries = computed(() => {
  if (!props.sending?.length && !props.deliverables?.length)
    return historyEntries.value
  if (!props.sending?.length)
    return deliveryEntries(historyEntries.value, props.deliverables ?? [])

  const entries = historyEntries.value.slice()
  const acknowledged = new Set(entries.flatMap(entry => entry.kind === 'message' && entry.messageId ? [entry.messageId] : []))
  for (const { message, label } of props.sending) {
    if (!acknowledged.has(message.id)) {
      entries.push({
        kind: 'message',
        role: 'user',
        id: `sending:${message.id}`,
        messageId: message.id,
        time: message.createdAt,
        text: questionAnswerText(message.text, message.questionId),
        attachments: message.attachments,
        delivery: label,
        ...(message.plan ? { plan: true } : {}),
      })
    }
  }

  return deliveryEntries(entries, props.deliverables ?? [])
})
// Rails are placed beside their answer. A different anchor after publishing or
// paging is a move, so compare file identities across the entire conversation.
const publications = computed<{ known: Set<string>, added: Set<string> }>((previous) => {
  const known = new Set<string>()
  for (const entry of entries.value) {
    if (entry.kind === 'deliverables') {
      for (const file of entry.files)
        known.add(deliverableIdentity(file))
    }
  }

  const added = new Set([...known].filter(key => !previous?.known.has(key)))
  return { known, added }
})

function newRail(files: Deliverable[]) {
  return files.every(file => publications.value.added.has(deliverableIdentity(file)))
}

const teams = computed(() => subagentTeams(entries.value))
const subagents = computed(() => currentSubagents(entries.value))
const activity = computed(() => entries.value.filter((entry): entry is ActivityEntry => entry.kind !== 'deliverables'))
const plan = computed(() => currentPlan(activity.value))
// Only the latest plan is still being followed.
const livePlan = computed(() => props.active && !props.suspended ? activity.value.findLast(entry => entry.kind === 'plan')?.id : undefined)
const working = computed(() => {
  const wait = backgroundWait(props.timeline)
  if (wait)
    return { ...waitingStep(wait), subagents: waitingForSubagents(wait.taskIds, subagents.value) }
  return workingStep(activity.value, props.agent, props.events[0]?.createdAt ?? null, props.queued)
})
// The reply being written is the agent's sign of life: the indicator steps aside meanwhile.
const streaming = computed(() => {
  const last = activity.value.at(-1)
  return last?.kind === 'message' && last.role !== 'user' && !!last.streaming
})
const wantsWorkingIndicator = computed(() =>
  (props.active || !!props.awaiting) && !props.suspended && !streaming.value && !(props.subagentBar && working.value.subagents),
)
const quietWorking = ref(false)
let unquiet: ReturnType<typeof setTimeout> | undefined
watch(streaming, (value) => {
  clearTimeout(unquiet)
  if (value)
    quietWorking.value = true
  else
    unquiet = setTimeout(() => quietWorking.value = false, 1000)
})
// After a reply streamed, the indicator returns only once the agent stays quiet for a moment,
// so the end of a reply or a pause between two sentences never makes it blink.
const showsWorkingIndicator = ref(wantsWorkingIndicator.value)
let streamedLately = false
let revealIndicator: ReturnType<typeof setTimeout> | undefined
watch(streaming, (value) => {
  if (value)
    streamedLately = true
})
watch(wantsWorkingIndicator, (wanted) => {
  clearTimeout(revealIndicator)
  if (!wanted) {
    showsWorkingIndicator.value = false
    if (!props.active && !props.awaiting)
      streamedLately = false
    return
  }

  if (!streamedLately) {
    showsWorkingIndicator.value = true
    return
  }

  revealIndicator = setTimeout(() => {
    streamedLately = false
    showsWorkingIndicator.value = true
  }, 1000)
})
onBeforeUnmount(() => {
  clearTimeout(revealIndicator)
  clearTimeout(unquiet)
})

// Keep a wrapped explanation's space when its shorter receipt replaces it.
// A bottom-following conversation would otherwise move the message by a line.
const vDeliveryCaption = {
  beforeUpdate(element: HTMLElement, { value, oldValue }: { value: boolean, oldValue: boolean | null }) {
    if (oldValue && !value)
      element.style.minHeight = getComputedStyle(element).height
  },
}

// A message keeps its row from the moment it is sent to its delivered copy.
function entryKey(entry: {
  id: string
  kind: string
  role?: string
  messageId?: string
}) {
  return entry.kind === 'message' && entry.role === 'user' && entry.messageId ? `user:${entry.messageId}` : entry.id
}

// Only the latest proposal, before any later request, offers to implement it.
const implementable = computed(() => {
  const sourceId = proposedPlanApproval(props.events, props.timeline)
  return sourceId ? activity.value.findLast(entry => entry.kind === 'proposal' && entry.sourceId === sourceId)?.id : null
})
// Completion is implicit: only a report that needs attention appears beneath the reply.
const visibleOutcome = computed(() => !props.active && !props.sending?.length && !props.loading && props.outcome?.status !== 'completed' ? props.outcome : null)
const outcomeEntryId = computed(() => {
  const items = entries.value
  let index = items.findLastIndex(entry => entry.kind === 'message')
  const last = items[index]
  if (!last || (last.kind === 'message' && last.role === 'user'))
    return null
  if (items[index + 1]?.kind === 'deliverables')
    index++
  return items[index]!.id
})
const artifactViewer = ref<string | null>(null)
const follow = ref(props.position?.follow ?? true)
const fullscreen = ref(false)
const viewer = ref<HTMLDialogElement>()
const fullscreenHost = ref<HTMLElement>()
const fullscreenButton = ref<HTMLButtonElement>()
const scroller = ref<HTMLElement>()
const conversation = ref<HTMLElement>()
const scrollExtent = ref<HTMLElement>()
// The first message of a new conversation rises from the composer to the top of the conversation.
const latestRequest = computed(() => {
  const request = activity.value.findLast(entry => entry.kind === 'message' && entry.role === 'user')
  return request?.kind === 'message' ? request.messageId : undefined
})
watch(latestRequest, async (id) => {
  if (!id || window.matchMedia('(prefers-reduced-motion: reduce)').matches)
    return
  await nextTick()
  const rise = riseOf(id)
  const message = conversation.value?.querySelector<HTMLElement>(`[data-message-id="${id}"]`)
  if (!rise || !message)
    return
  const distance = rise.top - message.getBoundingClientRect().top
  if (distance <= 0)
    return
  // The conversation rises as one, the agent thinking under the message. While it moves it must
  // not extend the scrollable area, which following would chase.
  const container = conversation.value!
  const area = scroller.value
  if (area)
    area.style.overflow = 'clip'
  const animation = container.animate(
    [{ transform: `translateY(${distance}px)`, opacity: 0.5 }, { transform: 'none', opacity: 1 }],
    { duration: RISE_MS, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' },
  )
  animation.currentTime = rise.elapsed
  animation.finished.catch(() => {}).finally(() => {
    if (area)
      area.style.overflow = ''
  })
}, { immediate: true, flush: 'post' })

const atStart = ref(true)
const scrolling = ref(false)
const timeContext = ref(messageTimeContext())

function refreshTimeContext() {
  timeContext.value = messageTimeContext()
}

onBeforeUpdate(refreshTimeContext)

const pausePending = ref(false)
const atEnd = ref(true)
// The way back stays mounted while paused, so a scroll (including an older page
// anchoring the reader) only fades it out and never takes its keyboard focus.
const latestFocused = ref(false)
const showLatest = computed(() => !follow.value && !atEnd.value)
// Resuming removes it: a keyboard user's focus moves to the reader first. A tap
// in Safari never focuses the button, so the composer keeps its keyboard. WebKit
// also fires no blur for a removed element, which would leave latestFocused set.
watch(showLatest, (shown) => {
  if (shown || !latestFocused.value)
    return
  latestFocused.value = false
  scroller.value?.focus({ preventScroll: true })
})
let inputDirection: 'up' | 'down' | undefined
let inputExpiry: ReturnType<typeof setTimeout> | undefined
let inputFrame = 0
let touchY: number | undefined
let scrollEnd: ReturnType<typeof setTimeout> | undefined
let pagingFrame: number | undefined
let prependPending = false
let resizeObserver: ResizeObserver | undefined
let arrivals: MutationObserver | undefined
// The browser keeps the text under the reader in place while content changes above or
// below it (scroll anchoring); following pins the end after every change of size.
// The position the feed set itself, whose scroll event is not the reader's.
let assigned: number | undefined
let lastTop = 0
const followThreshold = 60
let pausedEnd: {
  width: number
  top: number
  height: number
  end: number
  firstBottom: number
  visible: Map<HTMLElement, number>
  anchors: {
    element: HTMLElement
    offset: number
    bottom: boolean
    height: number
  }[]
} | undefined
// Opening shows the conversation first, filling only the view and one screen above it.
// Once the browser is idle, older pages keep Android's three-screen buffer ahead of the
// reader; anchoring keeps them out of sight.
const settled = ref(false)
// The reader scrolled up by themselves: the history banner may tell them to wait.
const reading = ref(false)
const idle = window.requestIdleCallback ?? ((callback: () => void) => setTimeout(callback, 200))
const cancelIdle = window.cancelIdleCallback ?? clearTimeout
const settling = idle(() => settled.value = true, { timeout: 1000 })

const prompts = computed(() => activity.value.flatMap((entry) => {
  if (entry.kind !== 'message' || entry.role !== 'user')
    return []
  return [{ key: entryKey(entry), time: entry.time, label: entry.text.trim() || 'Attachment' }]
}))
const pauseCard = shallowRef<TimelineEntry>()
watch([follow, () => props.cacheKey], () => {
  pauseCard.value = follow.value ? undefined : props.timeline.at(-1)
}, { immediate: true, flush: 'sync' })
const unseenId = useId()
const unseen = computed(() => {
  const marker = pauseCard.value
  if (!marker)
    return 0
  let count = 0
  for (let i = props.timeline.length - 1; i >= 0; i--) {
    const card = props.timeline[i]!
    if (card.position < marker.position)
      break
    if (card.content.kind === 'agentMessage' && !card.content.echo) {
      count += card.content.text.split('\n').filter(line => line.trim()).length
      if (card.id === marker.id && marker.content.kind === 'agentMessage')
        count -= marker.content.text.split('\n').filter(line => line.trim()).length
    }
  }

  return Math.max(0, count)
})

async function jumpToPrompt(key: string) {
  follow.value = false
  pausePending.value = false
  await nextTick()
  const item = conversation.value?.querySelector<HTMLElement>(`[data-prompt="${CSS.escape(key)}"]`)
  if (item) {
    item.focus({ preventScroll: true })
    // The panel stays interactive. A later selection or Latest messages must
    // take effect immediately without competing with a pending scroll animation.
    item.scrollIntoView({ block: 'start', behavior: 'instant' })
  }
}

// Chase only small increments of a live reply. Opening a conversation, resizing
// the keyboard and explicitly returning to the tail still pin it immediately.
let motion = 0

function easeTail(el: HTMLElement) {
  cancelAnimationFrame(motion)
  const from = el.scrollTop
  const to = el.scrollHeight - el.clientHeight
  const start = performance.now()

  function frame(now: number) {
    if (!follow.value || scroller.value !== el || el.scrollTop < lastTop - 1)
      return
    const t = Math.max(0, Math.min(1, (now - start) / 160))
    setScroll(el, from + (to - from) * (1 - (1 - t) ** 3))
    if (t < 1)
      motion = requestAnimationFrame(frame)
  }

  motion = requestAnimationFrame(frame)
}

onBeforeUnmount(() => cancelAnimationFrame(motion))

function setScroll(el: HTMLElement, top: number) {
  // The pause timer can fire between frames or as the next scroll starts.
  // Even writing the current position cancels a keyboard scroll in WebKit.
  if (top !== el.scrollTop)
    el.scrollTop = top

  assigned = el.scrollTop
  lastTop = assigned
}

// Keep the previous scroll range available until layout settles. A plan
// folding, a streamed block being replaced or a shrinking composer can
// otherwise clamp scrollTop before a return to the bottom is delivered.
function measureScrollExtent(el: HTMLElement) {
  if (!scrollExtent.value || !conversation.value)
    return

  const end = Math.max(0, conversation.value.offsetHeight - el.clientHeight)
  scrollExtent.value.style.height = `calc(100% + ${end}px)`
}

// Runs after layout and before paint, so following never shows an intermediate frame.
function stick(ease = false) {
  const el = scroller.value
  if (!el)
    return

  cancelAnimationFrame(motion)
  measureScrollExtent(el)
  if (follow.value && el.scrollHeight - el.clientHeight > el.scrollTop + 1
    && el.contains(document.activeElement) && document.activeElement?.closest('cairn-html-preview')) {
    follow.value = false
    void retainReadingPosition('pause')
    return
  }

  if (follow.value) {
    const growth = el.scrollHeight - el.clientHeight - el.scrollTop
    if (ease && streaming.value && growth > 2 && growth < 160 && !matchMedia('(prefers-reduced-motion: reduce)').matches)
      easeTail(el)
    else
      setScroll(el, el.scrollHeight)
  }
}

watch([scroller, conversation], ([element, content]) => {
  resizeObserver?.disconnect()
  if (!element)
    return
  follow.value = props.position?.follow ?? true
  stick()
  if (!follow.value && props.position)
    setScroll(element, props.position.top)

  // A reader who left older messages open keeps reading there.
  reading.value = !follow.value
  resizeObserver = new ResizeObserver((changes) => {
    // Layout can change after the reader moves but before the scroll event.
    // Check both a move away from the end and a return to the previous end
    // before recording the new scroll range.
    updateFollowing(element)
    stick(changes.every(change => change.target === content))
    measureEnd()
    schedulePaging()
  })
  resizeObserver.observe(element)
  if (content)
    resizeObserver.observe(content)
  schedulePaging()
  arrivals?.disconnect()
  if (content)
    observeArrivals(content)
})

// Keep the cached rows readable until the server confirms the whole backlog.
// Vue preserves keyed messages, including a pending send becoming its delivered copy.
watch(() => props.synced, async (synced) => {
  const content = conversation.value
  const area = scroller.value
  if (!synced || !content || !area || !follow.value || reducedMotion())
    return

  updateFollowing(area)
  if (!follow.value)
    return

  // A pending steer can sit below new replies, even as it becomes delivered.
  const pending = new Set(content.querySelectorAll(':scope > [data-sending]'))
  const cached = new Set(content.querySelectorAll(':scope > .chat-message'))
  await nextTick()
  if (conversation.value !== content || !follow.value || document.hidden)
    return

  // Pin before measuring. A recent window may have replaced every cached row.
  stick()
  if (!follow.value)
    return

  const viewport = area.getBoundingClientRect()
  const messages: Element[] = []
  for (let row = content.lastElementChild; row; row = row.previousElementSibling) {
    if (!row.classList.contains('chat-message') || row.hasAttribute('data-sending') || pending.has(row))
      continue
    if (cached.has(row))
      break
    const box = row.getBoundingClientRect()
    if (box.bottom <= viewport.top)
      break
    if (box.top < viewport.bottom)
      messages.push(row)
  }

  revealMessages(messages)
})

// Live arrivals stay separate from the one-time catch-up above.
const liveMoments = useLiveMoments()
const restoringMotion = useRestoringMotion()
let arrivalsFrom = 0
watch(() => props.cacheKey, () => arrivalsFrom = Date.now() + 700, { immediate: true })

// A message sent in this conversation flies from the composer to its place instead of arriving.
// It is measured once following has pinned the end, where the reader will see it land.
function flies(row: HTMLElement) {
  const id = row.dataset.messageId
  const launched = id ? flightOf(id) : null
  if (!launched)
    return false

  stick()
  const distance = launched.top - row.getBoundingClientRect().top
  if (distance <= 0)
    return false

  const { keyframes, options } = flight(distance)
  row.animate(keyframes, options).currentTime = launched.elapsed
  return true
}

// Unfolding can replace the group itself when its first call changes. The
// observer runs before nextTick, even if the group is the last visible row.
let unfoldingHistory = false
watch(() => props.events, (current, previous) => {
  if (current.length <= previous.length || !previous.some(event => event.type === FOLDED_ACTIVITY))
    return

  const remaining = new Set(current.filter(event => event.type === FOLDED_ACTIVITY).map(event => event.id))
  if (!previous.some(event => event.type === FOLDED_ACTIVITY && !remaining.has(event.id)))
    return

  unfoldingHistory = true
  void nextTick(() => {
    unfoldingHistory = false
  })
})

function observeArrivals(content: HTMLElement) {
  arrivals = new MutationObserver((records) => {
    if (Date.now() < arrivalsFrom || props.loading || prependPending || !liveMoments())
      return
    for (const record of records) {
      for (const node of record.addedNodes) {
        if (!(node instanceof HTMLElement) || node.classList.contains('working-slot') || node.hasAttribute('data-settled-row'))
          continue
        if (unfoldingHistory && node.classList.contains('agent-actions'))
          continue
        // Only the end of the conversation grows live.
        let next = node.nextElementSibling
        while (next && (next.classList.contains('working-slot') || next.classList.contains('activity-working') || next.matches('[role="status"]')))
          next = next.nextElementSibling
        if (next || flies(node))
          continue
        node.animate(ARRIVAL.keyframes, ARRIVAL.options)
      }
    }
  })
  arrivals.observe(content, { childList: true })
}

onBeforeUnmount(() => {
  void finishPause()
  savePosition()
  resizeObserver?.disconnect()
  arrivals?.disconnect()
  cancelIdle(settling)
  clearTimeout(scrollEnd)
  cancelInputExpiry()
  if (pagingFrame !== undefined)
    cancelAnimationFrame(pagingFrame)
})

// Feed rows and Markdown blocks are in document order. Avoid measuring
// every loaded row when looking for the first one intersecting the view.
function firstVisibleChild(parent: Element | null | undefined, viewportTop: number) {
  if (!parent)
    return
  const children = parent.children
  let start = 0
  let end = children.length
  while (start < end) {
    const middle = Math.floor((start + end) / 2)
    if (children[middle]!.getBoundingClientRect().bottom <= viewportTop)
      start = middle + 1
    else
      end = middle
  }

  return children[start]
}

// Use layout coordinates so an arrival animation cannot look like scrolling.
function anchorOffset(anchor: HTMLElement, top: number, bottom: boolean) {
  // Chromium reports zero offsetTop for a line break. If only wrapped
  // text follows the last inline element, its bottom marks the start of
  // that text even as an earlier image loads.
  if (anchor instanceof HTMLBRElement)
    return anchor.getBoundingClientRect().top
  if (anchor instanceof HTMLParagraphElement && anchor.lastElementChild)
    return anchor.lastElementChild.getBoundingClientRect().bottom

  let offset = anchor.offsetTop - top
  if (bottom)
    offset += anchor.offsetHeight
  for (let parent = anchor.offsetParent; parent instanceof HTMLElement; parent = parent.offsetParent)
    offset += parent.offsetTop
  return offset
}

function canAnchorTo(block: HTMLElement, scroller: HTMLElement) {
  for (let ancestor: HTMLElement | null = block; ancestor; ancestor = ancestor.parentElement) {
    if (getComputedStyle(ancestor).overflowAnchor !== 'auto')
      return false
    if (ancestor === scroller)
      return true
  }

  return false
}

// As Android's canScrollForward: a resize can leave nothing below without a scroll event.
function measureEnd() {
  const el = scroller.value
  if (!el)
    return
  const top = el.scrollTop
  const height = el.scrollHeight
  const end = height - el.clientHeight
  atEnd.value = end - top < 2
  if (follow.value) {
    pausedEnd = undefined
    return
  }

  const viewport = el.getBoundingClientRect()
  const viewportTop = viewport.top
  const row = firstVisibleChild(conversation.value, viewportTop)
  // A reply may contain several Markdown and JSON sections. Walk the
  // visible section down to the paragraph, table row or list item.
  let first = row
  while (first?.matches('article, section, div, table, thead, tbody, tfoot, ul, ol, li, blockquote, p')) {
    const child = firstVisibleChild(first, viewportTop)
    if (!child)
      break
    first = child
  }

  // If a preview between the old and new viewport tops changes height,
  // the browser anchors to the text after it. Remember the blocks we can
  // scroll into, stopping at the bottom of the visible area.
  const visible = new Map<HTMLElement, number>()
  for (let block = first; block && block !== conversation.value; block = block.parentElement ?? undefined) {
    for (let next = block.nextElementSibling; next; next = next.nextElementSibling) {
      if (next.getBoundingClientRect().top >= viewport.bottom)
        break
      if (next instanceof HTMLElement)
        visible.set(next, anchorOffset(next, top, false))
    }
  }

  // Markdown replaces changed blocks, including the whole table when a
  // row arrives. A later paragraph can move into the space left by a
  // removed block, so keep references above it and on the message itself.
  const previous = first?.closest('.markdown > *')?.previousElementSibling
  const anchors = []
  for (const element of [first, previous, row]) {
    if (!(element instanceof HTMLElement) || !row?.contains(element))
      continue
    const bottom = element === previous
    anchors.push({
      element,
      offset: anchorOffset(element, top, bottom),
      bottom,
      height: element.offsetHeight,
    })
  }

  // A scrollend can advance lastTop before the corresponding scroll event.
  // Keep the starting position and the anchors from the same layout together.
  pausedEnd = {
    width: el.clientWidth,
    top,
    height,
    end,
    firstBottom: (anchors[0]?.element.getBoundingClientRect().bottom ?? viewportTop) - viewportTop,
    visible,
    anchors,
  }
}

// A plan folding or an outcome appearing can move text without a gesture.
// Read pending movement in the old DOM. After Vue patches the feed, only
// compare subsequent scrolls with the new layout.
watch([entries, visibleOutcome], async () => {
  const el = scroller.value
  if (!el || follow.value)
    return

  updateFollowing(el)
  pausedEnd = undefined
  await nextTick()
  if (el === scroller.value && !follow.value) {
    lastTop = el.scrollTop
    measureEnd()
  }
})

function savePosition() {
  if (scroller.value)
    emit('position', { top: scroller.value.scrollTop, follow: follow.value }, props.cacheKey)
}

async function followLatest() {
  pausePending.value = false
  follow.value = true
  // Pin against the deferred row heights that the next scroll will see.
  await nextTick()
  stick()
  savePosition()
}

function loadOlder() {
  if (!props.more || props.loading || props.loadingOlder || prependPending)
    return
  prependPending = true
  emit('load')
}

watch([() => props.events, () => props.loadingOlder], () => {
  if (!props.loadingOlder && prependPending)
    return retainReadingPosition('prepend')
})

async function retainReadingPosition(change: 'pause' | 'prepend') {
  // Pausing replaces estimated row heights above the reader. A large prepend can
  // also suppress native anchoring. Correct only the movement the browser missed.
  // Measure just before rendering: the reader may have scrolled during the request.
  const el = scroller.value
  if (change === 'prepend' && el)
    updateFollowing(el)

  let anchor: {
    height: number
    top: number
    element?: Element
    offset: number
  } | undefined
  if (el && !follow.value) {
    // A deferred row behind the floating header can shrink as soon as we pause.
    // Anchor to the first row in the readable part of the scrollport.
    const inset = Number.parseFloat(getComputedStyle(el).scrollPaddingTop) || 0
    const element = firstVisibleChild(conversation.value, el.getBoundingClientRect().top + inset)
    anchor = {
      height: el.scrollHeight,
      top: el.scrollTop,
      element,
      offset: element?.getBoundingClientRect().top ?? 0,
    }
  }

  // A tab switch can unmount the feed in this tick. Measure its rows while
  // they are still connected. A prepend needs Vue to render the new rows first.
  if (change === 'pause')
    conversation.value?.classList.remove('defer-layout')
  else
    await nextTick()
  if (el && anchor && (change === 'pause' || !props.olderError)) {
    // Deferred rows can be enabled and measured again between observer
    // callbacks. Release the temporary range before restoring the anchor.
    measureScrollExtent(el)
    const top = anchor.element?.isConnected
      ? el.scrollTop + anchor.element.getBoundingClientRect().top - anchor.offset
      : anchor.top + el.scrollHeight - anchor.height
    setScroll(el, top)
    measureEnd()
  }

  if (change === 'prepend')
    prependPending = false
  savePosition()
  schedulePaging()
}

function schedulePaging() {
  if (pagingFrame !== undefined)
    return
  pagingFrame = requestAnimationFrame(() => {
    pagingFrame = undefined
    const el = scroller.value
    if (!el || el.clientHeight === 0)
      return
    atStart.value = el.scrollTop < 1
    // Pages can fold into only a few rows. Following new output is independent from history.
    const buffer = settled.value || reading.value ? 3 * el.clientHeight : el.clientHeight
    if (!pausePending.value && el.scrollTop < buffer && !props.olderError)
      loadOlder()
  })
}

watch([entries, settled, () => props.more, () => props.loading, () => props.olderError], schedulePaging, { flush: 'post' })

// A passage selected in one agent reply can be asked about, beside the running reply.
function replyCount(entry: Extract<ActivityEntry, { kind: 'message' }>) {
  const [start, end] = entry.replyEventIds ?? []
  const prefix = `event:${entry.itemId}:`
  const anchored = start && end
    ? Object.entries(props.sideQuestions ?? {}).reduce((count, [key, value]) => {
        const id = Number(key.startsWith(prefix) ? key.slice(prefix.length) : NaN)
        return count + (id >= start && id <= end ? value : 0)
      }, 0)
    : 0
  return anchored
    + (props.sideQuestions?.[`item:${entry.itemId}`] ?? 0)
}

const selection = ref<{
  itemId: string
  replyEventId: number | null
  quote: string
  top: number
  left: number
} | null>(null)
let selectionTimer: ReturnType<typeof setTimeout> | undefined

function selectedPassage() {
  const current = document.getSelection()
  if (!props.canAsk || !current || current.isCollapsed || !current.rangeCount)
    return null
  const reply = (node: Node | null) => (node instanceof Element ? node : node?.parentElement)?.closest<HTMLElement>('[data-item-id]')
  const start = reply(current.anchorNode)
  if (!start || start !== reply(current.focusNode) || !conversation.value?.contains(start))
    return null
  // Cut by code point, as the server counts, never inside an emoji.
  const quote = Array.from(current.toString().trim()).slice(0, 4000).join('')
  const rect = current.getRangeAt(0).getBoundingClientRect()
  if (!quote || !rect.width)
    return null
  return {
    itemId: start.dataset.itemId!,
    replyEventId: Number(start.dataset.replyEventId) || null,
    quote,
    top: Math.max(8, rect.top - 44),
    left: Math.min(window.innerWidth - 8, Math.max(8, rect.left + rect.width / 2)),
  }
}

function selectionChanged() {
  clearTimeout(selectionTimer)
  // Touch selection handles fire many changes; wait until the selection settles.
  selectionTimer = setTimeout(() => selection.value = selectedPassage(), 200)
}

function askSelection() {
  const current = selection.value
  if (!current)
    return
  selection.value = null
  emit('ask', { itemId: current.itemId, replyEventId: current.replyEventId, quote: current.quote })
}

onMounted(() => document.addEventListener('selectionchange', selectionChanged))
onBeforeUnmount(() => {
  document.removeEventListener('selectionchange', selectionChanged)
  clearTimeout(selectionTimer)
})
watch(() => props.canAsk, () => selectionChanged())

function finishPause() {
  // A new gesture may already have moved the viewport when the preceding
  // scrollend arrives, or when navigation saves the feed before its next frame.
  const wasFollowing = follow.value
  if (scroller.value)
    updateFollowing(scroller.value)
  if (!wasFollowing && follow.value)
    savePosition()

  if (!pausePending.value)
    return
  pausePending.value = false
  if (!follow.value)
    return retainReadingPosition('pause')
}

// A route change saves the reading offset synchronously. Finish measuring before
// switching away even if the reader scrolled just before selecting another chat.
onBeforeRouteUpdate(finishPause)
onBeforeRouteLeave(finishPause)

// Capture before the live history listeners persist the position on page hide.
function finishHiddenPause() {
  if (document.hidden)
    void finishPause()
}

onMounted(() => {
  window.addEventListener('pagehide', finishPause, true)
  document.addEventListener('visibilitychange', finishHiddenPause, true)
})
onBeforeUnmount(() => {
  window.removeEventListener('pagehide', finishPause, true)
  document.removeEventListener('visibilitychange', finishHiddenPause, true)
})

// The reader can reach the old end before or after a composer resize,
// then receive more output before the browser delivers the scroll event.
function reachedPausedEnd(el: HTMLElement, top: number, height: number, tolerance: number) {
  if (!pausedEnd)
    return false

  const end = pausedEnd.end

  // Rewrapping can move both the text and the scroll offset without a
  // gesture. Only the current end is meaningful after a width change.
  if (pausedEnd.width !== el.clientWidth)
    return false

  // The composer can resize before or after a preview above the reader.
  // Native anchoring can then put a completed return on either side of
  // the old limit. Check the text below unless we hit that limit exactly.
  const resized = pausedEnd.height - end !== el.clientHeight
  const atPreviousEnd = top > pausedEnd.top && Math.abs(top - end) <= 1
  if (resized && top <= pausedEnd.top && inputDirection !== 'down')
    return false
  if (resized && atPreviousEnd) {
    if (inputDirection === 'down')
      return true
    // A preview can push the browser to the old limit before delivering
    // metadata. If the text stayed put, keep the reader paused.
    const anchor = pausedEnd.anchors.find(({ element }) => element.isConnected)
    return !anchor || Math.abs(anchor.offset - anchorOffset(anchor.element, top, anchor.bottom)) > 1
  }

  // Prefer the visible text. After replacement an unchanged edge just
  // above it still identifies native anchoring. If the browser moved past
  // the old end, the edge measures how far the reader actually scrolled.
  const first = pausedEnd.anchors[0]
  if (first?.element.isConnected && top !== pausedEnd.top) {
    const viewport = el.getBoundingClientRect()
    const firstShrank = first.height > first.element.offsetHeight
    for (const [element, offset] of pausedEnd.visible) {
      if (!element.isConnected)
        continue
      const bounds = element.getBoundingClientRect()
      if (bounds.bottom <= viewport.top)
        continue
      if (bounds.top > viewport.top) {
        // A return can land in a margin after a shrinking preview.
        // Use the text below it when anchoring is enabled, the viewport
        // size is stable, and the movement clears the old preview.
        const pastPreview = top - pausedEnd.top > pausedEnd.firstBottom
        if (resized || !pastPreview || bounds.top >= viewport.bottom)
          break
        const previous = element.previousElementSibling
        if (!previous || previous.getBoundingClientRect().bottom > viewport.top)
          break
        // The shrinking block can be below the old first line. In that case
        // the first line measures only part of the gesture. Accept an exact
        // return measured by the line just beyond the gap.
        const travelled = offset - anchorOffset(element, top, false)
        const crossedShrink = travelled > top - pausedEnd.top + 1
        if (crossedShrink && Math.abs(end - pausedEnd.top - travelled) <= 1)
          return true
        if (!firstShrank || !canAnchorTo(element, el))
          break
      }

      const progress = offset - anchorOffset(element, top, false)
      // When the preview straddling the top shrinks, the next paragraph
      // can move much farther than the reader. A short step can look like
      // a near return. Require an exact match or check the leading edge.
      if (firstShrank) {
        if (atPreviousEnd)
          break
        return progress > 1 && Math.abs(end - pausedEnd.top - progress) <= 1
      }

      return progress > 1 && end - pausedEnd.top - progress <= tolerance
    }
  }

  for (const anchor of pausedEnd.anchors) {
    const { element, offset, bottom } = anchor
    if (!element.isConnected)
      continue
    const progress = offset - anchorOffset(element, top, bottom)
    if (bottom && Math.abs(progress) <= 1)
      return false
    if (anchor !== first && !(bottom && top > end + 1))
      return atPreviousEnd

    // A reflow can redistribute a table's height across its rows. If the
    // reference itself resized, its shift no longer measures the gesture.
    if (anchor.height !== element.offsetHeight && atPreviousEnd)
      return Math.abs(progress) > 1

    const remaining = end - pausedEnd.top - progress
    return progress > 1 && remaining <= tolerance
  }

  // Streaming can replace the whole message. Matching height and offset
  // changes remain consistent with native anchoring.
  const movement = top - pausedEnd.top
  const growth = height - pausedEnd.height
  return movement > 0 && top >= end - 1 && Math.abs(movement - growth) > 1
}

function cancelInputExpiry() {
  clearTimeout(inputExpiry)
  cancelAnimationFrame(inputFrame)
}

// A native adjustment and a deliberate return can both land exactly at
// the previous end. Keep input direction through the current gesture.
function noteDirection(direction?: 'up' | 'down', wheel = false) {
  cancelInputExpiry()
  inputDirection = follow.value ? undefined : direction
  if (!inputDirection)
    return

  // A nested control may consume the gesture. Keep the normal grace period
  // for keyboard and touch. A wheel scroll can arrive after a slow layout,
  // so let WebKit deliver a frame before starting its expiry timer.
  const expire = () => {
    inputExpiry = setTimeout(() => inputDirection = undefined, 150)
  }

  if (wheel)
    inputFrame = requestAnimationFrame(() => { inputFrame = requestAnimationFrame(expire) })
  else
    expire()
}

function scrollWheel(event: WheelEvent) {
  if (!event.ctrlKey && event.deltaY)
    noteDirection(event.deltaY < 0 ? 'up' : 'down', true)
}

function scrollKey(event: KeyboardEvent) {
  if (event.defaultPrevented)
    return
  // WebKit can deliver scrollend partway through Home. Measuring deferred rows
  // then cancels the rest of the jump. Leave editors and nested controls alone.
  const feed = scroller.value
  const onFeed = event.target === feed || (event.target instanceof HTMLElement && event.target.hasAttribute('data-item-id'))
  if (feed && onFeed && event.key === 'Home' && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
    event.preventDefault()
    cancelAnimationFrame(motion)
    noteDirection('up')
    feed.scrollTo({ top: 0, behavior: 'instant' })
    return
  }

  if (['ArrowUp', 'PageUp', 'Home'].includes(event.key))
    noteDirection('up')
  else if (['ArrowDown', 'PageDown', 'End'].includes(event.key))
    noteDirection('down')
  else if (event.key === ' ')
    noteDirection(event.shiftKey ? 'up' : 'down')
}

function touchScroll(event: TouchEvent) {
  const y = event.touches.length === 1 ? event.touches[0]?.clientY : undefined
  if (event.type === 'touchmove' && y !== undefined && touchY !== undefined && y !== touchY)
    noteDirection(y > touchY ? 'up' : 'down')
  touchY = y
}

function scrollFinished() {
  void finishPause()
  noteDirection()
}

// A growing preview can move scrollTop down without moving the text.
// If the queue clears in the same frame the reader can be near the new
// end, even while scrolling away from it.
function movedTowardEnd(top: number) {
  if (top <= lastTop)
    return false
  if (inputDirection === 'down' || !pausedEnd)
    return true

  const anchor = pausedEnd.anchors.find(({ element }) => element.isConnected)
  return !anchor || anchorOffset(anchor.element, top, anchor.bottom) < anchor.offset
}

// As on Android, scrolling up pauses following and scrolling back to the end resumes it.
// Positions the feed sets itself, and the browser's anchoring, change neither.
function updateFollowing(el: HTMLElement) {
  const top = el.scrollTop
  const height = el.scrollHeight
  const own = assigned !== undefined && Math.abs(top - assigned) < 1
  assigned = undefined
  if (!own) {
    const bottom = top + el.clientHeight
    // The spacer holds the old range through layout. A growing viewport
    // can already show the last reply before that range is released.
    const contentHeight = conversation.value?.offsetHeight ?? height
    const gap = contentHeight - bottom
    const nearEnd = gap <= followThreshold

    // The previous range is still scrollable, even if the composer grew
    // and the reply shrank together. A height comparison could hide an upward scroll.
    const movedUp = top < lastTop - 1

    // A smooth jump to an older reply starts near the end and moves away from it.
    const returned = !follow.value && reachedPausedEnd(el, top, height, nearEnd ? 1 : followThreshold)
    if (inputDirection !== 'up' && ((nearEnd && movedTowardEnd(top)) || returned)) {
      pausePending.value = false
      follow.value = true

      // Equal changes above and below can leave the total height unchanged.
      // No resize will pin this return. Leave an ordinary near-end keyboard
      // scroll alone so the browser can finish the gesture.
      if (returned && gap >= 2) {
        stick()
        return
      }
    }
    else if (!nearEnd && movedUp) {
      if (follow.value) {
        follow.value = false
        pausePending.value = true
      }

      reading.value = true
    }
  }

  lastTop = top
}

// A preview can resize and the composer can move before either scroll
// or resize is delivered. Read the gesture before a failed preview is
// removed, and checkpoint native anchoring when a preview loads.
function mediaChanged(event: Event) {
  const el = scroller.value
  if (!el || follow.value || !(event.target instanceof HTMLImageElement || event.target instanceof HTMLVideoElement))
    return

  updateFollowing(el)
  measureEnd()
  if (follow.value)
    savePosition()
}

function scrolled() {
  const el = scroller.value
  if (!el)
    return
  if (selection.value)
    selectionChanged()
  updateFollowing(el)
  measureEnd()
  // Another gesture while already paused can update only the overlay.
  if (!scrolling.value)
    refreshTimeContext()
  scrolling.value = true
  cancelInputExpiry()
  clearTimeout(scrollEnd)
  scrollEnd = setTimeout(() => {
    scrolling.value = false
    // A gap between frames can outlast this timer. Correcting the anchor then
    // cancels Home in WebKit. Only infer completion without native scrollend.
    if (!('onscrollend' in el))
      scrollFinished()
  }, 150)
  schedulePaging()
  savePosition()
}

let fullscreenReturnFocus: HTMLElement | null = null

async function enterFullscreen() {
  fullscreenReturnFocus = document.activeElement as HTMLElement | null
  viewer.value?.showModal()
  fullscreen.value = true
  await nextTick()
  fullscreenButton.value?.focus()
  stick()
}

async function exitFullscreen() {
  fullscreen.value = false
  await nextTick()
  viewer.value?.close()
  // WebKit releases the dialog's inert state on the next rendering frame.
  await new Promise(requestAnimationFrame)
  if (fullscreenButton.value?.getClientRects().length)
    fullscreenButton.value.focus()
  else
    fullscreenReturnFocus?.focus()
}

/** Brings a reply into view, as when following a side question back to it. */
function reveal(reference: { itemId: string, replyEventId: number | null }) {
  const candidates = conversation.value?.querySelectorAll<HTMLElement>(`[data-item-id="${CSS.escape(reference.itemId)}"]`)
  const reply = Array.from(candidates ?? []).find((candidate) => {
    if (!reference.replyEventId)
      return true
    const [start, end] = (candidate.dataset.replyEvents ?? '').split(' ').map(Number)
    return start !== undefined && end !== undefined && reference.replyEventId >= start && reference.replyEventId <= end
  })
  if (!reply)
    return false
  follow.value = false
  pausePending.value = false
  // The closing drawer restores its opener first. Focus the linked reply afterwards.
  void nextTick(() => {
    reply.focus({ preventScroll: true })
    // Measuring deferred replies can shorten the conversation. Release the old
    // range before jumping so a later clamp cannot cancel WebKit's smooth scroll.
    if (scroller.value) {
      measureScrollExtent(scroller.value)
      assigned = scroller.value.scrollTop
      lastTop = assigned
    }

    reply.scrollIntoView({ block: 'center', behavior: 'smooth' })
  })
  reply.classList.add('side-question-target')
  setTimeout(() => reply.classList.remove('side-question-target'), 1600)
  return true
}

onBeforeUnmount(() => viewer.value?.close())
defineExpose({
  reveal,
  teams,
  subagents,
  plan,
  fullscreen,
  fullscreenButton,
  prompts,
  jumpToPrompt,
  loadOlder,
  openFiles: (id = '') => { artifactViewer.value = id },
  closeFiles: () => { artifactViewer.value = null },
  filesOpen: computed(() => artifactViewer.value !== null),
  enterFullscreen,
  followLatest,
})
</script>

<template>
  <div class="activity-mount flex flex-1 min-h-0 flex-col">
    <Teleport to="body">
      <dialog
        ref="viewer"
        class="activity-fullscreen fixed [inset:0] w-full max-w-none h-dvh max-h-none border-0 bg-raised text-ink p-0 m-0"
        aria-label="Fullscreen activity"
        @cancel.prevent="exitFullscreen"
      >
        <div ref="fullscreenHost" :class="{ 'restoring-motion': restoringMotion }" class="activity-fullscreen-host h-full rounded-none" />
      </dialog>
    </Teleport>
    <Teleport :to="fullscreenHost || 'body'" :disabled="!fullscreen">
      <section class="activity-feed flex flex-1 min-h-0 min-w-0 flex-col overflow-hidden bg-transparent" :class="{ 'is-fullscreen': fullscreen }" aria-label="Conversation">
        <slot name="announcements" />
        <header v-if="!compactToolbar || fullscreen" :class="chat ? ['py-0! phone:py-0!', { 'phone:hidden!': !fullscreen }] : ''" class="activity-toolbar flex justify-between items-center gap-4.5 bg-transparent shrink-0 phone:gap-2.5 phone:flex-wrap px-6 py-[17px] phone:px-[15px] phone:py-[13px]">
          <div v-if="!chat" class="activity-toolbar-title flex items-center gap-[11px] font-semibold text-sm min-w-0 phone:[flex:1_1_160px]">
            <span class="activity-presence w-[7px] h-[7px] rounded-full bg-[light-dark(#8e8baa,_var(--dark-accent-surface))] shrink-0" :class="{ live: active && !suspended }" /><span>{{ active && suspended ? exclusiveSuspensionLabel : fullscreen ? task : chat ? (active ? 'Working' : 'Conversation') : 'Agent activity' }}</span>
          </div>
          <div class="activity-toolbar-controls ml-auto flex items-center gap-5 shrink-0 phone:flex-1 phone:justify-end phone:gap-4">
            <button
              v-if="chat"
              :class="iconButton"
              aria-label="Conversation panel"
              :aria-expanded="panelOpen"
              @click="emit('togglePanel', $event.currentTarget as HTMLElement)"
            >
              <Icon :name="PanelRight" />
            </button>
            <button v-else-if="deliverables?.length" class="rounded-md px-2 py-2 text-xs text-muted hover:bg-hover hover:text-ink" @click="artifactViewer = ''">
              Files · {{ latestArtifacts(deliverables).length }}
            </button>
            <button
              ref="fullscreenButton"
              :class="twMerge(iconButton, 'icon-button')"
              :aria-label="fullscreen ? 'Exit fullscreen' : 'Open activity fullscreen'"
              @click="fullscreen ? exitFullscreen() : enterFullscreen()"
            >
              <Icon v-if="fullscreen" :name="Minimize2" :size="19" /><Icon v-else :name="Maximize2" :size="19" />
            </button>
          </div>
        </header>
        <div class="relative flex flex-1 min-h-0 flex-col">
          <div v-if="olderError || (loadingOlder && atStart && reading)" role="status" class="absolute top-[calc(var(--chat-head,0px)+8px)] left-1/2 -translate-x-1/2 z-10 flex items-center gap-2 rounded-card bg-raised px-3 py-2 text-xs shadow-md max-w-[90%]">
            <template v-if="olderError">
              <span class="text-danger">{{ olderError }}</span>
              <UiButton class="text-xs" :disabled="loadingOlder" @click="loadOlder">
                Retry
              </UiButton>
            </template>
            <span v-else>Loading history…</span>
          </div>
          <!-- While following, the feed pins the end. Native anchoring could also move
               scrollTop upward as an older row shrinks and a new reply arrives. -->
          <div
            ref="scroller"
            :class="{ '[overflow-anchor:none]': follow }"
            class="activity-scroll relative flex flex-col flex-1 scroll-pb-[var(--dock-overlap,0px)] min-h-0 overflow-auto overscroll-contain will-change-scroll [scrollbar-width:thin] [scrollbar-color:var(--color-control)_transparent] focus-visible:outline-2 focus-visible:outline-offset-[-3px] focus-visible:outline-accent"
            tabindex="0"
            role="region"
            aria-label="Activity output"
            @error.capture="mediaChanged"
            @load.capture="mediaChanged"
            @loadedmetadata.capture="mediaChanged"
            @wheel.passive="scrollWheel"
            @keydown="scrollKey"
            @touchstart.passive="touchScroll"
            @touchmove.passive="touchScroll"
            @pointerdown="noteDirection()"
            @scroll="scrolled"
            @scrollend="scrollFinished"
          >
            <div
              ref="scrollExtent"
              aria-hidden="true"
              class="pointer-events-none absolute top-0 left-0 w-px [overflow-anchor:none]"
            />
            <!-- As on Android, a short conversation starts at the top, where its reply is written; a
                 run's short activity sits at the bottom, next to the latest step. -->
            <div ref="conversation" :class="{ 'mt-auto': !chat, 'defer-layout': follow || pausePending }" class="activity-conversation w-full max-w-205 pt-5 pb-[calc(var(--dock-overlap,0px)+1.75rem)] px-9 mx-auto my-0 phone:px-4 phone:pt-6 phone:pb-[calc(var(--dock-overlap,0px)+1.5rem)]">
              <ActivityRows v-slot="{ messageTimes }" :time-context="timeContext">
                <template v-for="entry in entries" :key="entryKey(entry)">
                  <div v-if="entry.kind === 'deliverables'" class="my-3" :data-settled-row="newRail(entry.files) ? undefined : ''">
                    <ArtifactRail :items="entry.files" :published="publications.added" @open="artifactViewer = $event.id" />
                  </div>
                  <!-- Conversations and runs follow the Android reader: a tonal bubble for you, plain text for the agent. -->
                  <!-- As on Android, attachments sit above the bubble, right-aligned and outside it. -->
                  <article
                    v-else-if="entry.kind === 'message' && entry.role === 'user'"
                    class="activity-message chat-message ml-auto! my-3 flex w-fit max-w-[90%] flex-col items-end gap-1.5"
                    :data-message-id="entry.messageId"
                    :data-sending="entry.delivery != null ? '' : undefined"
                    :data-prompt="entryKey(entry)"
                    tabindex="-1"
                  >
                    <span class="sr-only">You</span>
                    <MessageAttachments v-if="entry.attachments?.length" :attachments="entry.attachments" />
                    <div :class="entry.text ? 'user-bubble w-fit max-w-full rounded-card rounded-br-sm bg-variant px-4 py-3' : 'contents'">
                      <SentReview v-if="entry.text" :text="entry.text">
                        <p class="ml-auto w-fit max-w-full whitespace-pre-wrap text-lg leading-normal">
                          <template v-for="(segment, index) in mentionSegments(entry.text, skillNames)" :key="index">
                            <span
                              v-if="segment.skill"
                              class="rounded bg-accent/12 px-0.5 font-medium text-accent"
                              :title="`Skill ${segment.skill}`"
                              v-text="segment.text"
                            /><span v-else v-text="segment.text" />
                          </template>
                        </p>
                      </SentReview>
                      <p v-delivery-caption="entry.delivery != null" class="flex items-center justify-end gap-2 text-2xs text-muted" :class="entry.text ? 'mt-1.5! mb-0!' : 'm-0!'">
                        <span v-if="entry.plan" class="inline-flex items-center gap-1 font-semibold text-accent" title="Plan turn: the agent explores and proposes without changing anything"><Icon :name="NotebookPen" :size="12" />Plan</span>
                        <span v-if="entry.delivery != null" role="status" class="mr-auto inline-flex items-center gap-1.5 font-medium text-accent">
                          <svg
                            aria-hidden="true"
                            class="size-4 shrink-0"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            stroke-width="2"
                            stroke-linecap="round"
                          >
                            <circle cx="12" cy="12" r="9.5" />
                            <path class="pending-hand" d="M12 6.5V12l3.5 2" />
                          </svg>
                          {{ entry.delivery || 'Pending' }}
                        </span>
                        <span v-else-if="entry.receivedBy" role="status">Received by {{ entry.receivedBy }}</span>
                        <time class="shrink-0" :datetime="messageTimes.format(entry.time).datetime" :title="messageTimes.format(entry.time).title">{{ messageTimes.format(entry.time).label }}</time>
                        <Transition name="delivery">
                          <span v-if="chat && entry.delivery == null" data-testid="message-delivered">
                            <Icon :name="CheckCheck" :size="15" class="text-accent" />
                            <span class="sr-only">Message delivered</span>
                          </span>
                        </Transition>
                      </p>
                    </div>
                    <MessageActions
                      v-if="chat"
                      :reserve="entry.delivery != null && (entry.text ? !!entry.delivery : !!forkSources)"
                      :text="entry.text"
                      :source="forkSources?.get(entry.id)"
                      @fork="emit('fork', $event)"
                    />
                  </article>
                  <article
                    v-else-if="entry.kind === 'message'"
                    class="activity-message chat-message my-3 py-2 rounded-card transition-colors duration-500"
                    :class="visibleOutcome && entry.id === outcomeEntryId ? 'mb-1!' : ''"
                    :tabindex="chat && entry.itemId ? -1 : undefined"
                    :data-item-id="chat ? entry.itemId : undefined"
                    :data-reply-event-id="entry.replyEventIds?.[0]"
                    :data-reply-events="entry.replyEventIds?.join(' ')"
                  >
                    <!-- Its question count comes and goes with the reply's questions: it never changes the line's height, so the conversation does not move. -->
                    <div class="reply-byline mb-1.5! flex items-center gap-2 text-xs text-muted">
                      <span
                        v-if="chat"
                        aria-hidden="true"
                        class="reply-initial"
                        :data-initial="initial(agent)"
                      />
                      <span class="truncate font-semibold text-ink">{{ agent }}<template v-if="entry.via"> · via {{ entry.via }}</template></span>
                      <!-- On phones, the count's 44 px touch target stays clear of the time. -->
                      <span class="reply-time flex shrink-0 items-center gap-3 phone:gap-6">
                        <button
                          v-if="chat && entry.itemId && replyCount(entry)"
                          type="button"
                          class="side-question-count relative -my-1 inline-flex h-5 items-center gap-1 rounded-full bg-accent/10 px-2 text-[11px] leading-none font-medium text-accent after:absolute after:-inset-2 after:content-[''] hover:bg-accent/16 phone:after:-inset-y-3"
                          :aria-label="`Show ${replyCount(entry)} side ${replyCount(entry) === 1 ? 'question' : 'questions'} about this reply`"
                          @click="emit('sideQuestions', { opener: $event.currentTarget as HTMLElement, itemId: entry.itemId, replyEventId: entry.replyEventIds?.[0] ?? null, replyEventIds: entry.replyEventIds ?? [] })"
                        >
                          <Icon :name="MessageSquareQuote" :size="12" />{{ replyCount(entry) }}
                        </button>
                        <time :datetime="messageTimes.format(entry.time).datetime" :title="messageTimes.format(entry.time).title">{{ messageTimes.format(entry.time).label }}</time>
                      </span>
                      <span class="flex-1" />
                      <MessageActions
                        v-if="chat && !entry.delivery"
                        :text="entry.text"
                        :source="forkSources?.get(entry.id)"
                        @fork="emit('fork', $event)"
                      />
                    </div>
                    <ActivityContent
                      :key="chatId"
                      reply
                      :content="entry.text"
                      :streaming="active && entry.streaming"
                      :resolve-artifact="resolveArtifact"
                    />
                  </article>
                  <article v-else-if="entry.kind === 'proposal'" class="activity-proposal my-3 rounded-card border border-line px-4 py-3" data-testid="proposed-plan">
                    <p class="mb-1.5! flex items-center justify-between gap-3 text-2xs text-muted">
                      <span class="inline-flex items-center gap-1.5 font-semibold text-accent"><Icon :name="NotebookPen" :size="14" />Proposed plan</span>
                      <time :datetime="messageTimes.format(entry.time).datetime" :title="messageTimes.format(entry.time).title">{{ messageTimes.format(entry.time).label }}</time>
                    </p>
                    <ActivityContent :content="entry.text" :resolve-artifact="resolveArtifact" />
                    <div v-if="entry.id === implementable" class="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
                      <span class="text-2xs text-muted">Nothing was changed. Implementing starts a turn with the agent’s usual permissions.</span>
                      <UiButton
                        class="text-sm"
                        :disabled="!canImplement"
                        title="Queue an implementation request in this conversation"
                        @click="entry.sourceId && emit('implement', entry.sourceId)"
                      >
                        <Icon :name="Hammer" :size="14" />Implement
                      </UiButton>
                    </div>
                  </article>
                  <ChatNotice v-else-if="entry.kind === 'notice'" :notice="entry.artifact" />
                  <SubagentTeam v-else-if="entry.kind === 'team'" :agents="entry.agents" :active="active" />
                  <PlanCard v-else-if="entry.kind === 'plan'" :plan="entry.plan" :live="entry.id === livePlan && !!plan" />
                  <PlanUpdate v-else-if="entry.kind === 'plan-update'" :change="entry.change" :progress="entry.progress" />
                  <ConversationDivider v-else-if="entry.kind === 'compaction'" :compaction="entry" />
                  <ConversationDivider v-else-if="entry.kind === 'goal'" goal />
                  <ConversationDivider
                    v-else-if="entry.kind === 'expiration'"
                    :current-expiration="environmentExpired && entry.time === (environmentExpiredAt ?? null)"
                  />
                  <ChatWaitCard
                    v-else-if="entry.kind === 'wait'"
                    :wait="entry.wait"
                    :live="wakeup"
                    :read-only="readOnly"
                    @pause="emit('pauseWait')"
                    @resume="emit('resumeWait', $event)"
                  />
                  <AgentActions
                    v-else
                    :artifacts="entry.artifacts"
                    :active="active"
                    :suspended="active && suspended"
                    @anchor="activityGroups.anchor(entry.id, $event.event, $event.sheet)"
                  />
                  <ChatOutcome
                    v-if="visibleOutcome && entry.id === outcomeEntryId"
                    :key="`${visibleOutcome.messageId}:${visibleOutcome.reportedAt}`"
                    :outcome="visibleOutcome"
                    :agent="agent"
                    :time-context="timeContext"
                  />
                </template>
              </ActivityRows>

              <ChatQuotaRecovery
                v-if="chat && chatId"
                :chat-id="chatId"
                :quota="quota"
                :progress="codingAgentSwitch"
                :can-manage="!!canManageAccounts"
                :read-only="readOnly"
                :busy="busy"
                @resume="emit('resumeQuota')"
                @switched="emit('codingAgentSwitched', $event)"
              />

              <ChatOutcome
                v-if="visibleOutcome && !outcomeEntryId"
                :key="`${visibleOutcome.messageId}:${visibleOutcome.reportedAt}`"
                :outcome="visibleOutcome"
                :agent="agent"
                :time-context="timeContext"
              />

              <p v-if="active && suspended" role="status" class="mt-4 mb-0.5 text-xs text-muted">
                {{ exclusiveSuspensionLabel }}. Work resumes automatically when the reservation and other pauses are cleared.
              </p>
              <!-- The indicator opens and closes its own height, so the conversation glides instead of jumping. -->
              <Transition name="working-slot">
                <div v-if="showsWorkingIndicator && !(active && suspended)" class="working-slot">
                  <div class="min-h-0">
                    <div class="activity-working pt-4 pb-0.5">
                      <WorkingIndicator :step="working" :quiet="quietWorking" />
                    </div>
                  </div>
                </div>
              </Transition>
              <div v-if="!chat && !events.length && !active" class="activity-end flex items-center justify-center gap-3 text-muted text-3xs mt-7.5 mb-0.5 mx-0">
                <span />No activity recorded yet<span />
              </div>
            </div>
          </div>
          <!-- An overlay keeps the reading position and the composer still while following is paused. -->
          <Transition
            enter-active-class="transition-opacity duration-180 delay-120"
            leave-active-class="transition-opacity duration-120"
            enter-from-class="opacity-0"
            leave-to-class="opacity-0"
          >
            <button
              v-if="showLatest"
              class="chat-latest absolute bottom-[calc(var(--dock-overlap,0px)+0.5rem)] left-1/2 z-10 grid size-9 -translate-x-1/2 place-items-center rounded-full border border-line bg-raised text-ink shadow-sm transition-opacity hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:size-11"
              :class="scrolling && !latestFocused ? 'pointer-events-none opacity-0 duration-120' : 'duration-180 delay-120'"
              :aria-label="chat ? 'Latest messages' : 'Latest activity'"
              :aria-describedby="chat && unseen ? unseenId : undefined"
              :title="chat ? 'Latest messages' : 'Latest activity'"
              @click="followLatest"
              @focus="latestFocused = true"
              @blur="latestFocused = false"
            >
              <Icon :name="ArrowDown" :size="18" />
              <span v-if="chat && unseen" aria-hidden="true" class="absolute left-[75%] -top-1 rounded-full bg-accent px-1.5 text-xs font-medium tabular-nums text-on-brand">+{{ unseen }}</span>
              <span v-if="chat && unseen" :id="unseenId" class="sr-only">{{ unseen }} new lines</span>
              <span v-else-if="chat && streaming" aria-hidden="true" class="absolute top-0 right-0 size-3 rounded-full border-2 border-raised bg-accent" />
            </button>
          </Transition>
          <button
            v-if="selection"
            type="button"
            class="side-question-selection fixed z-20 inline-flex -translate-x-1/2 items-center gap-1.5 rounded-full border border-line bg-raised px-3 py-1.5 text-xs font-medium text-ink shadow-md hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:min-h-11"
            :style="{ top: `${selection.top}px`, left: `${selection.left}px` }"
            @pointerdown.prevent
            @click="askSelection"
          >
            <Icon :name="MessageSquareQuote" :size="14" />Ask about selection
          </button>
        </div>
      </section>
    </Teleport>
  </div>
  <ArtifactViewer
    v-if="artifactViewer !== null"
    :items="deliverables ?? []"
    :initial="artifactViewer"
    conversation-gallery
    :docked="filesDocked && !fullscreen"
    @beside="emit('fileBeside', $event)"
    @select="artifactViewer = $event"
    @close="artifactViewer = null"
  />
</template>
