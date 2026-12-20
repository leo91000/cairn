<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type {
  Chat,
  ChatDetail,
  ChatMessage,
} from '../../../../packages/contracts/chats'
import type { ResumeExecutionSelection } from '../../../../packages/contracts/generated/typescript/ResumeExecutionSelection'
import type { LiveWait } from '../chat-wait'
import type { CachedHistory } from '../history-cache'
import type { IconName } from '../icons'
import type { ForkProposal } from '../reply-decision'
import type { ResumeReasoningIntent } from '../speeds'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  provide,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { providers } from '../../../../packages/contracts/accounts'
import { latestArtifacts } from '../../../../packages/contracts/artifacts'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { compactChat } from '../../../../packages/contracts/generated/compactChat'
import { createChat } from '../../../../packages/contracts/generated/createChat'
import { deleteChatMessage } from '../../../../packages/contracts/generated/deleteChatMessage'
import { editChatMessage } from '../../../../packages/contracts/generated/editChatMessage'
import { forkChat } from '../../../../packages/contracts/generated/forkChat'
import { resolveChatDelivery } from '../../../../packages/contracts/generated/resolveChatDelivery'
import { resumeChat } from '../../../../packages/contracts/generated/resumeChat'
import { resumeChatWait } from '../../../../packages/contracts/generated/resumeChatWait'
import { sendChatMessage } from '../../../../packages/contracts/generated/sendChatMessage'
import { setChatPaused } from '../../../../packages/contracts/generated/setChatPaused'
import { stopChat } from '../../../../packages/contracts/generated/stopChat'
import { sameReason } from '../activity'
import { activityPathKey, expandFoldedKey } from '../activity-details'
import {
  canDirectChat,
  canUseAgent,
  chatAccessList,
  defaultAgent,
  readOnlyNotice,
} from '../agent-use'
import { analytics } from '../analytics'
import {
  api,
  ApiError,
  listStatus,
  refreshSkills,
  state,
} from '../api'
import { MAX_ATTACHMENTS } from '../attachments'
import { rememberWorkingDraft } from '../beacon-location'
import {
  chatDelivery,
  chatWaitNotice,
  failureReason,
  optimisticMessage,
  restoredComposer,
  resumesOnSend as resumesOnSendFor,
  returnedMessages,
  scheduledWakeup,
} from '../chat-delivery'
import {
  chatListCarried,
  chatPlanEnabled,
  chatList as chats,
  publishChats,
} from '../chat-list'
import { chatQuota, isQuotaMessage } from '../chat-quota'
import {
  createResumeDiagnosticReporter,
  resumeDiagnosticProvider,
  resumeDiagnosticRunStatus,
} from '../chat-resume-diagnostics'
import { liveWakeup, waitStatus } from '../chat-wait'
import ActivityFeed from '../components/ActivityFeed.vue'
import AgentAvatar from '../components/AgentAvatar.vue'
import AssistantPicker from '../components/AssistantPicker.vue'
import AttachMenu from '../components/AttachMenu.vue'
import ChatQuestions from '../components/ChatQuestions.vue'
import ChatSideQuestions from '../components/ChatSideQuestions.vue'
import ChatSwitcher from '../components/ChatSwitcher.vue'
import ComposerAttachments from '../components/ComposerAttachments.vue'
import ConnectionSheet from '../components/ConnectionSheet.vue'
import ConversationDeletion from '../components/ConversationDeletion.vue'
import ConversationPanel from '../components/ConversationPanel.vue'
import ConversationRename from '../components/ConversationRename.vue'
import ConversationSharing from '../components/ConversationSharing.vue'
import ConversationSummary from '../components/ConversationSummary.vue'
import ConversationTechnicalDetails from '../components/ConversationTechnicalDetails.vue'
import Icon from '../components/Icon.vue'
import LiveSessions from '../components/LiveSessions.vue'
import MenuButton from '../components/MenuButton.vue'
import MessageAttachments from '../components/MessageAttachments.vue'
import Modal from '../components/Modal.vue'
import MotionCollapse from '../components/MotionCollapse.vue'
import NewConversationLink from '../components/NewConversationLink.vue'
import NodeExecution from '../components/NodeExecution.vue'
import PlanBar from '../components/PlanBar.vue'
import QueueStrip from '../components/QueueStrip.vue'
import RecoveryNotice from '../components/RecoveryNotice.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import SkillTextarea from '../components/SkillTextarea.vue'
import SubagentPanel from '../components/SubagentPanel.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiNotice from '../components/UiNotice.vue'
import { contextNeedsAttention, contextSummary } from '../context-usage'
import { takeTransferredConversationText } from '../draft-transfer'
import { launchMessage } from '../first-send'
import { savedIsCurrent } from '../history-cache'
import {
  ArrowUp,
  ArrowUpRight,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronUp,
  Clock,
  CornerDownRight,
  FolderGit2,
  GitFork,
  Hourglass,
  Info,
  KeyRound,
  Layers,
  Link,
  LoaderCircle,
  Lock,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  NotebookPen,
  PanelRight,
  Paperclip,
  Pencil,
  Plug,
  Plus,
  Server,
  Shield,
  Trash2,
  TriangleAlert,
  X,
} from '../icons'
import { connectionTone, installationKey, routeLabel } from '../installation-context'
import { provideLiveMoments } from '../live-moments'
import { findCatalogModel } from '../model-selection'
import { modelCatalogs } from '../models'
import { focusAndReveal } from '../navigation-focus'
import { questionAnswerText } from '../question-answer'
import { useReadWhileOpen } from '../reads'
import { decisionChat, decisionComposer, decisionFork } from '../reply-decision'
import { useRetryState } from '../run-retry'
import {
  canStopRun,
  exclusiveSuspensionLabel,
  headerStatus,
  isExclusivelySuspended,
} from '../run-status'
import { backgroundWait, identityColor } from '../signal'
import { chatSkills } from '../skill-mentions'
import {
  needsResumeSelection,
  pickerAppliedSpeed,

  resumeSelectionReasoning,
  resumeSelectionSpeed,
} from '../speeds'
import {
  canGroupSubagents,
  delegatedChatsKey,
  indexDelegatedChats,
  openSubagentKey,
  subagentState,
} from '../subagents'
import { iconButton } from '../ui'
import { useChatAttachments } from '../use-chat-attachments'
import { useLiveRun } from '../use-live-run'
import { workspaceActionsKey } from '../workspace-actions'
import {
  activeWorkingDraftId,
  captureWorkspaceDraftScope,
  migrateWorkspaceDraft,
  onDraftCleanup,
  prepareWorkspaceDraftSend,
  readWorkspaceDraft,
  reconcileConversationDraft,
  saveWorkspaceDraft,
  workspaceDraftKey,
  workspaceDraftStorageScope,
} from '../workspace-drafts'
import { chatPath } from '../workspace-links'

const router = useRouter()
const route = useRoute()
const workspaceActions = inject(workspaceActionsKey)
const detail = shallowRef<ChatDetail | null>(null)
const inactive = computed(() => !!detail.value?.lifecycle && detail.value.lifecycle !== 'active')
const chatId = computed(() => typeof route.params.id === 'string' ? route.params.id : undefined)
const draftAgent = computed(() => !chatId.value && typeof route.query.agent === 'string' ? route.query.agent : '')
const draftProject = computed(() => !chatId.value && typeof route.query.project === 'string' ? route.query.project : '')
const resolvedChat = computed(() => {
  const key = chatId.value
  if (!key)
    return

  return chats.value.find(chat => chat.id === key || chat.slug === key)
    ?? (detail.value && (detail.value.id === key || detail.value.slug === key) ? detail.value : undefined)
})
const selectedChatId = computed(() => resolvedChat.value?.id ?? chatId.value)
const resolvedChatSlug = computed(() => resolvedChat.value?.slug)
// While a conversation opens, the header names it from the Fil.
const listed = computed(() => chats.value.find(chat => chat.id === selectedChatId.value))
const heading = computed(() => detail.value ?? listed.value)

// A saved conversation is current when the Fil shows nothing new since it was saved.
const currentCopy = (saved: CachedHistory) => savedIsCurrent(saved, chats.value)

// The view shows the selected conversation only. A saved copy shows at once, saying it is
// updating when outdated; otherwise an outline stands in until its first snapshot.
// A conversation the Fil knows opens under the slug the Fil links to, so a link by
// identifier and one by slug share one saved copy.
const streamPath = ref<string>()
watch(chatId, (key) => {
  const known = key && chats.value.find(chat => chat.id === key || chat.slug === key)
  streamPath.value = key ? `/chats/${known ? known.slug || known.id : key}/stream` : undefined
}, { immediate: true, flush: 'sync' })
const live = useLiveRun(() => streamPath.value, {
  current: currentCopy,
  list: true,
  // Also saved under its slug when a link by identifier opened it: the Fil links to slugs.
  savedAs: state => state.chat ? `/chats/${state.chat.slug || state.chat.id}/stream` : undefined,
})
// Its stream carries the list while available; a failed open releases it to the shell,
// so the Fil keeps working even when the conversation cannot.
watch(live.carriesList, value => chatListCarried.value = value, { immediate: true, flush: 'sync' })
onBeforeUnmount(() => chatListCarried.value = false)
const {
  events,
  timeline,
  connectionNotice,
  catchingUp,
} = live
const deliverables = computed(() => live.snapshot.value?.artifacts ?? [])
// Questions, recoveries, outcomes and deliverables the conversation opens with are already there.
const restoringMotion = provideLiveMoments(
  () => streamPath.value,
  () => !live.synced.value || catchingUp.value,
  () => live.replayRevision.value,
)
const draft = ref('')
const model = ref('')
const reasoning = ref('')
const speed = ref('')
const resumeReasoningIntent = ref<ResumeReasoningIntent>({ kind: 'untouched' })
const resumeReasoningContext = computed(() => {
  const chat = detail.value
  const execution = chat?.execution
  const agent = execution?.snapshot?.agent
  return JSON.stringify([
    chat?.id ?? '',
    execution?.chatExecution?.messageId ?? '',
    agent?.id ?? '',
    agent?.provider ?? '',
    agent?.model ?? '',
    agent?.reasoning ?? '',
    agent?.speed ?? '',
  ])
})
watch(resumeReasoningContext, () => {
  resumeReasoningIntent.value = { kind: 'untouched' }
}, { flush: 'sync' })

function setResumeReasoningIntent(intent: ResumeReasoningIntent) {
  resumeReasoningIntent.value = intent
}

// Names queued messages' speeds; the composer's picker keeps this catalog current.
const codexModels = computed(() => modelCatalogs.codex.catalog.models)
const provider = ref<'' | Provider>('')
// The next messages are plan turns until the user turns it off or implements a plan.
const planning = ref(false)
const history = ref(false)
const deletingConversation = ref<ChatDetail>()
const deletionOpener = ref<HTMLElement>()
const showLive = ref(false)
const sharing = ref(false)
const forking = ref(false)
const forkRequest = ref('')
const forkPoint = ref<number | null>(null)
const forkError = ref('')
const forkBusy = ref(false)
const forkSources = computed(() => {
  const chat = detail.value
  if (!chat || inactive.value || !canUseAgent(state.usableAgents, chat.agentId))
    return undefined
  const sources = new Map<string, number>()
  for (const {
    id,
    source,
    revision,
    content,
  } of timeline.value) {
    // A stopped draft settles on a later event than the last text snapshot.
    if (content.kind === 'userMessage' || (content.kind === 'agentMessage' && content.state === 'done' && source === revision && !content.echo))
      sources.set(id, source)
  }

  return sources
})

const forkPoints = computed(() => timeline.value.flatMap(({ id, source, content }) => {
  if (!forkSources.value?.has(id))
    return []
  if (content.kind === 'userMessage') {
    const preview = questionAnswerText(content.text, content.questionId).slice(0, 100)
    return [{ source, label: `You · ${preview || 'Attachment'}` }]
  }

  if (content.kind === 'agentMessage')
    return [{ source, label: `Agent · ${content.text.slice(0, 100)}` }]
  return []
}).reverse())

const forkProposal = shallowRef<ForkProposal>()
watch(forking, (open) => {
  if (!open)
    forkProposal.value = undefined
})

function openFork(source: number | null, proposal?: ForkProposal) {
  forkProposal.value = proposal
  forkError.value = ''
  forkPoint.value = source
  forkRequest.value = crypto.randomUUID()
  forking.value = true
}

watch(forkPoint, () => {
  forkRequest.value = crypto.randomUUID()
})

async function createFork() {
  const chatId = detail.value?.id
  const proposal = forkProposal.value
  if (proposal && !proposal.current()) {
    forkError.value = 'The reply changed. Close this dialog and review the current reply.'
    return
  }

  if (!chatId || forkBusy.value)
    return
  forkBusy.value = true
  forkError.value = ''
  try {
    const fork = await forkChat(api, { chatId, eventId: forkPoint.value, requestId: forkRequest.value })
    analytics.track('conversation_forked')
    if (detail.value?.id === chatId) {
      if (proposal)
        saveForkDraft(fork, proposal.text)
      forking.value = false
      await router.push(chatPath(fork))
    }
  }
  catch (e) {
    forkError.value = (e as Error).message
  }
  finally { forkBusy.value = false }
}

const renaming = ref(false)
const renameOpener = ref<HTMLElement>()
const detailsOpen = ref(false)
const detailsButton = ref<HTMLButtonElement>()
const activity = ref<InstanceType<typeof ActivityFeed>>()
const sideQuestions = ref<InstanceType<typeof ChatSideQuestions>>()
const sideQuestionIndicator = computed(() => sideQuestions.value?.indicator ?? null)
const sideOpen = computed(() => !!sideQuestions.value?.open)

// How many side questions each reply has, for its badge in the conversation.
const sideQuestionCounts = computed(() => {
  const counts: Record<string, number> = {}
  for (const question of detail.value?.sideQuestions ?? []) {
    if (question.itemId) {
      const key = question.replyEventId ? `event:${question.itemId}:${question.replyEventId}` : `item:${question.itemId}`
      counts[key] = (counts[key] ?? 0) + 1
    }
  }

  return counts
})
const textarea = ref<InstanceType<typeof SkillTextarea>>()
const assistantPicker = ref<InstanceType<typeof AssistantPicker>>()
const composerForm = ref<HTMLFormElement>()
const installation = inject(installationKey, null)
const currentInstallation = computed(() => installation?.current.value ?? null)
const connectionOpen = ref(false)
const connectionOpener = ref<HTMLElement>()
const technicalDetailsOpen = ref(false)
const technicalDetailsOpener = ref<HTMLElement>()
const nodeExecution = ref<InstanceType<typeof NodeExecution>>()
const files = computed(() => latestArtifacts(deliverables.value).sort((a, b) => b.createdAt - a.createdAt))
const fileCount = computed(() => files.value.length)

// A subagent's full activity opens beside the conversation on wide screens, in a drawer otherwise.
// The overview and subagent activity share the same space beside the transcript.
const openedSubagent = ref<string | null>(null)
let subagentOpener: HTMLElement | null = null
const overview = ref<InstanceType<typeof ConversationPanel>>()
const panelOpen = ref(false)
const panelQuery = window.matchMedia('(width > 1200px) and (height >= 520px)')
const panelFits = ref(panelQuery.matches)
const onPanelResize = () => panelFits.value = panelQuery.matches
panelQuery.addEventListener('change', onPanelResize)
onBeforeUnmount(() => panelQuery.removeEventListener('change', onPanelResize))
const docked = computed(() => panelFits.value && !activity.value?.fullscreen)
let panelTrigger: HTMLElement | null = null

function togglePanel(trigger: HTMLElement) {
  panelTrigger = trigger
  if (sideOpen.value) {
    sideQuestions.value?.close()
    return
  }

  panelOpen.value = !panelOpen.value
  openedSubagent.value = null
  if (panelOpen.value) {
    analytics.track('conversation_panel_opened')
  }
}

watch(sideOpen, (open) => {
  if (open) {
    panelOpen.value = false
    openedSubagent.value = null
  }
}, { flush: 'sync' })

async function backToPanel() {
  panelOpen.value = true
  await nextTick()
  // The phone dialog opens on its own next tick, after the overview mounts.
  if (!docked.value)
    await new Promise(requestAnimationFrame)
  overview.value?.focusSideQuestions()
}

function closePanel() {
  panelOpen.value = false
  panelTrigger?.focus({ preventScroll: true })
}

watch([chatId, () => activity.value?.fullscreen], () => {
  panelOpen.value = false
  panelTrigger = null
})

const chatBody = ref<HTMLElement>()

async function revealSideReply(reply: { itemId: string, replyEventId: number | null }) {
  const feed = activity.value
  await nextTick()
  // The transcript widens as the panel closes. Scrolling before the last
  // reflow can leave a focused reply outside the viewport.
  const transitions = chatBody.value?.getAnimations() ?? []
  await Promise.allSettled(transitions.map(animation => animation.finished))

  if (feed && activity.value === feed && !sideOpen.value && !feed.reveal(reply))
    sideQuestions.value?.unreachable(reply)
}

async function selectPrompt(key: string) {
  analytics.track('conversation_prompt_selected')
  if (!docked.value) {
    closePanel()
    await nextTick()
    await new Promise(requestAnimationFrame)
  }

  await activity.value?.jumpToPrompt(key)
}

async function openPanelFiles(id?: string) {
  if (!docked.value) {
    closePanel()
    await nextTick()
  }

  activity.value?.openFiles(id)
}

const currentSubagents = computed(() => activity.value?.subagents ?? [])

const subagentActivity = ref<HTMLElement>()

async function openSubagent(id: string, opener?: HTMLElement) {
  // A delegated task is a conversation of its own: open it rather than a panel.
  const delegation = currentSubagents.value.find(agent => agent.id === id)?.subagent?.delegation
  if (delegation) {
    void router.push(chatPath({ id: delegation.chatId }))
    return
  }

  if (sideOpen.value)
    sideQuestions.value?.close()
  subagentOpener = opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null)
  openedSubagent.value = id
  if (panelOpen.value && docked.value) {
    await nextTick()
    const target = subagentActivity.value?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"], button:not([role="tab"])')
    focusAndReveal(target)
  }
}

async function closeSubagent() {
  openedSubagent.value = null
  await nextTick()
  if (subagentOpener?.isConnected && subagentOpener.getClientRects().length)
    subagentOpener.focus()
  else
    textarea.value?.focus()
  subagentOpener = null
}

provide(openSubagentKey, openSubagent)
// Calls, folded runs and subagent steps open from the conversation's own history.
provide(activityPathKey, () => streamPath.value)
provide(expandFoldedKey, live.expandFolded)
const waitingForList = computed(() => live.restored.value || !!live.snapshot.value?.listPending)
const delegatedChats = computed(() => indexDelegatedChats(chats.value, waitingForList.value))
provide(delegatedChatsKey, delegatedChats)
const runActive = computed(() => detail.value?.execution?.status === 'running')
const subagentTeam = computed(() => activity.value?.teams.find(team => team.some(agent => agent.id === openedSubagent.value)))
const subagentBar = computed(() => currentSubagents.value.some(agent => subagentState(agent, runActive.value, delegatedChats.value) === 'running'))

async function detailAction(action: () => void) {
  detailsOpen.value = false
  // Restore focus to the toolbar before opening another modal or navigation.
  await nextTick()
  action()
}

const historyButton = ref<HTMLButtonElement>()

// Phones open the conversation list from the title; desktop uses workspace search.
function switcherAnchor() {
  if (historyButton.value?.getClientRects().length)
    return historyButton.value
  return visibleMenuTrigger()
}

// A member without access to the conversation's agent reads it but cannot direct it.
const accessList = computed(() => chatAccessList(chats.value, detail.value?.requester?.chatId, live.snapshot.value))
const readOnly = computed(() => !!detail.value && !canDirectChat(state.usableAgents, detail.value, accessList.value))
const error = ref('')
const dismissedError = ref(false)
// A turn whose message went back to its author is over: sending it again is the way on.
const returnedTurn = computed(() => !!detail.value?.turnReturned)
const quota = computed(() => returnedTurn.value ? null : chatQuota(detail.value?.execution, timeline.value))
const visibleError = computed(() => {
  if (error.value)
    return error.value
  const chatError = detail.value?.error
  if (quota.value && (!chatError || isQuotaMessage(chatError) || chatError === quota.value.message))
    return ''
  const failedExecution = detail.value?.execution?.status === 'failed' ? detail.value.execution : null
  return chatError || (failedExecution ? failureReason(detail.value, failedExecution.error || (readOnly.value ? 'The response stopped before finishing.' : 'The response stopped before finishing. Send a message to continue.'), readOnly.value) : '')
})
const openCodeRegionBlocked = computed(() => visibleError.value.startsWith('OpenCode Go requires Global regions for this model.'))
// The conversation already shows a failed turn's reason as its failure card.
const errorShown = computed(() => {
  const execution = detail.value?.execution
  const reason = execution?.status === 'failed' ? execution.error : undefined
  if (error.value || detail.value?.error || !reason)
    return false
  // The server hides usage-limit bookkeeping and the adapter's stop echoes: they show nothing.
  return timeline.value.some(card => card.chatId === execution?.chatId && card.content.kind === 'notice' && card.content.notice.code === 'failure' && card.content.notice.prominent && sameReason(card.content.notice.detail ?? '', reason))
})
watch(() => [visibleError.value, detail.value?.id, detail.value?.execution?.finishedAt], () => {
  dismissedError.value = false
})
const busy = ref(false)
const submitting = ref(false)
const editing = ref<string | null>(null)

// Keep the provisional draft key until choosing an agent can also validate
// the linked project. An incomplete list says nothing about project access.
const draftAccess = computed(() => {
  if (!state.agents.length && state.usableAgents?.length)
    return null
  if (draftProject.value && !state.projects.length && listStatus.projects.phase === 'loading')
    return null
  return state.usableAgents
})

// A link may name an agent the member cannot use: start on one they can.
function requestedAgent() {
  const requested = draftAgent.value
  return requested && canUseAgent(draftAccess.value, requested) ? requested : defaultAgent(draftAccess.value, state.agents)
}

const agentId = ref(requestedAgent())
const projectId = ref(draftProject.value)
// A member the owner has not yet given any agent cannot start a conversation.
const noAgent = computed(() => !route.params.id && state.usableAgents !== null && !state.usableAgents.length)

const {
  attachments,
  previews,
  attachmentStates,
  dragging,
  attachmentsBlocked,
  removeAttachment,
  clearAttachments,
  addFiles,
  dropFiles,
  pasteFiles,
  uploadAttachments,
  restoreAttachments,
} = useChatAttachments({
  busy,
  error,
  canAdd: () => !readOnly.value && !noAgent.value,
  chatId: () => detail.value?.id,
  focus: () => textarea.value?.focus(),
})
const hasDraft = computed(() => !!draft.value.trim() || attachments.value.length > 0)

// As on Android, a run waiting on its background work is still active.
const active = computed(() => !!detail.value?.execution && ['queued', 'running', 'waiting'].includes(detail.value.execution.status))
const suspended = computed(() => isExclusivelySuspended(detail.value?.execution))
// The plan of the current request stays in sight beside the composer while the agent follows it.
const currentPlan = computed(() => runActive.value && !suspended.value ? activity.value?.plan : undefined)
const recovery = useRetryState(() => detail.value?.execution)
const scheduled = computed(() => scheduledWakeup(detail.value))
// The scheduled wait shows as a card in the conversation; these notices explain a conversation that cannot start.
const waitNotice = computed(() => recovery.value ? null : chatWaitNotice(detail.value?.execution))
const waitNow = ref(Date.now())
let waitClock: ReturnType<typeof setInterval> | undefined
watch(() => !!scheduled.value, (waiting) => {
  clearInterval(waitClock)
  waitNow.value = Date.now()
  if (waiting)
    waitClock = setInterval(() => waitNow.value = Date.now(), 1000)
}, { immediate: true })
onBeforeUnmount(() => clearInterval(waitClock))
const sleepStatus = computed(() => {
  const wakeup = scheduled.value
  if (!wakeup)
    return null
  return waitStatus(wakeup, waitNow.value)
})
// One object per conversation state: a new one on each render would re-render the whole feed.
const liveWait = computed<LiveWait | undefined>(() => detail.value
  ? {
      wakeup: liveWakeup(detail.value),
      resume: detail.value.waitResume,
      paused: detail.value.paused,
      settled: detail.value.execution?.status === 'succeeded',
      busy: busy.value,
    }
  : undefined)
const backgroundTasks = computed(() => detail.value?.execution?.status === 'running' ? backgroundWait(timeline.value)?.tasks.length ?? 0 : 0)
const chatStatus = computed(() => {
  if (quota.value && !quota.value.refusalTitle && !quota.value.requiresFollowUp && !detail.value?.paused)
    return 'Waiting for quota'
  const status = detail.value?.execution?.status
  if (status === 'failed')
    return 'Failed'
  if (status === 'interrupted')
    return 'Interrupted'
  if (detail.value?.paused)
    return 'Paused'

  if (suspended.value)
    return exclusiveSuspensionLabel
  // "Waiting" names the Fil section of scheduled waits; a run waiting for a runner is queued.
  if (status === 'queued')
    return 'Queued'
  if (status === 'running') {
    if (detail.value?.waitResume?.state === 'blocked')
      return 'Wait blocked'
    if (backgroundTasks.value)
      return backgroundTasks.value === 1 ? 'Background task' : 'Background tasks'
    return 'Working'
  }

  if (sleepStatus.value)
    return sleepStatus.value
  return 'Ready'
})
const headerState = computed(() => detail.value ? headerStatus(chatStatus.value) : null)
// A conversation not created yet already names the project it will start in; one still loading waits.
const headerProject = computed(() => {
  if (heading.value)
    return heading.value.projectName
  return route.params.id ? undefined : state.projects.find(project => project.id === projectId.value)?.name
})
const panelProps = computed(() => ({
  docked: docked.value,
  project: headerProject.value,
  origin: state.projects.find(project => project.id === detail.value?.projectId)?.origin,
  prompts: activity.value?.prompts ?? [],
  files: files.value,
  node: detail.value?.execution?.nodeId || nodeExecution.value?.relevant ? nodeExecution.value : undefined,
  sideQuestions: sideQuestionIndicator.value,
  onAskSide: () => sideQuestions.value?.openDefault(),
  agents: subagentBar.value ? currentSubagents.value : [],
  groupable: canGroupSubagents(currentSubagents.value, activity.value?.teams ?? []),
  active: runActive.value,
  selected: openedSubagent.value,
  onOpenAgent: openSubagent,
  more: live.hasOlder.value,
  loading: live.loadingOlder.value || catchingUp.value,
  error: live.olderError.value,
  onClose: closePanel,
  onFiles: openPanelFiles,
  onLoad: () => activity.value?.loadOlder(),
  onJump: selectPrompt,
}))

// The avatar's ring is the header's only sign of work, on every width.
const working = computed(() => detail.value?.execution?.status === 'running' && !detail.value.paused && !suspended.value && !quota.value)
// Phones name the installation and its route with the connection dot, not in words.
const connectionDescription = computed(() => currentInstallation.value
  ? `${currentInstallation.value.name} · ${currentInstallation.value.status} · ${routeLabel(state.transportRoute)}`
  : '')
const outgoing = ref<ChatMessage | null>(null)
const foregroundSubagent = computed(() => currentSubagents.value.some(agent =>
  agent.subagent && !agent.subagent.background && !agent.subagent.delegation
  && subagentState(agent, runActive.value, delegatedChats.value) === 'running',
))
const delivery = computed(() => chatDelivery(detail.value, timeline.value, outgoing.value, foregroundSubagent.value))

// The conversation scrolls beneath the composer, so its blur has the reply behind it.
const dock = ref<HTMLElement>()
const dockHeight = ref(0)
const feedShown = computed(() => !(route.params.id && !detail.value) && !inactive.value
  && !!(detail.value?.execution || timeline.value.length || delivery.value.sending.length))
const dockOverlap = computed(() => feedShown.value ? dockHeight.value : 0)
const dockResize = new ResizeObserver(() => {
  dockHeight.value = dock.value?.offsetHeight ?? 0
})
watch(dock, (element, previous) => {
  if (previous)
    dockResize.unobserve(previous)
  if (element)
    dockResize.observe(element)
})
onBeforeUnmount(() => dockResize.disconnect())
const unconfirmed = computed(() => detail.value?.messages.filter(message => message.status === 'cancelled' && !message.returnedTo) ?? [])
const pending = computed(() => delivery.value.queued)
const responding = computed(() => active.value || delivery.value.sending.length > 0)
// From the moment a message leaves, the agent is thinking about it, however its engine starts.
const awaitingReply = computed(() => !quota.value && !suspended.value && delivery.value.sending.some(item => !item.held && !item.label))
watch([timeline, detail], ([cards, chat]) => {
  outgoing.value = optimisticMessage(outgoing.value, chat, cards)
})
const selectedAgent = computed(() => state.agents.find(agent => agent.id === (detail.value?.agentId || agentId.value)))
const readOnlyText = computed(() => detail.value ? readOnlyNotice({ ...detail.value, agentName: detail.value.agentName || selectedAgent.value?.name || '' }, accessList.value) : '')
// A conversation still loading names no agent yet; a new one names the agent it will start with.
const headerAgent = computed(() => route.params.id && !heading.value ? '' : heading.value?.agentName || selectedAgent.value?.name || 'Main agent')
// The phone title button's description carries what its subtitle shows, then the harness and route.
const phoneDescription = computed(() => [
  headerState.value?.label || headerProject.value || headerAgent.value,
  heading.value?.provider ? `Latest harness: ${providers[heading.value.provider].label}` : '',
  connectionDescription.value,
].filter(Boolean).join(' · '))
const agents = computed(() => state.installationRole === 'member' && draftAccess.value === null
  ? []
  : state.agents.filter(agent => canUseAgent(draftAccess.value, agent.id)))
const currentProvider = computed(() => detail.value?.execution?.snapshot?.agent.provider || selectedAgent.value?.provider || 'codex')
const savedAssistant = computed(() => {
  const message = editing.value && detail.value?.messages.find(message => message.id === editing.value)
  return message
    ? {
        provider: message.provider || currentProvider.value,
        model: message.model,
        reasoning: message.reasoning,
        speed: message.speed,
      }
    : { provider: currentProvider.value }
})
const chosenProvider = computed({
  get: () => provider.value || currentProvider.value,
  set: (value: Provider) => { provider.value = value },
})

function switchedCodingAgent(value: Provider) {
  resumeReasoningIntent.value = { kind: 'untouched' }
  provider.value = value
  model.value = ''
  reasoning.value = ''
  speed.value = ''
}

const switchingProvider = computed(() => !!detail.value?.execution && chosenProvider.value !== currentProvider.value)
// A current conversation may arrive before the first page of the Fil.
const planEnabled = computed(() => {
  const snapshot = live.snapshot.value
  return !live.restored.value && snapshot?.listPending
    ? snapshot.planTurnsEnabled ?? chatPlanEnabled.value
    : chatPlanEnabled.value
})
// An accepted queued Plan request can still be edited without dropping its boundary.
const planAllowed = computed(() => planEnabled.value || pending.value.some(message => message.id === editing.value && message.plan))
const planAvailable = computed(() => providers[chosenProvider.value].planTurns)
// Availability can block submission, but must not erase the requested boundary.
const planRequested = computed(() => planning.value)
const planBlocked = computed(() => planRequested.value && (!planAllowed.value || !planAvailable.value))
const planUnavailableMessage = computed(() => planEnabled.value ? 'Plan requires Codex, Claude Code or Antigravity. Choose a compatible agent, or turn Plan off to send an ordinary request.' : 'Plan is disabled for this installation. Enable it in installation settings, or turn Plan off to send an ordinary request.')
// A member can edit a provisional draft before the destination is known.
const targetReady = computed(() => {
  if (route.params.id)
    return detail.value?.id === route.params.id || detail.value?.slug === route.params.id
  if (state.installationRole === 'owner')
    return !!agentId.value
  return draftAccess.value !== null && canUseAgent(draftAccess.value, agentId.value)
})
const canSend = computed(() => targetReady.value && !readOnly.value && !noAgent.value && !planBlocked.value
  && !inactive.value && !live.error.value && (!!draft.value.trim() || attachments.value.length > 0) && !attachmentsBlocked.value)
// A plan request cannot join a turn that can already change files.
const steerBlocked = computed(() => planRequested.value && !detail.value?.execution?.chatExecution?.plan)
// The running turn keeps its coding agent, model, reasoning and speed: a message changing them
// waits for the next turn, as the server requires.
const changesRunningAgent = computed(() => {
  const agent = detail.value?.execution?.snapshot?.agent
  if (!agent)
    return false
  const differs = (value: string, current = '') => !!value && value !== current
  return switchingProvider.value || differs(model.value, agent.model) || differs(reasoning.value, agent.reasoning) || (!!speed.value && speed.value !== (agent.speed || 'standard'))
})
// While the agent works, a message joins its turn unless it must wait for the next one.
// A turn being stopped or compacting reads no steering: a message waits for the next turn.
const steerable = computed(() => !detail.value?.execution?.cancelRequestedAt && detail.value?.execution?.chatExecution?.operation !== 'compact')
const steers = computed(() => active.value && steerable.value && !detail.value?.paused && !changesRunningAgent.value && !steerBlocked.value)
// Saving an edit keeps the queued message where it was, unless its new choices must wait for the next turn.
const editedMode = computed(() => changesRunningAgent.value || steerBlocked.value ? 'queue' : pending.value.find(message => message.id === editing.value)?.mode ?? 'queue')
// After a Stop or a failed turn, the next message resumes an empty queue, whoever paused it. A
// queue paused after a successful turn, or holding messages, keeps holding what is added to it.
const resumesOnSend = computed(() => resumesOnSendFor(detail.value, pending.value.length))
const held = computed(() => !!detail.value?.paused && !resumesOnSend.value)
// Keep controls visible for setup, pending work and recovery. Once the thread
// settles, the same text field can fold without losing its draft or selection.
const writing = ref(false)
let readingRevision = 0
const canFoldComposer = computed(() => !!detail.value && timeline.value.length > 0
  && !readOnly.value && !noAgent.value && !editing.value && !held.value && !pending.value.length
  && !responding.value && !quota.value && !detail.value.wakeup && !canStopRun(detail.value.execution) && !planRequested.value
  && !attachments.value.length && !dragging.value && !submitting.value && !detail.value.codingAgentSwitch)
const compactComposer = computed(() => canFoldComposer.value && !writing.value)

watch(streamPath, () => {
  // History navigation can reuse the focused field across conversations.
  writing.value = document.activeElement === composerForm.value?.querySelector('textarea')
})

function beginWriting() {
  if (compactComposer.value)
    analytics.track('conversation_composer_expanded')
  writing.value = true
}

function toggleComposer() {
  if (compactComposer.value) {
    beginWriting()
    textarea.value?.focus()
  }
  else {
    dismissComposer()
  }
}

function returnToReading(event: MouseEvent) {
  // Close before a reply action can focus the field to hand it a new draft.
  if (!dock.value || event.composedPath().includes(dock.value))
    return
  dismissComposer()
}

function dismissComposer() {
  // Remember the dismissal even when pending work temporarily keeps the toolbar open.
  readingRevision++
  const focused = document.activeElement
  if (focused instanceof HTMLTextAreaElement && composerForm.value?.contains(focused))
    focused.blur()
  writing.value = false
}

const conversationAssistant = computed(() => detail.value?.execution?.snapshot?.agent)
const inheritConversation = computed(() => chosenProvider.value === conversationAssistant.value?.provider)
const inheritedAssistant = computed(() => {
  if (inheritConversation.value)
    return detail.value?.nextSelection || conversationAssistant.value
  const defaults = selectedAgent.value?.codingAgentDefaults?.[chosenProvider.value]
  if (chosenProvider.value !== selectedAgent.value?.provider)
    return defaults
  return {
    model: selectedAgent.value.model || defaults?.model || '',
    reasoning: selectedAgent.value.reasoning || defaults?.reasoning || '',
    speed: selectedAgent.value.speed || defaults?.speed || '',
  }
})
const skills = computed(() => chatSkills(state.skills, selectedAgent.value, detail.value ? detail.value.projectId : projectId.value))
const skillNames = computed(() => skills.value.map(skill => skill.name))
const projects = computed(() => [{
  value: '',
  label: 'All authorized projects',
}, ...state.projects.filter(project => selectedAgent.value?.access.projects === null || selectedAgent.value?.access.projects.includes(project.id)).map(project => ({ value: project.id, label: project.name }))])
const draftScope = captureWorkspaceDraftScope(state.accountId, state.installationId, state.installationSlug)
let createdChat: Chat | undefined
let draftKey = ''
let restoringDraft = false
let draftEdited = false
let waitingForDraftAgent = draftAccess.value === null

function slugDraftKey() {
  const slug = resolvedChatSlug.value
  return slug ? workspaceDraftKey(draftScope, slug, agentId.value, projectId.value) : undefined
}

function persistDraft(key: string, text: string | null, plan: string | null, options?: { sent?: boolean }) {
  saveWorkspaceDraft(key, text, plan, { scope: draftScope, ...options })
  rememberWorkingDraft(activeWorkingDraftId(), workspaceDraftStorageScope(draftScope))
}

function saveForkDraft(fork: Chat, text: string) {
  const key = workspaceDraftKey(draftScope, fork.id, fork.agentId, fork.projectId ?? '')
  const saved = readWorkspaceDraft(key)
  if (!saved.text && saved.plan !== 'true')
    persistDraft(key, text, 'false')
}

provide(decisionChat, () => detail.value)
provide(decisionComposer, () => ({ provider: chosenProvider.value, resumes: resumesOnSend.value, steers: steers.value }))
provide(decisionFork, openFork)

function appendResults(summary: string) {
  if (readOnly.value || editing.value || busy.value || inactive.value || noAgent.value)
    return
  const combined = [draft.value, summary].filter(Boolean).join('\n\n')
  if (combined.length > 50000) {
    error.value = 'Shorten your draft or copy part of the results. Messages are limited to 50,000 characters.'
    return
  }

  draft.value = combined
  textarea.value?.focus()
}

function saveDraft(key = draftKey, text = draft.value, plan = planning.value) {
  if (key)
    persistDraft(key, text, String(plan))
}

function validateProject() {
  const allowed = selectedAgent.value?.access.projects
  const restricted = allowed && !allowed.includes(projectId.value)
  const missing = listStatus.projects.phase === 'ready' && !projects.value.some(project => project.value === projectId.value)
  if (restricted || missing)
    projectId.value = ''
}

function loadDraft({ keepPlanning = false, previousKey }: { keepPlanning?: boolean, previousKey?: string } = {}) {
  restoringDraft = true
  try {
    if (previousKey)
      validateProject()

    draftKey = workspaceDraftKey(draftScope, selectedChatId.value, agentId.value, projectId.value)
    if (previousKey)
      migrateWorkspaceDraft(previousKey, draftKey, draftScope, draftEdited)
    const slugKey = slugDraftKey()
    if (slugKey)
      reconcileConversationDraft(slugKey, draftKey, draftScope)
    const saved = readWorkspaceDraft(draftKey)
    rememberWorkingDraft(activeWorkingDraftId(), workspaceDraftStorageScope(draftScope))
    const conversationText = window.location.pathname === '/chats'
      ? takeTransferredConversationText(draftScope.accountId, draftScope.installationId)
      : undefined
    draft.value = conversationText ?? saved.text ?? ''
    if (saved.plan !== null || !keepPlanning)
      planning.value = saved.plan === 'true'
    if (conversationText !== undefined)
      persistDraft(draftKey, draft.value, String(planning.value))
  }
  finally {
    draftEdited = false
    restoringDraft = false
  }
}

// On a path-based installation, access can finish loading while Account settings is open.
const linkedAgent = typeof route.query.agent === 'string' ? route.query.agent : ''
const requestedMain = !linkedAgent || linkedAgent === MAIN_AGENT_ID
const provisionalMainKey = !route.params.id && requestedMain && agentId.value && !canUseAgent(draftAccess.value, MAIN_AGENT_ID)
  ? workspaceDraftKey(draftScope, undefined, MAIN_AGENT_ID, projectId.value)
  : undefined
loadDraft({ previousKey: provisionalMainKey })
const stopDraftCleanup = onDraftCleanup((matches) => {
  if (matches(draftKey)) {
    draftKey = ''
    draftEdited = false
    draft.value = ''
    planning.value = false
  }
})
onBeforeUnmount(stopDraftCleanup)
watch([draftAccess, agents], ([usable]) => {
  if (route.params.id || usable === null)
    return

  if (canUseAgent(usable, agentId.value)) {
    waitingForDraftAgent = false
    return
  }

  const agent = requestedAgent()
  if (agent === agentId.value)
    return

  agentId.value = agent
  // The initial agent can be a placeholder while a member's access is loading.
  if (waitingForDraftAgent && agent)
    loadDraft({ previousKey: draftKey })

  if (agent)
    waitingForDraftAgent = false
})
watch([selectedChatId, resolvedChatSlug], ([id]) => {
  loadDraft({ keepPlanning: !!createdChat && (id === createdChat.id || chatId.value === createdChat.slug) })
})
watch([draft, planning], () => {
  // Save user changes before a navigation can change the destination key.
  if (!restoringDraft && draftKey) {
    draftEdited = true
    saveDraft()
  }
}, { flush: 'sync' })
watch(agentId, validateProject, { flush: 'sync' })
// A full list can repeat the previous conversation after a rename has
// already succeeded. Keep the saved title until the server advances it.
watch(() => live.snapshot.value?.chat, (chat, previous) => {
  const local = detail.value
  if (chat && previous?.id === chat.id && local?.id === chat.id
    && chat.revision === previous.revision && chat.title === previous.title && local.title !== chat.title) {
    detail.value = { ...chat, title: local.title }
    return
  }

  detail.value = chat ?? null
}, { immediate: true })
watch(live.snapshot, (value) => {
  if (value?.chats)
    publishChats(value.chats, { saved: live.restored.value, planTurnsEnabled: value.planTurnsEnabled })
}, { immediate: true })

function observeTurn() {
  const run = detail.value?.execution
  if (run && live.synced.value && !catchingUp.value && run.chatId === selectedChatId.value)
    analytics.observeTurn(run, timeline.value)
}

watch([detail, timeline, live.synced, catchingUp, selectedChatId], observeTurn)
// The open conversation's finished turns are read while the page is visible.
useReadWhileOpen(() => {
  const chat = detail.value
  const readAt = chat?.readAt ?? chat?.execution?.finishedAt
  if (!chat || !live.synced.value || catchingUp.value || chat.id !== selectedChatId.value || !readAt)
    return null
  return { key: `chat:${chat.id}`, at: readAt }
})
// A stream error leaves on its own once the stream recovers; the connection pill covers the outage.
watch(live.error, (value, previous) => {
  if (value)
    error.value = value
  else if (error.value === previous)
    error.value = ''
})
let compositionGeneration = 0
onBeforeUnmount(() => {
  compositionGeneration++
})
let submission: {
  key: string
  message: {
    id: string
    text: string
    mode: 'queue' | 'steer'
    provider: Provider
    model: string
    reasoning: string
    plan: boolean
    speed: string
    attachmentIds: string[]
  }
} | undefined

async function focusNewComposer(withContext = false) {
  if (chatId.value)
    return
  const destination = route.fullPath
  if (withContext) {
    const agent = requestedAgent()
    if (agentId.value !== agent || projectId.value !== draftProject.value)
      loadConversation(undefined, undefined)
  }

  history.value = false
  detailsOpen.value = false
  connectionOpen.value = false
  assistantPicker.value?.close()
  await nextTick()

  if (route.fullPath === destination)
    textarea.value?.focus()
}

function replaceComposition() {
  const generation = ++compositionGeneration
  if (submitting.value) {
    busy.value = false
    submitting.value = false
  }

  return generation
}

function newConversation(text = '', { focus = true } = {}) {
  const generation = replaceComposition()
  if (chatId.value)
    saveDraft()
  else if (draft.value || planning.value)
    saveDraft(draftKey, '', false)
  // The composer resets belong to the destination, not the previous draft.
  draftKey = ''
  outgoing.value = null
  history.value = false
  detailsOpen.value = false
  draft.value = ''
  clearAttachments()
  provider.value = ''
  model.value = ''
  reasoning.value = ''
  planning.value = false
  resumeReasoningIntent.value = { kind: 'untouched' }
  speed.value = ''
  agentId.value = defaultAgent(draftAccess.value, state.agents)
  projectId.value = ''
  createdChat = undefined
  submission = undefined
  editing.value = null
  error.value = ''
  return router.push('/chats').finally(() => {
    if (generation !== compositionGeneration)
      return
    loadDraft()
    if (text)
      draft.value = text
    if (focus)
      void focusNewComposer()
  })
}

function openConversations() {
  history.value = true
}

defineExpose({
  newConversation,
  focusNewComposer,
  setDraft: (text: string) => { draft.value = text },
})

async function send(mode: 'queue' | 'steer' = 'queue', planApproval?: { sourceId: string, revision: string }) {
  const originalDraft = draft.value
  const originalPlan = planRequested.value
  const text = planApproval ? 'Implement the plan you proposed.' : originalDraft.trim()
  if (readOnly.value || noAgent.value || (!planApproval && !canSend.value) || busy.value)
    return
  // Submission authority belongs to the originating draft, never the draft
  // navigation might load while creation or attachment uploads are outstanding.
  const requestedPlan = !planApproval && originalPlan
  const selectedProvider = chosenProvider.value
  const selectedModel = model.value
  const selectedReasoning = reasoning.value
  const selectedSpeed = speed.value
  const selectedAttachments = [...attachments.value]
  const editingMessage = editing.value
  const target = detail.value ?? createdChat
  const targetAgent = agentId.value
  const targetProject = projectId.value || null
  const acceptDraftSend = prepareWorkspaceDraftSend(draftScope, draftKey, { text: originalDraft, plan: originalPlan }, target?.id, target?.slug)
  submitting.value = true
  const origin = chatId.value
  const generation = compositionGeneration
  const readingAtSend = readingRevision
  const currentComposition = () => generation === compositionGeneration && chatId.value === origin
  const direct = !editing.value && !held.value && (mode === 'steer' || (!responding.value && !pending.value.length))
  const resumes = !editing.value && resumesOnSend.value
  busy.value = true
  error.value = ''
  try {
    const chat = target ?? await createChat(api, { agentId: targetAgent, projectId: targetProject })
    if (!target) {
      analytics.track('conversation_created', {
        coding_agent: selectedProvider,
        has_model: Boolean(selectedModel),
        has_reasoning: Boolean(selectedReasoning),
        has_speed: Boolean(selectedSpeed),
        plan_mode: requestedPlan,
        attachment_count: selectedAttachments.length,
        project_count: targetProject ? 1 : 0,
        source: 'composer',
      })
    }

    if (!currentComposition())
      return
    createdChat = chat
    const uploaded = await uploadAttachments(chat.id, selectedAttachments, currentComposition)
    if (!uploaded || !currentComposition())
      return
    const attachmentIds = selectedAttachments.map(attachment => attachment.id)
    const content = {
      text,
      mode,
      provider: selectedProvider,
      model: selectedModel,
      reasoning: selectedReasoning,
      plan: requestedPlan,
      speed: selectedSpeed,
      attachmentIds,
      ...(planApproval ? { planApproval } : {}),
    }
    const submissionKey = JSON.stringify({ chatId: chat.id, editing: editingMessage, ...content })
    // Retain the id after a network failure only for the same target and content.
    if (submission?.key !== submissionKey) {
      submission = {
        key: submissionKey,
        message: { id: crypto.randomUUID(), ...content },
      }
    }

    if (direct) {
      // The message leaves from the composer: a new conversation's first message rises to the top,
      // a later one flies to its place at the end of the conversation.
      if (composerForm.value)
        launchMessage(submission.message.id, composerForm.value.getBoundingClientRect().top, { first: !target })
      outgoing.value = {
        ...submission.message,
        chatId: chat.id,
        revision: '',
        status: 'queued',
        createdAt: Date.now(),
        attachments: selectedAttachments,
      }
    }

    if (editingMessage) {
      await editChatMessage(api, { chatId: chat.id, messageId: editingMessage, message: submission.message })
    }
    else {
      const message = submission.message
      await sendChatMessage(api, { chatId: chat.id, message })
      analytics.track('conversation_message_sent', {
        coding_agent: selectedProvider,
        mode: direct && mode !== 'steer' ? 'send' : mode,
        plan_mode: requestedPlan,
        attachment_count: selectedAttachments.length,
        plan_approval: Boolean(planApproval),
      })
      analytics.turnSent(chat.id, message.id)
      // The stream can beat the POST acknowledgement.
      observeTurn()
    }

    acceptDraftSend()
    rememberWorkingDraft(activeWorkingDraftId(), workspaceDraftStorageScope(draftScope))

    const sentDraft = currentComposition() && draft.value === originalDraft && planRequested.value === originalPlan
    if (sentDraft) {
      restoringDraft = true
      try {
        draft.value = ''
      }
      finally { restoringDraft = false }
    }

    if (resumes)
      await setChatPaused(api, { chatId: chat.id, paused: false })
    // Another conversation was opened meanwhile; its composer is not this message's.
    if (!currentComposition())
      return

    editing.value = null
    clearAttachments()
    submission = undefined
    if (!detail.value) {
      const key = workspaceDraftKey(draftScope, chat.id, agentId.value, projectId.value)
      persistDraft(key, draft.value, String(planning.value), { sent: sentDraft && !draft.value })
      await router.push(chatPath(chat))
    }

    // A slow upload or send must not take focus back from the transcript.
    if (generation === compositionGeneration && readingRevision === readingAtSend)
      textarea.value?.focus()
  }
  catch (e) {
    if (!currentComposition())
      return
    outgoing.value = null
    error.value = (e as Error).message
    if (planApproval) {
      // Reconnect for a current snapshot after a refused stale approval. Keep the
      // original request ID for an uncertain response, never silently approve anew.
      if (e instanceof ApiError && e.status === 409)
        submission = undefined

      live.reconnect()
    }
  }
  finally {
    // The composition that started the request owns its busy state.
    if (generation === compositionGeneration) {
      busy.value = false
      submitting.value = false
    }
  }
}

const compacting = ref(false)
// Where focus returns after the compaction dialog: the header pill may be gone by then.
const compactionOpener = ref<HTMLElement>()

const context = computed(() => contextSummary(detail.value?.contextUsage))
const contextAlert = computed(() => contextNeedsAttention(context.value))
const canCompact = computed(() => !!detail.value?.compaction?.supported && !inactive.value && !readOnly.value)
const menuButton = ref<InstanceType<typeof MenuButton>>()
const contextPill = ref<HTMLElement>()
// One region stays mounted so screen readers hear a new status, the conversation's or its node's;
// a scheduled wait is named once rather than by its countdown, which would repeat every minute. A
// status must hold for a second, so the brief queue every message passes through is not read out
// on each send.
const liveStatus = computed(() => [
  headerState.value ? (chatStatus.value === sleepStatus.value ? 'Scheduled wait' : headerState.value.label) : '',
  nodeExecution.value?.attention ? nodeExecution.value.status.label : '',
].filter(Boolean).join(' · '))
const announcedStatus = ref('')
let announcement: ReturnType<typeof setTimeout> | undefined
// Opening a conversation is not news: its saved copy shows first and the live stream completes it
// moments later, as the node's placement does. The opening ends once both have landed; a stream
// that later reconnects, or a placement that reloads, does not reopen it.
let openedId: string | undefined
const opening = ref(false)
let openingEnd: ReturnType<typeof setTimeout> | undefined
watch([() => detail.value?.id, live.synced, catchingUp, () => nodeExecution.value ? nodeExecution.value.settled : true], ([id, synced, catching, nodeSettled]) => {
  if (id && id !== openedId) {
    openedId = id
    opening.value = true
    clearTimeout(announcement)
    announcedStatus.value = ''
  }

  clearTimeout(openingEnd)
  if (opening.value && synced && !catching && nodeSettled)
    openingEnd = setTimeout(() => opening.value = false, 200)
}, { immediate: true })
watch(liveStatus, (text) => {
  clearTimeout(announcement)
  if (!opening.value && detail.value)
    announcement = setTimeout(() => announcedStatus.value = text, 1000)
})
onBeforeUnmount(() => clearTimeout(openingEnd))
onBeforeUnmount(() => clearTimeout(announcement))

function openCompactionFromHeader() {
  compactionOpener.value = contextPill.value
  compacting.value = true
}

// The ⋯ control shown at this width: a dropdown trigger on wider screens, the sheet's button on phones.
function visibleMenuTrigger() {
  return [menuButton.value?.trigger, detailsButton.value].find(button => button?.getClientRects().length)
}

// Focus goes back to what opened a dialog while it is still shown (the header pill may have left, or
// the window crossed a breakpoint meanwhile), else to the visible ⋯ control.
async function refocus(opener: HTMLElement | undefined) {
  await nextTick()
  const target = opener?.isConnected && opener.getClientRects().length ? opener : visibleMenuTrigger()
  target?.focus()
}

function closeCompaction() {
  compacting.value = false
  void refocus(compactionOpener.value)
}

function closeConnection() {
  connectionOpen.value = false
  void refocus(connectionOpener.value)
}

function closeDetails() {
  detailsOpen.value = false
  void refocus(detailsButton.value)
}

function closeDeletion() {
  deletingConversation.value = undefined
  void refocus(deletionOpener.value)
}

function closeRename() {
  sharing.value = false
  renaming.value = false
  void refocus(renameOpener.value)
}

// The title shows at once; the live stream brings the rest of the conversation moments later.
function renamed(chat: ChatDetail) {
  if (detail.value?.id === chat.id)
    detail.value = { ...detail.value, title: chat.title }
  closeRename()
}

// The pill leaves once compaction frees the window: focus on it moves to the ⋯ menu.
watch(contextAlert, async (alert) => {
  if (alert || !contextPill.value || document.activeElement !== contextPill.value)
    return
  await nextTick()
  menuButton.value?.trigger?.focus()
})

interface ConversationAction {
  id: string
  label: string
  /** A second, muted line: why an action is unavailable, or the current state. */
  hint?: string
  icon: IconName
  disabled?: boolean
  danger?: boolean
  advanced?: boolean
  /** Opens a dialog, which the phone sheet's buttons announce. */
  dialog?: boolean
  run: (anchor?: HTMLElement) => void
}

// The ⋯ menu holds only what acts on this conversation: the workspace has its own navigation.
const conversationActions = computed(() => {
  const chat = detail.value
  const actions: ConversationAction[] = []
  if (chat && !inactive.value && state.installationRole === 'owner') {
    actions.push({
      id: 'share',
      label: 'Share conversation',
      icon: Link,
      dialog: true,
      run: () => { sharing.value = true },
    })
  }

  if (chat && !inactive.value) {
    actions.push({
      id: 'rename',
      label: 'Rename conversation',
      icon: Pencil,
      dialog: true,
      run: (anchor) => {
        renameOpener.value = anchor
        renaming.value = true
      },
    })
  }

  if (chat && !inactive.value && canUseAgent(state.usableAgents, chat.agentId)) {
    actions.push({
      id: 'fork',
      label: 'Fork conversation',
      icon: GitFork,
      dialog: true,
      run: () => openFork(null),
    })
  }

  if (chat?.compaction?.supported && !inactive.value && !readOnly.value) {
    actions.push({
      id: 'compact',
      label: chat.compaction.running ? 'Compacting context…' : 'Compact context',
      hint: chat.compaction.running ? undefined : chat.compaction.reason ?? undefined,
      icon: Minimize2,
      disabled: !chat.compaction.available,
      dialog: true,
      run: (anchor) => {
        compactionOpener.value = anchor
        compacting.value = true
      },
    })
  }

  // A deleted conversation shows no activity to enlarge.
  if (chat?.execution && !inactive.value) {
    actions.push({
      id: 'fullscreen',
      label: 'Open activity fullscreen',
      icon: Maximize2,
      run: () => activity.value?.enterFullscreen(),
    })
  }

  if (chat && !inactive.value && state.installationRole === 'owner') {
    actions.push({
      id: 'live',
      label: 'Live sessions',
      icon: Layers,
      dialog: true,
      run: () => { showLive.value = true },
    })
  }

  const node = nodeExecution.value
  if (node?.relevant) {
    actions.push({
      id: 'node',
      label: 'Execution node',
      hint: [node.nodeName, node.status.label].filter(Boolean).join(' · '),
      icon: Server,
      advanced: true,
      dialog: true,
      run: anchor => void node.show(anchor),
    })
  }

  if (chat?.execution && !inactive.value) {
    actions.push({
      id: 'technical-details',
      label: 'Technical details',
      icon: Info,
      advanced: true,
      dialog: true,
      run: (anchor) => {
        technicalDetailsOpener.value = anchor
        technicalDetailsOpen.value = true
      },
    })
  }

  actions.push({
    id: 'connection',
    label: 'Connection',
    icon: Plug,
    advanced: true,
    dialog: true,
    run: (anchor) => {
      connectionOpener.value = anchor
      connectionOpen.value = true
    },
  })
  if (chat && !inactive.value && canUseAgent(state.usableAgents, chat.agentId)) {
    actions.push({
      id: 'delete',
      label: 'Delete conversation',
      icon: Trash2,
      danger: true,
      dialog: true,
      run: (anchor) => {
        deletionOpener.value = anchor
        deletingConversation.value = chat
      },
    })
  }

  return actions
})
// A disabled action cannot take focus: the menu itself announces why compaction waits.
const compactionHint = computed(() => conversationActions.value.some(action => action.id === 'compact' && action.disabled && action.hint)
  ? 'conversation-action-compact'
  : '')
const actionGroups = computed(() => [
  { id: 'conversation', label: '', actions: conversationActions.value.filter(action => !action.advanced && !action.danger) },
  { id: 'advanced', label: 'Advanced', actions: conversationActions.value.filter(action => action.advanced) },
  { id: 'danger', label: '', actions: conversationActions.value.filter(action => action.danger) },
].filter(group => group.actions.length))

async function action(name: 'pause' | 'stop' | 'compact', body?: { paused?: boolean }) {
  if (!detail.value || busy.value)
    return false
  busy.value = true
  error.value = ''
  try {
    const chatId = detail.value.id
    if (name === 'pause') {
      const paused = body?.paused ?? false
      await setChatPaused(api, { chatId, paused })
      analytics.track('conversation_queue_toggled', { paused })
    }
    else if (name === 'stop') {
      await stopChat(api, { chatId })
      analytics.track('conversation_run_stopped')
    }
    else {
      await compactChat(api, { chatId })
    }

    return true
  }
  catch (e) {
    error.value = (e as Error).message
    return false
  }
  finally { busy.value = false }
}

/** Stops the turn that blocks a ready wait; Cairn then continues with the wait's result. */
async function resumeWait(wakeupId: string) {
  if (!detail.value || busy.value || readOnly.value)
    return
  busy.value = true
  error.value = ''
  try {
    await resumeChatWait(api, { chatId: detail.value.id, wakeupId })
    analytics.track('conversation_wait_resumed')
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally { busy.value = false }
}

const reportResumeDiagnostic = createResumeDiagnosticReporter()

async function resumeQuota() {
  reportResumeDiagnostic({ stage: 'handler-entered' })
  const chat = detail.value
  if (!chat) {
    reportResumeDiagnostic({ stage: 'guard-no-detail' })
    return
  }

  if (busy.value) {
    reportResumeDiagnostic({ stage: 'guard-busy' })
    return
  }

  busy.value = true
  error.value = ''
  try {
    const execution = chat.execution
    const diagnosticProvider = chosenProvider.value
    reportResumeDiagnostic({
      stage: 'run-state',
      runStatus: resumeDiagnosticRunStatus(execution?.status),
      resumeAvailable: execution?.resumeAvailable === true,
      provider: resumeDiagnosticProvider(diagnosticProvider),
    })
    if (execution && ['failed', 'interrupted', 'cancelled'].includes(execution.status)) {
      const turnId = execution.chatExecution?.messageId
      let selection: ResumeExecutionSelection | undefined
      if (execution.resumeAvailable) {
        reportResumeDiagnostic({ stage: 'selection-start' })
        const savedAgent = execution.snapshot?.agent
        const catalog = modelCatalogs[chosenProvider.value].catalog.models
        reportResumeDiagnostic({
          stage: 'catalog-state',
          catalogPresent: catalog.length > 0,
        })
        const selectedModel = model.value || savedAgent?.model || catalog.find(item => item.isDefault)?.model || ''
        const modelRow = (name: string) => findCatalogModel(catalog, chosenProvider.value, name)
          || (!name ? catalog.find(item => item.isDefault) : undefined)
        // A catalog default stays display-only until the picker changes the model draft.
        const selectedModelChanged = !!model.value && model.value !== (savedAgent?.model || '')
        const selectedReasoning = resumeSelectionReasoning(
          resumeReasoningIntent.value,
          reasoning.value,
          savedAgent?.reasoning || '',
          selectedModelChanged,
          modelRow(selectedModel)?.defaultReasoningEffort || '',
        )
        const selectedDisplayedSpeed = savedAgent
          ? pickerAppliedSpeed(chosenProvider.value, modelRow(selectedModel), speed.value, savedAgent.speed)
          : ''
        const selectedSpeed = savedAgent
          ? resumeSelectionSpeed(chosenProvider.value, modelRow(selectedModel), speed.value, savedAgent.speed)
          : ''
        const preserveModel = savedAgent?.model === '' && !model.value
        const selectionModel = preserveModel ? savedAgent.model : selectedModel
        selection = savedAgent
          && chosenProvider.value === savedAgent.provider
          && !!turnId
          && needsResumeSelection(
            selectionModel,
            selectedReasoning,
            selectedDisplayedSpeed,
            savedAgent.model,
            savedAgent.reasoning,
            savedAgent.speed,
          )
          ? {
              model: selectionModel,
              reasoning: selectedReasoning,
              speed: selectedSpeed,
              ...(preserveModel ? { preserveModel: true } : {}),
            }
          : undefined
        reportResumeDiagnostic({ stage: 'selection-ready' })
      }

      reportResumeDiagnostic({ stage: 'resume-attempt' })
      await resumeChat(api, {
        chatId: chat.id,
        turnId,
        selection,
      })
      analytics.track('conversation_run_retried', {
        switch_engine: false,
        coding_agent: diagnosticProvider,
      })
      reportResumeDiagnostic({ stage: 'resume-returned' })
    }

    reportResumeDiagnostic({ stage: 'pause-attempt' })
    await setChatPaused(api, { chatId: chat.id, paused: false })
    reportResumeDiagnostic({ stage: 'pause-returned' })
  }
  catch (e) {
    reportResumeDiagnostic({ stage: 'caught' })
    error.value = (e as Error).message
  }
  finally { busy.value = false }
}

async function resolveDelivery(message: ChatMessage, resend: boolean) {
  if (busy.value || readOnly.value || detail.value?.id !== message.chatId)
    return
  busy.value = true
  error.value = ''
  try {
    await resolveChatDelivery(api, { chatId: message.chatId, messageId: message.id, resend })
  }
  catch (e) { error.value = (e as Error).message }
  finally { busy.value = false }
}

async function update(message: ChatMessage, mode?: 'steer') {
  error.value = ''
  try {
    const reference = { chatId: detail.value!.id, messageId: message.id }
    if (mode)
      await editChatMessage(api, { ...reference, message: { ...message, mode, attachmentIds: message.attachments.map(attachment => attachment.id) } })
    else
      await deleteChatMessage(api, reference)
  }
  catch (e) { error.value = (e as Error).message }
}

function edit(message: ChatMessage) {
  if (hasDraft.value && !editing.value) {
    error.value = 'Send or clear your draft before editing a queued message.'
    return
  }

  editing.value = message.id
  resumeReasoningIntent.value = { kind: 'untouched' }
  clearAttachments()
  attachments.value = [...(message.attachments ?? [])]
  draft.value = message.text
  provider.value = message.provider || currentProvider.value
  model.value = message.model
  reasoning.value = message.reasoning || ''
  planning.value = message.plan === true
  speed.value = message.speed || ''
  textarea.value?.focus()
}

// A turn that failed or stopped returns the messages it never delivered to the person who wrote
// them: they come back to their composer, ahead of any draft, and leave the conversation so no
// other device restores them again. Restoring waits for an edit or a send to finish.
const restored = new Set<string>()
watch([() => detail.value?.messages, () => state.accountId, readOnly, inactive, editing, busy], ([messages]) => {
  const chat = detail.value
  // While switching conversations the previous one is still loaded: its messages are not this draft's.
  if (!chat || chat.id !== selectedChatId.value || !state.accountId || readOnly.value || inactive.value || busy.value)
    return
  // The message being edited came back: the edit becomes an ordinary draft, which already
  // holds it, so only the returned copy is withdrawn.
  const edited = returnedMessages({ ...chat, messages: messages ?? [] }, state.accountId, restored).find(message => message.id === editing.value)
  if (edited) {
    restored.add(edited.id)
    editing.value = null
    void deleteChatMessage(api, { chatId: chat.id, messageId: edited.id }).catch((e: unknown) => {
      if (!(e instanceof ApiError && e.status === 404))
        error.value = (e as Error).message
    })
  }

  if (editing.value)
    return
  const returned = returnedMessages({ ...chat, messages: messages ?? [] }, state.accountId, restored)
  if (!returned.length)
    return
  for (const message of returned)
    restored.add(message.id)
  // A send whose response was lost and whose message came back starts over with a new identifier.
  if (returned.some(message => message.id === submission?.message.id))
    submission = undefined
  // The message comes back as written: its plan request and agent choices included.
  // A draft already written keeps its own agent choices; a plan request stays one either way.
  const empty = !hasDraft.value
  const composer = restoredComposer(returned, draft.value)
  draft.value = composer.text
  restoreAttachments(composer.attachments)
  if (empty) {
    provider.value = composer.provider || currentProvider.value
    model.value = composer.model
    reasoning.value = composer.reasoning
    speed.value = composer.speed
  }

  planning.value = planning.value || composer.plan
  // Another device of the same person may have restored and withdrawn it first.
  void Promise.all(returned.map(message => deleteChatMessage(api, { chatId: chat.id, messageId: message.id })
    .catch((e: unknown) => {
      if (!(e instanceof ApiError && e.status === 404))
        throw e
    })))
    .catch((e: Error) => error.value = e.message)
}, { immediate: true })

// Leaving plan mode is explicit: this queues an ordinary turn in the same conversation,
// with the agent's usual permissions.
async function implementPlan(sourceId: string) {
  if (hasDraft.value || editing.value || active.value || pending.value.length || delivery.value.sending.length)
    return
  writing.value = true
  planning.value = false
  await send('queue', { sourceId, revision: detail.value!.revision })
}

// The view stays mounted across conversations and across new drafts with different contexts.
function loadConversation(id: string | undefined, previousId: string | undefined) {
  if (!id && !previousId && draftKey)
    replaceComposition()

  openedSubagent.value = null
  history.value = false
  showLive.value = false
  sharing.value = false
  forking.value = false
  renaming.value = false
  deletingConversation.value = undefined
  compacting.value = false
  // Coming back to a conversation opens it again, so its current status is not news; the previous
  // conversation's status no longer applies.
  openedId = undefined
  clearTimeout(announcement)
  announcedStatus.value = ''
  detailsOpen.value = false
  // Focus inside the dropdown returns to its trigger rather than to the page.
  menuButton.value?.hide()
  connectionOpen.value = false
  technicalDetailsOpen.value = false
  editing.value = null
  error.value = ''
  clearAttachments()
  provider.value = ''
  model.value = ''
  reasoning.value = ''
  resumeReasoningIntent.value = { kind: 'untouched' }
  const opening = !!createdChat && createdChat.slug === id
  speed.value = ''
  submission = undefined
  const destinationId = opening ? createdChat!.id : selectedChatId.value
  createdChat = undefined
  // A first message keeps its optimistic bubble while the new chat opens.
  if (outgoing.value?.chatId !== destinationId)
    outgoing.value = null
  if (!id) {
    agentId.value = requestedAgent()
    // Keep an explicit project so the server can validate it against the agent's access.
    projectId.value = draftProject.value
  }

  // Plan mode follows the first message into the conversation it created.
  loadDraft({ keepPlanning: opening })
}

watch([chatId, draftAgent, draftProject], ([id], [previousId]) => loadConversation(id, previousId))

function key(event: KeyboardEvent) {
  if (event.key === 'Escape' && !event.isComposing)
    dismissComposer()

  if (event.key !== 'Enter' || event.shiftKey || event.isComposing)
    return
  // Touch keyboards keep Enter for newlines. The visible send button is always available.
  if (window.matchMedia('(pointer: coarse)').matches && !event.ctrlKey && !event.metaKey)
    return
  event.preventDefault()
  void send(editing.value ? editedMode.value : steers.value && !event.altKey ? 'steer' : 'queue')
}
</script>

<template>
  <Modal
    v-if="compacting"
    title="Compact the agent context?"
    @close="closeCompaction"
  >
    <div class="p-6">
      <p>The coding agent summarizes its earlier context to free space in its window. This uses the agent's model, like a short turn.</p>
      <p>Every message stays visible in this conversation. Messages you send meanwhile wait for the compaction to finish.</p>
      <p v-if="detail?.compaction?.reason && !detail.compaction.available" class="text-muted">
        {{ detail.compaction.reason }}
      </p>
      <UiButton :disabled="busy || readOnly || !detail?.compaction?.available" @click="action('compact').then((succeeded) => { if (succeeded) closeCompaction() })">
        Compact context
      </UiButton>
    </div>
  </Modal>
  <Modal
    v-if="detailsOpen"
    title="Chat details"
    sheet
    :return-focus="detailsButton"
    @close="closeDetails"
  >
    <div class="px-3 pb-4">
      <ConversationSummary
        :title="heading?.title || 'New conversation'"
        :agent-name="heading?.agentName || selectedAgent?.name || 'Main agent'"
        :agent-id="heading?.agentId || selectedAgent?.id"
        :provider="heading?.provider"
        :project-name="headerProject"
        :loading="!!route.params.id && !heading"
        :status="detail ? chatStatus : undefined"
        :failed="headerState?.failed"
        :working="working"
        :context="detail?.execution ? context : undefined"
      />
      <RouterLink
        v-if="detail?.requester"
        :to="chatPath({ id: detail.requester.chatId })"
        class="chat-detail-action font-semibold text-accent!"
        @click="detailsOpen = false"
      >
        <Icon :name="CornerDownRight" :size="18" />Delegated by {{ detail.requester.title || 'New conversation' }}
      </RouterLink>
      <div
        v-for="group in actionGroups"
        :key="group.id"
        :role="group.label ? 'group' : undefined"
        :aria-label="group.label || undefined"
      >
        <div v-if="group.id === 'danger'" class="my-1 border-t border-line" />
        <p v-if="group.label" aria-hidden="true" class="m-0! px-2.5 pt-3 pb-1 text-[10.5px] font-semibold uppercase tracking-wider text-muted">
          {{ group.label }}
        </p>
        <button
          v-for="item in group.actions"
          :key="item.id"
          class="chat-detail-action"
          :class="{ 'text-danger!': item.danger }"
          :disabled="item.disabled"
          :aria-label="item.label"
          :aria-describedby="item.hint ? `conversation-action-${item.id}` : undefined"
          :aria-haspopup="item.dialog ? 'dialog' : undefined"
          @click="detailAction(() => item.run(detailsButton))"
        >
          <Icon :name="item.icon" :size="18" /><span class="min-w-0 text-left">
            <span class="block">{{ item.label }}</span><span v-if="item.hint" :id="`conversation-action-${item.id}`" class="block text-2xs leading-snug text-muted">{{ item.hint }}</span>
          </span>
        </button>
      </div>
    </div>
  </Modal>
  <ConversationDeletion
    v-if="deletingConversation"
    :chat="deletingConversation"
    @close="closeDeletion"
    @deleted="() => { deletingConversation = undefined; newConversation('', { focus: false }) }"
  />
  <LiveSessions
    v-if="showLive && detail"
    :key="detail.id"
    :chat-id="detail.id"
    @close="showLive = false"
  />
  <ConversationSharing
    v-if="sharing && detail"
    :key="detail.id"
    :chat-id="detail.id"
    @close="sharing = false"
  />
  <Modal v-if="forking && detail" title="Fork conversation" @close="!forkBusy && (forking = false)">
    <form class="grid min-w-0 gap-4 p-6 phone:p-5" @submit.prevent="createFork">
      <p>Copy delivered messages and finished replies into a new conversation with the same agent and project. It starts with a fresh session, workspace and agent defaults. Files and pending work stay here.</p>
      <label class="min-w-0">Copy through
        <select v-model="forkPoint" class="w-full min-w-0" :disabled="forkBusy || !!forkProposal">
          <option :value="null">Latest message</option>
          <option v-for="point in forkPoints" :key="point.source" :value="point.source">
            {{ point.label }}
          </option>
        </select>
      </label>
      <template v-if="forkProposal">
        <p>Prepare this draft for {{ detail.agentName }} in the new conversation. Review it there before sending.</p>
        <pre class="max-h-52 overflow-auto whitespace-pre-wrap text-sm">{{ forkProposal.text }}</pre>
      </template>
      <p v-if="forkError" role="alert" class="text-sm text-danger">
        {{ forkError }}
      </p>
      <div class="flex justify-end gap-3">
        <UiButton :disabled="forkBusy" @click="forking = false">
          Cancel
        </UiButton>
        <UiButton type="submit" variant="primary" :disabled="forkBusy">
          Fork
        </UiButton>
      </div>
    </form>
  </Modal>
  <ConversationRename
    v-if="renaming && detail"
    :chat="detail"
    @close="closeRename"
    @renamed="renamed"
  />
  <ConnectionSheet
    v-if="connectionOpen"
    :run="detail?.execution"
    :agent="detail?.agentName || selectedAgent?.name || 'Main agent'"
    :project="detail ? detail.projectName : state.projects.find(project => project.id === projectId)?.name"
    :return-focus="connectionOpener ?? detailsButton"
    @close="closeConnection"
  />
  <ConversationTechnicalDetails
    v-if="technicalDetailsOpen && detail?.execution"
    :execution="detail.execution"
    :return-focus="technicalDetailsOpener ?? detailsButton"
    @close="technicalDetailsOpen = false"
  />
  <div class="flex h-full min-h-0 min-w-0 flex-1">
    <div :class="{ 'restoring-motion': restoringMotion }" class="chat-page relative flex h-full min-h-0 min-w-0 flex-1 flex-col gap-3 px-6 pb-4 pt-3 phone:gap-0 phone:px-3 phone:pb-2 phone:pt-[env(safe-area-inset-top)]">
      <ChatSwitcher
        v-if="history"
        :chats="chats"
        :selected="selectedChatId"
        :anchor="switcherAnchor"
        @close="history = false"
        @create="workspaceActions ? workspaceActions.followNewConversation($event) : newConversation()"
        @deleted="id => { if (id === selectedChatId) newConversation('', { focus: false }) }"
      />
      <!-- One row, as on Android: who and what on the left, the panel and the ⋯ menu on the right. -->
      <header class="chat-header flex min-h-15 shrink-0 items-center gap-3 border-b border-line/70 pb-3 phone:h-15 phone:gap-2 phone:pb-0">
        <span role="status" class="sr-only">{{ announcedStatus }}</span>
        <h1 class="sr-only hidden phone:block">
          {{ heading?.title || 'New conversation' }}
        </h1>
        <RouterLink
          v-slot="{ href, navigate }"
          to="/"
          custom
        >
          <a
            :href="href"
            class="hidden size-11 shrink-0 place-items-center rounded-full text-ink hover:bg-hover phone:grid"
            aria-label="Back to the Fil"
            data-responsive-nav="fil-conversation-back"
            @click="workspaceActions ? workspaceActions.returnToPhoneFil($event, navigate) : navigate($event)"
          >
            <Icon :name="ChevronLeft" :size="22" />
          </a>
        </RouterLink>
        <!-- On phones the trigger is the conversation itself: agent, title and where it runs. -->
        <button
          ref="historyButton"
          class="hidden min-w-0 flex-1 items-center justify-start px-0.5 py-1 phone:flex"
          aria-label="Conversations"
          :aria-description="phoneDescription || undefined"
          aria-haspopup="dialog"
          :aria-expanded="history"
          @click="openConversations()"
        >
          <span class="flex min-w-0 items-center gap-2.5">
            <AgentAvatar
              :name="heading?.agentName || selectedAgent?.name || 'Main agent'"
              :identity="heading?.agentId || selectedAgent?.id"
              :size="34"
              :harness="heading?.provider"
              :working="working"
            />
            <span class="min-w-0 text-left">
              <span class="flex min-w-0 items-center gap-1 text-[14px] font-semibold leading-tight text-ink">
                <span class="truncate">{{ heading?.title || 'New conversation' }}</span><Icon :name="ChevronDown" :size="14" class="shrink-0 text-muted" />
              </span>
              <span class="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11.5px] font-normal leading-tight" :class="headerState?.failed ? 'text-danger' : 'text-muted'" :title="connectionDescription || undefined">
                <span class="size-1.5 shrink-0 rounded-full" :class="connectionTone(currentInstallation, state.transportRoute)" />
                <span class="truncate" :data-header-status="headerState ? '' : undefined">{{ headerState?.label || headerProject || headerAgent }}</span>
              </span>
            </span>
          </span>
        </button>
        <div class="flex min-w-0 flex-1 items-center gap-3 phone:hidden">
          <AgentAvatar
            v-if="heading"
            :name="heading.agentName"
            :identity="heading.agentId"
            :size="36"
            :harness="heading.provider"
            :working="working"
          />
          <div class="flex min-w-0 flex-1 items-center gap-2.5 overflow-x-clip text-xs text-muted [overflow-clip-margin:4px]">
            <!-- When the row runs out of room the title (it has a tooltip), project and requester give
                 way; the status and context keep their width up to a share of the row, and the node
                 chip shrinks with the title once both are crowded. -->
            <span v-if="headerProject" class="flex min-w-0 items-center gap-1.5"><Icon :name="FolderGit2" :size="13" class="shrink-0" /><span class="truncate max-w-48">{{ headerProject }}</span><span aria-hidden="true" class="text-muted/60">/</span></span>
            <h1 class="min-w-0 truncate text-base! font-semibold! leading-snug! tracking-tight! text-ink" :title="heading?.title || undefined">
              {{ heading?.title || 'New conversation' }}
            </h1>
            <RouterLink
              v-if="heading?.requester"
              :to="chatPath({ id: heading.requester.chatId })"
              class="flex min-w-0 items-center gap-1.5 font-semibold text-accent hover:underline"
              data-testid="chat-requester"
            >
              <Icon :name="CornerDownRight" :size="13" class="shrink-0" /><span class="truncate max-w-56">Delegated by {{ heading.requester.title || 'New conversation' }}</span>
            </RouterLink>
            <span
              v-if="headerState"
              data-header-status
              class="flex max-w-[45%] shrink-0 items-center gap-1.5 rounded-full px-2.5 leading-6 font-medium"
              :class="headerState.failed ? 'bg-danger-surface text-danger' : 'bg-hover text-muted'"
              :title="headerState.label"
            ><Icon
              v-if="headerState.failed"
              :name="TriangleAlert"
              :size="12"
              class="shrink-0"
            /><span class="truncate">{{ headerState.label }}</span></span>
            <component
              :is="canCompact ? 'button' : 'span'"
              v-if="contextAlert"
              ref="contextPill"
              :aria-description="canCompact ? 'Opens compaction' : undefined"
              class="flex max-w-[25%] shrink-0 items-center gap-1.5 rounded-full px-2.5 leading-6 font-medium tabular-nums"
              :class="(context.percent ?? 0) >= 85 ? 'bg-danger-surface text-danger' : 'bg-warning-surface text-warning'"
              :title="[context.label, ...context.details].join('\n')"
              :aria-haspopup="canCompact ? 'dialog' : undefined"
              data-testid="context-indicator"
              @click="canCompact && openCompactionFromHeader()"
            >
              <span class="truncate">Context {{ detail?.contextUsage?.estimated ? '≈ ' : '' }}{{ context.percent }}%</span>
            </component>
            <NodeExecution
              v-if="detail?.execution && state.installationRole === 'owner'"
              ref="nodeExecution"
              :key="detail.execution.chatId"
              variant="attention"
              :run="detail.execution"
              :fallback-focus="visibleMenuTrigger"
            />
          </div>
        </div>
        <div class="flex shrink-0 items-center gap-1">
          <button
            v-if="activity"
            :class="[iconButton, { 'bg-hover text-accent!': panelOpen || sideOpen }]"
            class="relative pointer-coarse:size-10!"
            aria-label="Conversation panel"
            :aria-expanded="panelOpen || sideOpen"
            :title="fileCount ? `Prompts and files (${fileCount})` : 'Conversation panel'"
            @click="togglePanel($event.currentTarget as HTMLElement)"
          >
            <Icon :name="PanelRight" :size="19" />
            <span v-if="fileCount" aria-hidden="true" class="absolute right-0 top-0 grid h-4 min-w-4 place-items-center rounded-full bg-accent px-1 text-[10px] font-bold text-on-brand">{{ fileCount }}</span>
          </button>
          <MenuButton
            ref="menuButton"
            label="Chat details"
            :width="300"
            :trigger-class="[iconButton, 'phone:hidden! pointer-coarse:size-10!']"
            :describedby="['conversation-summary', compactionHint].filter(Boolean).join(' ')"
          >
            <template #trigger>
              <Icon :name="MoreHorizontal" :size="20" />
            </template>
            <template #header>
              <ConversationSummary
                id="conversation-summary"
                :title="heading?.title || 'New conversation'"
                :agent-name="heading?.agentName || selectedAgent?.name || 'Main agent'"
                :agent-id="heading?.agentId || selectedAgent?.id"
                :provider="heading?.provider"
                :project-name="headerProject"
                :loading="!!route.params.id && !heading"
                :status="detail ? chatStatus : undefined"
                :failed="headerState?.failed"
                :working="working"
                :context="detail?.execution ? context : undefined"
              />
            </template>
            <template #default="{ select }">
              <div
                v-for="group in actionGroups"
                :key="group.id"
                :role="group.label ? 'group' : undefined"
                :aria-label="group.label || undefined"
              >
                <div v-if="group.id === 'danger'" role="separator" class="my-1 h-px bg-line" />
                <p v-if="group.label" aria-hidden="true" class="m-0! px-2.5 pt-2.5 pb-1 text-[10.5px] font-semibold uppercase tracking-wider text-muted">
                  {{ group.label }}
                </p>
                <button
                  v-for="item in group.actions"
                  :key="item.id"
                  type="button"
                  role="menuitem"
                  tabindex="-1"
                  class="menu-item"
                  :class="{ 'text-danger!': item.danger }"
                  :disabled="item.disabled"
                  :aria-label="item.label"
                  :aria-describedby="item.hint ? `conversation-action-${item.id}` : undefined"
                  :aria-haspopup="item.dialog ? 'dialog' : undefined"
                  @click="select(() => item.run(menuButton?.trigger))"
                >
                  <Icon :name="item.icon" :size="16" :class="item.danger ? '' : 'text-muted'" /><span class="min-w-0">
                    <span class="block">{{ item.label }}</span><span v-if="item.hint" :id="`conversation-action-${item.id}`" class="block text-2xs leading-snug text-muted">{{ item.hint }}</span>
                  </span>
                </button>
              </div>
            </template>
          </MenuButton>
          <button
            ref="detailsButton"
            :class="iconButton"
            class="hidden! phone:inline-flex!"
            aria-label="Chat details"
            aria-haspopup="dialog"
            :aria-expanded="detailsOpen"
            @click="detailsOpen = true"
          >
            <Icon :name="MoreHorizontal" :size="20" />
          </button>
        </div>
      </header>
      <ChatSideQuestions
        v-if="detail"
        ref="sideQuestions"
        :chat-id="detail.id"
        :questions="detail.sideQuestions || []"
        :timeline="timeline"
        :can-ask="!readOnly && !!detail.canAskSideQuestion"
        :reason="detail.sideQuestionReason"
        :provider="detail.provider"
        :docked="docked"
        @back="backToPanel"
        @close="closePanel"
        @reveal="revealSideReply"
      />
      <!-- Retire the desktop transition with its layout, even mid-exit, before the drawer takes over. -->
      <Transition v-if="docked" name="conversation-panel">
        <aside
          v-if="panelOpen && activity"
          v-show="!subagentTeam"
          class="absolute right-6 top-1/2 z-10 flex max-h-[calc(100%-168px)] w-80 -translate-y-1/2 flex-col overflow-hidden rounded-[22px] border border-line/80 bg-raised shadow-[0_3px_8px_#10182806,0_14px_38px_#1018280d]"
          aria-label="Conversation panel"
        >
          <ConversationPanel ref="overview" v-bind="panelProps" />
        </aside>
      </Transition>
      <aside
        v-if="subagentTeam && docked"
        ref="subagentActivity"
        class="absolute inset-y-[84px] right-6 z-10 w-100 overflow-hidden rounded-[22px] border border-line bg-raised shadow-lg"
        aria-label="Subagent activity"
      >
        <SubagentPanel
          :class="{ 'restoring-motion': restoringMotion }"
          :team="subagentTeam"
          :selected="openedSubagent!"
          :active="runActive"
          @select="openedSubagent = $event"
          @close="closeSubagent"
        />
      </aside>
      <div ref="chatBody" class="flex min-h-0 flex-1 flex-col motion-safe:transition-[margin] motion-safe:duration-260 motion-safe:ease-[var(--ease-signal)]" :class="docked && (subagentTeam || sideOpen ? 'mr-104' : panelOpen && 'mr-84')">
        <section
          class="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
          :style="{ '--dock-overlap': `${dockOverlap}px` }"
          :aria-busy="!!route.params.id && !detail"
          aria-label="Chat workspace"
          @click.capture="returnToReading"
        >
          <!-- A floating pill, as on Android: connection status never moves the conversation. -->
          <p v-if="connectionNotice" role="status" class="pointer-events-none absolute top-3 left-1/2 z-10 m-0! -translate-x-1/2 rounded-full border border-line bg-surface/95 px-3 py-1.5 text-xs whitespace-nowrap text-muted shadow-[0_4px_16px_#0000000f] backdrop-blur-sm">
            {{ connectionNotice }}
          </p>
          <!-- As on Android, a conversation never read before opens on the outline of a
               conversation under the header the Fil names. It appears only when opening takes
               a moment, so a quick open goes straight to the conversation. -->
          <div v-if="route.params.id && !detail" role="status" class="opening-loader mx-auto flex w-full max-w-3xl flex-1 flex-col justify-end gap-3 px-6 pb-10">
            <span aria-hidden="true" class="ml-auto h-11 w-2/5 animate-pulse rounded-card bg-hover" />
            <span aria-hidden="true" class="h-3.5 w-1/5 animate-pulse rounded bg-hover" />
            <span aria-hidden="true" class="h-3.5 w-4/5 animate-pulse rounded bg-hover" />
            <span aria-hidden="true" class="h-3.5 w-3/5 animate-pulse rounded bg-hover" />
            <span class="mt-2 text-center text-xs text-muted">Loading conversation…</span>
          </div>
          <div v-else-if="inactive" class="m-auto w-full max-w-xl px-6 py-12 text-center">
            <h2 class="mb-3 text-xl">
              Permanently deleting conversation…
            </h2>
            <p class="mb-5 text-sm text-muted">
              This conversation cannot be restored. Its messages and working files are being removed.
            </p>
            <UiAlert v-if="error || detail?.lifecycleError" class="mb-4">
              {{ error || detail?.lifecycleError }}
            </UiAlert>
          </div>
          <div v-else-if="!detail?.execution && !timeline.length && !delivery.sending.length" class="flex min-h-0 flex-1 flex-col overflow-auto px-6 pb-[8vh] pt-8 text-center phone:px-2 phone:py-5">
            <div class="m-auto flex w-full max-w-170 shrink-0 flex-col items-center">
              <AgentAvatar
                v-if="selectedAgent"
                :name="selectedAgent.name"
                :identity="selectedAgent.id"
                :size="56"
                class="mb-4"
              />
              <h2 class="mb-7 text-[30px] font-semibold tracking-tight phone:text-2xl">
                What are we building?
              </h2>
              <ResourceListStatus
                v-if="!route.params.id && !targetReady && !noAgent"
                kind="agents"
                errors-only
              />
              <div v-if="!route.params.id && agents.length" class="mb-6 grid w-full gap-4 text-left">
                <fieldset :disabled="busy" class="min-w-0">
                  <legend class="mb-2 text-xs font-semibold text-muted">
                    Agent
                  </legend>
                  <div class="grid grid-cols-3 gap-2 phone:grid-cols-2">
                    <label
                      v-for="agent in agents"
                      :key="agent.id"
                      class="relative flex min-h-14 min-w-0 cursor-pointer flex-row! items-center gap-2.5! rounded-card border border-line bg-surface px-2.5 py-2 text-sm! font-semibold! text-ink! hover:bg-hover has-checked:border-accent/65 has-checked:bg-soft has-disabled:cursor-default has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-accent"
                    >
                      <input
                        v-model="agentId"
                        type="radio"
                        name="chat-agent"
                        :value="agent.id"
                        class="absolute inset-0 z-1 m-0 size-full cursor-inherit opacity-0"
                      >
                      <AgentAvatar :name="agent.name" :identity="agent.id" :size="32" />
                      <span class="min-w-0 flex-1 wrap-anywhere">{{ agent.name }}</span>
                      <span
                        aria-hidden="true"
                        class="grid size-4 shrink-0 place-items-center rounded-full border"
                        :class="agentId === agent.id ? 'border-transparent bg-brand text-on-brand' : 'border-control phone:hidden'"
                      >
                        <Icon v-if="agentId === agent.id" :name="Check" :size="11" />
                      </span>
                    </label>
                  </div>
                </fieldset>
                <fieldset :disabled="busy" class="min-w-0">
                  <legend class="mb-2 text-xs font-semibold text-muted">
                    Project
                  </legend>
                  <div class="flex flex-wrap gap-1.5">
                    <label
                      v-for="project in projects"
                      :key="project.value"
                      class="relative inline-flex! min-h-9 max-w-full cursor-pointer flex-row! items-center gap-2 rounded-full border border-line bg-surface px-3 py-1 text-ink! hover:bg-hover has-checked:border-accent/65 has-checked:bg-soft has-disabled:cursor-default has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-accent"
                    >
                      <input
                        v-model="projectId"
                        type="radio"
                        name="chat-project"
                        :value="project.value"
                        class="absolute inset-0 z-1 m-0 size-full cursor-inherit opacity-0"
                      >
                      <span aria-hidden="true" class="grid size-3 shrink-0 place-items-center">
                        <span v-if="projectId === project.value" class="grid size-3 place-items-center rounded-full bg-brand text-on-brand">
                          <Icon :name="Check" :size="9" />
                        </span>
                        <span
                          v-else
                          class="size-1.75 rounded-full"
                          :class="project.value ? '' : 'border border-muted'"
                          :style="project.value ? { background: identityColor(project.value) } : undefined"
                        />
                      </span>
                      <span class="min-w-0 wrap-anywhere">{{ project.label }}</span>
                    </label>
                  </div>
                </fieldset>
              </div>
              <div v-if="!detail" class="flex flex-wrap justify-center gap-2">
                <button
                  v-for="idea in ['Explore this project', 'Review recent changes', 'Help me build…']"
                  :key="idea"
                  class="rounded-full bg-surface px-4 py-2.5 text-xs text-muted hover:bg-hover hover:text-ink"
                  @click="draft = idea; textarea?.focus()"
                >
                  {{ idea }}
                </button>
              </div>
            </div>
          </div>
          <ActivityFeed
            v-else
            ref="activity"
            :key="streamPath"
            :cache-key="streamPath"
            :position="live.position"
            :deliverables="deliverables"
            :outcome="detail?.execution?.status === 'succeeded' ? detail.execution.outcome : null"
            :sending="delivery.sending"
            :events="events"
            :timeline="timeline"
            :read-only="readOnly"
            :quota="quota"
            :chat-id="detail?.id"
            :coding-agent-switch="detail?.codingAgentSwitch"
            :can-manage-accounts="state.installationRole === 'owner'"
            :busy="busy"
            :wakeup="liveWait"
            :active="detail?.execution?.status === 'running' && !quota"
            :awaiting="awaitingReply"
            :queued="detail?.execution?.status === 'queued' && !waitNotice"
            :suspended="suspended"
            :agent-id="detail?.agentId || selectedAgent?.id"
            :agent="detail?.agentName || selectedAgent?.name || 'Main agent'"
            :task="detail?.title || 'New conversation'"
            :more="live.hasOlder.value"
            :loading-older="live.loadingOlder.value"
            :older-error="live.olderError.value"
            :loading="catchingUp"
            :trimmed="0"
            :skills="skillNames"
            :subagent-bar="panelOpen && subagentBar"
            :can-ask="!readOnly && !!detail?.canAskSideQuestion"
            :fork-sources="forkSources"
            :side-questions="sideQuestionCounts"
            :panel-open="panelOpen || sideOpen"
            compact-toolbar
            chat
            :can-draft-results="!readOnly && !editing && !busy && !inactive && !noAgent"
            :can-implement="!readOnly && !hasDraft && !editing && !busy && !inactive && !active && !pending.length && !delivery.sending.length"
            @toggle-panel="togglePanel"
            @draft-results="appendResults"
            @fork="openFork"
            @ask="sideQuestions?.ask($event)"
            @side-questions="sideQuestions?.show($event)"
            @resume-quota="resumeQuota"
            @coding-agent-switched="switchedCodingAgent"
            @load="live.loadOlder"
            @position="live.savePosition"
            @implement="implementPlan"
            @pause-wait="busy || action('pause', { paused: true })"
            @resume-wait="resumeWait"
          >
            <template #announcements>
              <p class="sr-only" role="status" data-testid="side-question-status">
                {{ sideQuestionIndicator && sideQuestionIndicator.kind !== 'idle' && sideQuestionIndicator.kind !== 'saved' ? sideQuestionIndicator.label : '' }}
              </p>
            </template>
          </ActivityFeed>
          <div
            v-if="!inactive"
            ref="dock"
            :class="{ 'chat-dock': feedShown, 'is-compact': compactComposer }"
            class="mx-auto w-full max-w-205 shrink-0 px-5 pb-1 pt-3 phone:px-0 phone:pt-2"
          >
            <UiNotice
              v-if="detail?.environmentExpired"
              role="status"
              class="mb-3"
              tone="info"
            >
              <p>
                <strong class="font-semibold">Environment expired.</strong>
                Send a message to restart with history. Unpushed changes are lost.
              </p>
              <p v-if="detail.environmentError">
                Cleanup will retry: {{ detail.environmentError }}
              </p>
            </UiNotice>
            <ChatQuestions
              v-if="detail"
              :questions="detail.questions || []"
              :active="active"
              :suspended="suspended"
              :highlighted="typeof route.query.question === 'string' ? route.query.question : undefined"
              :read-only="readOnly"
            />
            <UiNotice
              v-if="noAgent"
              role="note"
              class="mb-3"
              tone="info"
              :icon="Lock"
              title="No agent available to you yet"
            >
              <p>
                You can read every conversation in this installation. To start one, ask the installation owner to give you access to an agent.
              </p>
            </UiNotice>
            <UiNotice
              v-if="readOnly"
              role="note"
              class="mb-3"
              tone="info"
              :icon="Lock"
              title="You can follow this conversation"
            >
              <p>
                {{ readOnlyText }}
              </p>
            </UiNotice>
            <section
              v-if="openCodeRegionBlocked && !dismissedError"
              role="alert"
              aria-label="OpenCode Privacy settings"
              class="mb-3 rounded-card border border-warning/25 bg-surface p-4 phone:p-3.5"
            >
              <div class="flex items-start gap-3">
                <span class="grid size-8 shrink-0 place-items-center rounded-lg bg-warning/10 text-warning"><Icon :name="Shield" :size="17" /></span>
                <div class="min-w-0 flex-1">
                  <h3 class="text-sm font-semibold text-ink">
                    This model needs a Privacy change
                  </h3>
                  <p class="mt-1 text-xs leading-relaxed text-muted">
                    OpenCode Go requires <strong class="text-ink">Global</strong> regions for this model. Review your workspace’s <strong class="text-ink">Privacy</strong> settings, or choose another model to keep your current settings.
                  </p>
                </div>
                <button
                  type="button"
                  :class="iconButton"
                  class="shrink-0"
                  aria-label="Dismiss error"
                  @click="dismissedError = true"
                >
                  <Icon :name="X" :size="14" />
                </button>
              </div>
              <div class="mt-3 flex flex-wrap items-center gap-2">
                <a
                  href="https://opencode.ai/console/"
                  target="_blank"
                  rel="noopener noreferrer"
                  class="inline-flex min-h-9 items-center gap-1.5 rounded-lg bg-accent px-3 text-xs font-semibold text-surface"
                >OpenCode settings<Icon :name="ArrowUpRight" :size="14" /></a>
                <!-- A message that went back to the composer is retried by sending it again. -->
                <UiButton
                  v-if="!readOnly && !returnedTurn"
                  size="small"
                  :disabled="busy"
                  @click="action('pause', { paused: false })"
                >
                  Retry response
                </UiButton>
              </div>
              <p v-if="!readOnly" class="mt-2.5 text-2xs text-muted">
                To keep your current Privacy settings, <NewConversationLink :query="{ agent: detail?.agentId, project: detail?.projectId || undefined }" class="font-medium text-accent underline">
                  choose another model in a new conversation
                </NewConversationLink>. This conversation and its files stay saved.
              </p>
            </section>
            <UiNotice
              v-else-if="visibleError && !dismissedError && !errorShown"
              role="alert"
              tone="danger"
              class="error mb-3"
            >
              {{ visibleError }}
              <template #action>
                <button
                  :class="iconButton"
                  class="shrink-0"
                  aria-label="Dismiss error"
                  @click="dismissedError = true"
                >
                  <Icon :name="X" :size="14" />
                </button>
              </template>
            </UiNotice>
            <MotionCollapse>
              <RecoveryNotice
                v-if="recovery && !quota"
                :recovery="recovery"
                :busy="busy"
                @cancel="action('stop')"
              />
            </MotionCollapse>
            <UiNotice
              v-if="waitNotice && !quota && !recovery"
              role="status"
              class="mb-3"
              :tone="waitNotice.account ? 'warning' : 'info'"
              :icon="waitNotice.account ? KeyRound : Hourglass"
              :title="waitNotice.account ? `${waitNotice.account} account needed` : undefined"
            >
              <p>
                {{ waitNotice.message }}
              </p>
              <RouterLink v-if="waitNotice.account && state.installationRole === 'owner'" to="/connections" class="mt-1 inline-flex font-semibold text-accent underline">
                Open Connections
              </RouterLink>
            </UiNotice>
            <details v-if="unconfirmed.length" class="mb-3 max-h-[35dvh] overflow-y-auto rounded-card border border-line bg-surface p-3 text-xs">
              <summary class="cursor-pointer font-semibold">
                Delivery unconfirmed ({{ unconfirmed.length }})
              </summary>
              <p class="mt-2 text-muted">
                The agent may already have read these messages. Resending queues another copy with its files. Dismiss hides the notice for everyone.
              </p>
              <div v-for="message in unconfirmed" :key="message.id" class="mt-3 border-t border-line pt-2">
                <p v-if="message.text" class="whitespace-pre-wrap wrap-anywhere">
                  {{ message.text }}
                </p>
                <MessageAttachments v-if="message.attachments?.length" :attachments="message.attachments" class="mt-2 items-start!" />
                <p v-if="message.requiresPlanApproval" class="mt-2 text-muted">
                  Review the current plan before approving it again.
                </p>
                <div v-if="!readOnly" class="mt-2 flex gap-4">
                  <button
                    v-if="!message.questionId && !message.requiresPlanApproval"
                    type="button"
                    class="text-accent"
                    :disabled="busy"
                    @click="resolveDelivery(message, true)"
                  >
                    Resend
                  </button>
                  <button
                    type="button"
                    class="text-muted"
                    :disabled="busy"
                    @click="resolveDelivery(message, false)"
                  >
                    Dismiss
                  </button>
                </div>
              </div>
            </details>
            <!-- Each conversation shows its own bar: switching shows the next one at rest. -->
            <PlanBar v-if="currentPlan" :key="streamPath" :plan="currentPlan" />
            <form
              ref="composerForm"
              class="chat-composer relative rounded-card border border-line bg-surface p-1 focus-within:border-focus-ring"
              @submit.prevent="send(editing ? editedMode : steers ? 'steer' : 'queue')"
              @dragenter.prevent="dragging++"
              @dragover.prevent
              @dragleave.prevent="dragging = Math.max(0, dragging - 1)"
              @drop.prevent="dropFiles"
              @paste="pasteFiles"
            >
              <!-- Queued follow-ups open the composer itself, sharing its border and corners, as on Android. -->
              <!-- A pause that holds the queue keeps its Resume; after a Stop or failure the next message resumes instead. -->
              <template v-if="pending.length || held">
                <QueueStrip
                  :read-only="readOnly"
                  :pending="pending"
                  :models="codexModels"
                  :paused="!!detail?.paused"
                  :working="active"
                  :busy="busy"
                  @steer="update($event, 'steer')"
                  @edit="edit"
                  @remove="update"
                  @toggle-pause="action('pause', { paused: !detail?.paused })"
                />
                <hr class="mx-3 border-line">
              </template>
              <div class="composer-body px-3 pt-2 pb-2">
                <div v-if="dragging && !readOnly && !noAgent" class="pointer-events-none absolute inset-0 z-10 flex items-center justify-center gap-2 rounded-card border-2 border-dashed border-accent bg-surface/95 text-sm font-semibold text-accent">
                  <Icon :name="Paperclip" :size="20" />Drop files here
                </div>
                <div v-if="editing" class="mb-2 flex items-center justify-between text-[11px] text-accent">
                  Editing queued message<button
                    type="button"
                    :class="iconButton"
                    aria-label="Cancel edit"
                    @click="editing = null; draft = ''; clearAttachments()"
                  >
                    <Icon :name="X" :size="14" />
                  </button>
                </div>
                <ComposerAttachments
                  v-if="attachments.length"
                  :attachments="attachments"
                  :previews="previews"
                  :states="attachmentStates"
                  :disabled="busy"
                  class="mb-1.5"
                  @remove="removeAttachment"
                />
                <p
                  v-if="planBlocked"
                  role="status"
                  class="px-2 text-sm text-danger"
                  data-testid="plan-unavailable"
                >
                  {{ planUnavailableMessage }}
                </p>
                <div class="composer-entry">
                  <SkillTextarea
                    ref="textarea"
                    v-model="draft"
                    :compact="compactComposer"
                    :skills="skills"
                    aria-label="Message"
                    :disabled="readOnly || noAgent"
                    :placeholder="compactComposer ? `Message ${headerAgent}…` : readOnly || noAgent ? 'Only people with access to this agent can write here' : planRequested ? 'Describe what to plan… The agent proposes without changing anything' : liveWait?.wakeup ? (held ? 'Add to the queue — this cancels the wait' : 'Reply now — this cancels the wait') : steers ? 'Message the agent while it works…' : responding ? 'Add a follow-up…' : skills.length ? 'Message your agent… Type $ for skills' : 'Message your agent…'"
                    :rows="feedShown ? 1 : 2"
                    maxlength="50000"
                    @focus="beginWriting"
                    @input="beginWriting"
                    @click="beginWriting"
                    @keydown="key"
                    @skills-open="refreshSkills().catch(() => {})"
                  />
                </div>
                <div class="composer-tools flex items-center justify-between gap-2 pt-2">
                  <div class="flex min-w-0 flex-1 items-center gap-1">
                    <AttachMenu
                      :trigger-class="iconButton"
                      :disabled="busy || readOnly || noAgent || attachments.length >= MAX_ATTACHMENTS"
                      @files="addFiles"
                    />
                    <div v-show="!compactComposer" class="contents" @click.capture="beginWriting">
                      <AssistantPicker
                        ref="assistantPicker"
                        v-model:provider="chosenProvider"
                        v-model:model="model"
                        v-model:reasoning="reasoning"
                        v-model:speed="speed"
                        :inherit="!!inheritedAssistant"
                        :default-model="inheritedAssistant?.model || ''"
                        :default-reasoning="inheritedAssistant?.reasoning || ''"
                        :default-speed="inheritedAssistant?.speed || ''"
                        :default-source="inheritConversation ? 'conversation' : 'agent'"
                        :switching="switchingProvider"
                        :saved-assistant="savedAssistant"
                        :disabled="busy || readOnly || noAgent"
                        @reasoning-choice="setResumeReasoningIntent"
                      />
                      <button
                        v-if="planAllowed || planRequested"
                        type="button"
                        class="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-full px-3 text-sm font-medium disabled:opacity-50"
                        :class="planRequested ? 'bg-soft text-accent' : 'text-muted hover:bg-hover'"
                        :aria-pressed="planRequested"
                        aria-label="Plan first"
                        :title="planAllowed && planAvailable ? 'Plan first: the agent explores and proposes an approach without changing files, using the network from its shell or calling tools with external effects. Implement it afterwards in this conversation.' : planUnavailableMessage"
                        :disabled="busy || ((!planAllowed || !planAvailable) && !planRequested)"
                        data-testid="plan-toggle"
                        @click="planning = !planning"
                      >
                        <Icon :name="NotebookPen" :size="15" />Plan
                      </button>
                    </div>
                  </div>
                  <!-- As on Android: during a reply, sending joins the agent's turn and the clock queues
                       the message for the next one; stop when the field is empty. Without access a
                       leftover draft cannot be sent, so stopping stays offered. -->
                  <div class="flex shrink-0 items-center gap-1">
                    <button
                      v-if="steers && !editing && hasDraft && !readOnly"
                      type="button"
                      class="round-action bg-soft text-accent"
                      aria-label="Send after this turn"
                      title="Send after this turn (Alt + Enter)"
                      :disabled="busy || !canSend"
                      @click="send('queue')"
                    >
                      <Icon :name="Clock" :size="16" />
                    </button>
                    <button
                      v-if="canFoldComposer && (compactComposer || !hasDraft)"
                      type="button"
                      class="round-action text-muted hover:bg-hover"
                      :aria-expanded="!compactComposer"
                      :aria-label="compactComposer ? 'Expand composer' : 'Collapse composer'"
                      @click="toggleComposer"
                    >
                      <Icon :name="compactComposer ? ChevronUp : ChevronDown" :size="19" />
                    </button>
                    <button
                      v-else-if="(canStopRun(detail?.execution) || detail?.wakeup) && !editing && (!hasDraft || readOnly)"
                      type="button"
                      class="round-action border border-line text-coral"
                      :aria-label="scheduled ? 'Cancel scheduled wait' : 'Stop response'"
                      aria-description="This also stops all active delegated tasks."
                      :title="scheduled ? 'Cancel scheduled wait, pause the queue and stop all active delegated tasks' : 'Stop response and all active delegated tasks'"
                      :disabled="busy"
                      @click="action('stop')"
                    >
                      <span class="size-3 rounded-[3px] bg-current" />
                    </button>
                    <button
                      v-else
                      type="submit"
                      class="round-action"
                      :class="canSend && !busy ? 'bg-accent text-surface' : 'bg-ink/10 text-ink/40'"
                      :aria-label="submitting ? 'Sending…' : editing ? 'Save' : steers ? 'Send now' : responding || held ? 'Queue' : 'Send'"
                      :title="editing ? 'Save' : steers ? 'Send now: the agent reads it during its turn' : responding || held ? 'Add to the queue' : 'Send'"
                      :disabled="busy || !canSend"
                    >
                      <Icon
                        v-if="submitting"
                        :name="LoaderCircle"
                        :size="18"
                        class="animate-spin"
                      />
                      <Icon v-else :name="editing ? Check : !steers && (responding || held) ? Plus : ArrowUp" :size="18" />
                    </button>
                  </div>
                </div>
              </div>
            </form>
          </div>
        </section>
      </div>
    </div>
    <Modal
      v-if="panelOpen && activity && !docked"
      title="Conversation panel"
      floating
      drawer
      headless
      @close="closePanel"
    >
      <ConversationPanel ref="overview" v-bind="panelProps" />
    </Modal>
  </div>
  <Modal
    v-if="subagentTeam && !docked"
    title="Subagent activity"
    drawer
    headless
    @close="closeSubagent"
  >
    <SubagentPanel
      :class="{ 'restoring-motion': restoringMotion }"
      :team="subagentTeam"
      :selected="openedSubagent!"
      :active="runActive"
      @select="openedSubagent = $event"
      @close="closeSubagent"
    />
  </Modal>
</template>

<style scoped>
@media (prefers-reduced-motion: no-preference) {
  .conversation-panel-enter-active,
  .conversation-panel-leave-active {
    transition: transform 260ms var(--ease-signal), opacity 180ms ease;
    transform-origin: center right;
  }
  .conversation-panel-enter-from,
  .conversation-panel-leave-to {
    transform: translateX(24px) scale(.97);
    opacity: 0;
    pointer-events: none;
  }
}
.chat-detail-action {
  display: flex;
  align-items: center;
  gap: 12px;
  min-height: 48px;
  width: 100%;
  padding: 8px 10px;
  text-align: left;
  font-size: 12px;
}
.chat-detail-action:hover { color: var(--color-accent); }
.chat-detail-action:disabled { opacity: .5; cursor: default; }
.round-action {
  display: grid;
  width: 40px;
  height: 40px;
  flex-shrink: 0;
  place-items: center;
  border-radius: 9999px;
  transition: background-color .15s, color .15s, opacity .15s;
}
.round-action:disabled { opacity: .5; cursor: default; }
</style>
