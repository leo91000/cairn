<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type {
  Chat,
  ChatDetail,
  ChatMessage,
} from '../../../../packages/contracts/chats'
import type { ChatGoalAction } from '../../../../packages/contracts/generated/typescript/ChatGoalAction'
import type { ChatMessageInput } from '../../../../packages/contracts/generated/typescript/ChatMessageInput'
import type { ResumeExecutionSelection } from '../../../../packages/contracts/generated/typescript/ResumeExecutionSelection'
import type { StartModelComparisonInput } from '../../../../packages/contracts/generated/typescript/StartModelComparisonInput'
import type { SeenMove } from '../chat-fallback'
import type { LiveWait } from '../chat-wait'
import type { ConversationAction } from '../components/ConversationPanel.vue'
import type { CachedHistory } from '../history-cache'
import type { ResumeReasoningIntent } from '../speeds'
import type { ImageExport } from '../use-chat-attachments'
import type { VisualSource } from '../visual-context'
import {
  computed,
  defineAsyncComponent,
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
import { resolveChatDelivery } from '../../../../packages/contracts/generated/resolveChatDelivery'
import { resumeChat } from '../../../../packages/contracts/generated/resumeChat'
import { resumeChatWait } from '../../../../packages/contracts/generated/resumeChatWait'
import { sendChatMessage } from '../../../../packages/contracts/generated/sendChatMessage'
import { setChatPaused } from '../../../../packages/contracts/generated/setChatPaused'
import { startModelComparison } from '../../../../packages/contracts/generated/startModelComparison'
import { stopChat } from '../../../../packages/contracts/generated/stopChat'
import { updateChatGoal } from '../../../../packages/contracts/generated/updateChatGoal'
import { sameReason } from '../activity'
import { activityPathKey, expandFoldedKey } from '../activity-details'
import {
  agentForProject,
  canDirectChat,
  canUseAgent,
  chatAccessList,
  defaultAgent,
  readOnlyNotice,
  worksIn,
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
  shownWaitNotice,
} from '../chat-delivery'
import {
  chatFallbackNotice,
  firstModelSelection,
  followMove,
  leftWithFirstModel,
  returnsToFirstModel,
} from '../chat-fallback'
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
import ChatFollowups from '../components/ChatFollowups.vue'
import ChatGithubLinks from '../components/ChatGithubLinks.vue'
import ChatQuestions from '../components/ChatQuestions.vue'
import ChatSecretRequests from '../components/ChatSecretRequests.vue'
import ChatSideQuestions from '../components/ChatSideQuestions.vue'
import ChatSwitcher from '../components/ChatSwitcher.vue'
import ComposerAttachments from '../components/ComposerAttachments.vue'
import ComposerDictation from '../components/ComposerDictation.vue'
import ComposerTarget from '../components/ComposerTarget.vue'
import ConnectionSheet from '../components/ConnectionSheet.vue'
import ConversationDeletion from '../components/ConversationDeletion.vue'
import ConversationFork from '../components/ConversationFork.vue'
import ConversationPanel from '../components/ConversationPanel.vue'
import ConversationRename from '../components/ConversationRename.vue'
import ConversationSharing from '../components/ConversationSharing.vue'
import ConversationTechnicalDetails from '../components/ConversationTechnicalDetails.vue'
import ConversationTitle from '../components/ConversationTitle.vue'
import FilHome from '../components/FilHome.vue'
import GoalBar from '../components/GoalBar.vue'
import Icon from '../components/Icon.vue'
import LiveSessions from '../components/LiveSessions.vue'
import MessageAttachments from '../components/MessageAttachments.vue'
import Modal from '../components/Modal.vue'
import ModelComparison from '../components/ModelComparison.vue'
import ModelComparisonDialog from '../components/ModelComparisonDialog.vue'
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
import VisualComparison from '../components/VisualComparison.vue'
import VisualEditor from '../components/VisualEditor.vue'
import { contextNeedsAttention, contextSummary } from '../context-usage'
import { drawerSwipe } from '../conversation-drawers'
import { useConversationSide } from '../conversation-side'
import { useDictations } from '../dictation-sessions'
import { takeTransferredConversationText } from '../draft-transfer'
import { needsAnswer, recentPairs } from '../fil-home'
import { launchMessage } from '../first-send'
import {
  commandText,
  goalCommand,
  goalDraft,
  goalProblem,
} from '../goal'
import { savedIsCurrent } from '../history-cache'
import {
  ArrowUp,
  ArrowUpRight,
  CalendarClock,
  Check,
  ChevronDown,
  ChevronUp,
  Clock,
  FileCode,
  GitBranch,
  GitFork,
  Hourglass,
  Info,
  KeyRound,
  Layers,
  LoaderCircle,
  Lock,
  Minimize2,
  NotebookPen,
  PanelLeft,
  PanelRight,
  Paperclip,
  Pause,
  Pencil,
  Play,
  Plug,
  Plus,
  Repeat,
  Settings,
  Share2,
  Shield,
  Square,
  Trash2,
  X,
  Zap,
} from '../icons'
import { installationKey, routeLabel } from '../installation-context'
import { provideLiveMoments } from '../live-moments'
import { findCatalogModel } from '../model-selection'
import { modelCatalogs } from '../models'
import { focusAndReveal } from '../navigation-focus'
import {
  draftTarget,
  nextAgent,
  NO_PROJECT,
  plainDraft,
  shownProject,
} from '../new-conversation'
import { useReadWhileOpen } from '../reads'
import { useRetryState } from '../run-retry'
import {
  canStopRun,
  exclusiveSuspensionLabel,
  headerStatus,
  isExclusivelySuspended,
} from '../run-status'
import { secretDraft } from '../secret-draft'
import { redactSecrets } from '../sensitive-text'
import { phoneLayoutKey } from '../settings-paths'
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
import { flatten } from '../visual-context'
import { workspaceActionsKey, workspaceFilKey } from '../workspace-actions'
import {
  activeWorkingDraftId,
  captureWorkspaceDraftScope,
  migrateWorkspaceDraft,
  onDraftCleanup,
  prepareWorkspaceDraftSend,
  projectVocabularyKey,
  readWorkspaceDraft,
  reconcileConversationDraft,
  saveDraftTarget,
  saveWorkspaceDraft,
  workspaceDraftKey,
  workspaceDraftStorageScope,
} from '../workspace-drafts'
import { chatPath } from '../workspace-links'

const router = useRouter()
const route = useRoute()
const workspaceActions = inject(workspaceActionsKey)
const sidebarCollapsed = workspaceActions?.sidebarCollapsed ?? ref(false)

function toggleSidebar() {
  sidebarCollapsed.value = !sidebarCollapsed.value
  analytics.track('workspace_sidebar_toggled', { collapsed: sidebarCollapsed.value })
}

const detail = shallowRef<ChatDetail | null>(null)
const inactive = computed(() => !!detail.value?.lifecycle && detail.value.lifecycle !== 'active')
const chatId = computed(() => typeof route.params.id === 'string' ? route.params.id : undefined)
const draftAgent = computed(() => !chatId.value && typeof route.query.agent === 'string' ? route.query.agent : '')
const draftProject = computed(() => !chatId.value && typeof route.query.project === 'string' ? route.query.project : '')
// A link may ask for no project at all, whatever the Fil shows.
const linkedProject = computed(() => !chatId.value && typeof route.query.project === 'string')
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
const joining = computed(() => workspaceActions?.joiningLatest.value === route.path)
const live = useLiveRun(() => streamPath.value, {
  joinLatest: () => joining.value,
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
const textarea = ref<InstanceType<typeof SkillTextarea>>()
const privacy = secretDraft(count => analytics.track('secret_detected', { count }))
const {
  draft,
  detections,
  hideNext,
  reviewItems,
} = privacy

watch([chatId, draftAgent, draftProject, linkedProject, () => state.accountId, () => state.installationId, () => state.signingOut], privacy.forget, { flush: 'sync' })
window.addEventListener('pagehide', privacy.forget)
onBeforeUnmount(() => {
  window.removeEventListener('pagehide', privacy.forget)
  privacy.forget()
})

function hidePaste() {
  hideNext.value = !hideNext.value
  if (hideNext.value)
    analytics.track('secret_reviewed', { action: 'hide' })
  textarea.value?.focus()
}

function discardSecrets(marker?: string) {
  analytics.track('secret_reviewed', { action: 'remove' })
  if (marker)
    privacy.remove(marker)
  else
    privacy.forget()
}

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

// Names queued messages' speeds; the composer's picker keeps this catalog current.
const codexModels = computed(() => modelCatalogs.codex.catalog.models)
const provider = ref<'' | Provider>('')
// The coding agent whose catalog a choice was made in.
const catalogProvider = ref<'' | Provider>('')
// It was not the agent's own, or the agent was not read.
const catalogAsked = ref(false)
// The coding agent the message asks for; empty, it follows its agent.
const askedProvider = computed(() => provider.value || (catalogAsked.value ? catalogProvider.value : ''))
// The next messages are plan turns until the user turns it off or implements a plan.
const planning = ref(false)
const history = ref(false)
const deletingConversation = ref<ChatDetail>()
const deletionOpener = ref<HTMLElement>()
const showLive = ref(false)
const githubOpen = ref(false)
const sharing = ref(false)
const ConversationReview = defineAsyncComponent(() => import('../components/ConversationReview.vue'))
const reviewing = ref(false)
// The message a fork was asked from; null forks the whole conversation.
const forking = ref<{ from: number | null }>()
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

const renaming = ref(false)
const renameOpener = ref<HTMLElement>()
const titleControl = ref<InstanceType<typeof ConversationTitle>>()
const detailsButton = ref<HTMLButtonElement>()
const activity = ref<InstanceType<typeof ActivityFeed>>()
const sideQuestions = ref<InstanceType<typeof ChatSideQuestions>>()
const sideQuestionIndicator = computed(() => sideQuestions.value?.indicator ?? null)
const {
  panelOpen,
  openedSubagent,
  sideOpen,
  fileBeside,
  ...side
} = useConversationSide({
  questionsOpen: () => !!sideQuestions.value?.open,
  closeQuestions: () => sideQuestions.value?.close(),
  closeFiles: () => activity.value?.closeFiles(),
})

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

// A subagent's full activity opens beside the conversation on wide screens, in a drawer otherwise.
// The overview and subagent activity share the same space beside the transcript.
let subagentOpener: HTMLElement | null = null
const overview = ref<InstanceType<typeof ConversationPanel>>()
const panelQuery = window.matchMedia('(width > 1200px) and (height >= 520px)')
const panelFits = ref(panelQuery.matches)
const onPanelResize = () => panelFits.value = panelQuery.matches
panelQuery.addEventListener('change', onPanelResize)
onBeforeUnmount(() => panelQuery.removeEventListener('change', onPanelResize))
const docked = computed(() => panelFits.value && !activity.value?.fullscreen)
// A file needs more room than the panel, whose place it takes while it is open.
const fileQuery = window.matchMedia('(width >= 1360px) and (height >= 520px)')
const fileFits = ref(fileQuery.matches)
const onFileResize = () => fileFits.value = fileQuery.matches
fileQuery.addEventListener('change', onFileResize)
onBeforeUnmount(() => fileQuery.removeEventListener('change', onFileResize))
// A window that becomes too narrow shows the file alone, not under the sheet of what it covered.
watch(docked, (fits) => {
  if (!fits && (fileBeside.value || activity.value?.filesOpen))
    side.clear()
}, { flush: 'sync' })
let panelTrigger: HTMLElement | null = null

function togglePanel(trigger: HTMLElement) {
  panelTrigger = trigger
  if (side.toggle())
    analytics.track('conversation_panel_opened')
}

async function backToPanel() {
  side.openPanel()
  await nextTick()
  // The phone dialog opens on its own next tick, after the overview mounts.
  if (!docked.value)
    await new Promise(requestAnimationFrame)
  overview.value?.focusSideQuestions()
}

function closePanel() {
  side.closePanel()
  panelTrigger?.focus({ preventScroll: true })
}

function resetConversationTools() {
  titleControl.value?.dismiss()
  history.value = false
  side.closePanel()
  panelTrigger = null
}

watch(() => !!activity.value?.fullscreen, resetConversationTools)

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

  side.openSubagent(id)
  subagentOpener = opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null)
  if (panelOpen.value && docked.value) {
    await nextTick()
    const target = subagentActivity.value?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"], button:not([role="tab"])')
    focusAndReveal(target)
  }
}

async function closeSubagent() {
  side.closeSubagent()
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

async function detailAction(item: ConversationAction) {
  if (item.stays) {
    const chatId = selectedChatId.value
    // The conversation tells why it was refused, under the panel's layer on a narrow window.
    if (await item.run() === false && !docked.value && panelOpen.value && chatId === selectedChatId.value)
      closePanel()
    return
  }

  const trigger = panelTrigger ?? detailsButton.value
  closePanel()
  await nextTick()
  trigger?.focus({ preventScroll: true })
  item.run(trigger)
}

const sidebarButton = ref<HTMLButtonElement>()

// The phone drawer can still be open when the desktop sidebar toggle appears.
function switcherAnchor() {
  if (sidebarButton.value?.getClientRects().length)
    return sidebarButton.value
  return document.querySelector<HTMLButtonElement>('.chat-header [data-responsive-nav="fil-conversation-back"]') ?? titleControl.value?.button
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
watch([visibleError, () => detail.value?.id, () => detail.value?.execution?.finishedAt], () => {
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

// A new conversation starts as its link says. The project shown by the Fil completes it, with an agent
// that may work there. `draft` names what it is written under, whatever is proposed or chosen since:
// a link that asks for no project at all has its own.
function startingTarget({ linked = true, shown = true } = {}) {
  const usual = linked ? requestedAgent() : defaultAgent(draftAccess.value, state.agents)
  const explicit = linked && linkedProject.value
  const asked = linked ? draftProject.value : ''
  const target = {
    agentId: usual,
    projectId: asked,
    draft: { agentId: usual, projectId: explicit && !asked ? NO_PROJECT : asked },
    // The project waits for the agents: it cannot tell yet who may work there.
    waiting: false,
  }
  const project = explicit ? asked : shown ? shownProject.value?.id ?? '' : ''
  if (!project)
    return target
  if (!state.agents.length)
    return { ...target, waiting: true }

  const named = linked && !!draftAgent.value && draftAgent.value === usual
  const agentId = named ? usual : agentForProject(draftAccess.value, state.agents, project)
  return mayWorkIn(agentId, project) ? { ...target, agentId, projectId: project } : target
}

function mayWorkIn(id: string, project: string) {
  const agent = state.agents.find(item => item.id === id)
  return !!agent && worksIn(agent, project)
}

let started = startingTarget()
const agentId = ref(started.agentId)
const projectId = ref(started.projectId)
watch([agentId, projectId], privacy.forget, { flush: 'sync' })
watch(editing, (id) => {
  // A returned edit stays in the same composer. Clear its selection, but
  // retain its originals while their markers remain in this draft.
  if (id)
    privacy.forget()
  else
    privacy.revoke()
}, { flush: 'sync' })
const keepsStart = () => agentId.value === started.agentId && projectId.value === started.projectId

// Only the reader's own choice changes where the message being written goes.
let applyingTarget = false

function applyTarget(target = startingTarget()) {
  started = target
  applyingTarget = true
  agentId.value = target.agentId
  projectId.value = target.projectId
  applyingTarget = false
}

// A member the owner has not yet given any agent cannot start a conversation.
const noAgent = computed(() => !route.params.id && state.usableAgents !== null && !state.usableAgents.length)

const questionCard = ref<InstanceType<typeof ChatQuestions>>()
const {
  attachments,
  previews,
  attachmentStates,
  dragging,
  attachmentsBlocked,
  editableImages,
  imageSource,
  saveImages,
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
  focus: () => {
    // The file joins the composer, which an open question may hide.
    questionCard.value?.setAside()
    void nextTick(() => textarea.value?.focus())
  },
})
// A queued message keeps its original kind when edited.
const draftGoal = computed(() => goalDraft(editing.value ? '' : draft.value, detail.value))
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
const shownNotice = computed(() => shownWaitNotice(detail.value))
const diskWait = computed(() => waitNotice.value?.diskWait)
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
  if (detail.value?.isComparison)
    return 'Model comparison'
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
  if (waitNotice.value?.diskWait)
    return waitNotice.value.message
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
const panelProject = computed(() => {
  const id = route.params.id ? heading.value?.projectId : projectId.value
  return state.projects.find(project => project.id === id)
})
const headerProject = computed(() => heading.value?.projectName ?? panelProject.value?.name)
// The panel shows work on the agent avatar.
const working = computed(() => !diskWait.value && detail.value?.execution?.status === 'running' && !detail.value.paused && !suspended.value && !quota.value)
// Keep the route available in the accessible title description.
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
const feedShown = computed(() => !detail.value?.isComparison && !(route.params.id && !detail.value) && !inactive.value
  && !!(detail.value?.execution || detail.value?.environmentExpired || timeline.value.length || delivery.value.sending.length))
// Before its first message, a conversation is one centred page: who works, where, and the composer.
const phone = inject(phoneLayoutKey, ref(false))
const starting = computed(() => !detail.value?.isComparison && !(route.params.id && !detail.value) && !inactive.value && !feedShown.value)
const centred = computed(() => starting.value && !phone.value)
// The Fil's own page adds what waits for the person below that composer.
const home = computed(() => route.path === '/')
watch(home, (opened) => {
  if (opened)
    resetConversationTools()
})
const shellFil = inject(workspaceFilKey, undefined)
// Everything is quiet only once the list is known and holds something.
const balanced = computed(() => home.value && !!shellFil && chats.value.length > 0 && !needsAnswer(shellFil.fil.value).length)
const balancedNote = computed(() => {
  const running = shellFil?.fil.value.live ?? []
  const [first] = running
  if (!first)
    return 'Nothing needs you.'
  return running.length === 1
    ? `Nothing needs you. ${first.agent} is still working on “${first.title}”.`
    : `Nothing needs you. ${running.length} conversations are at work.`
})
const pairs = computed(() => centred.value && !detail.value
  ? recentPairs(chats.value, draftAccess.value, state.agents, state.projects, { agentId: agentId.value, projectId: projectId.value })
  : [])

function startWith(pair: { agentId: string, projectId: string }) {
  agentId.value = pair.agentId
  projectId.value = pair.projectId
  textarea.value?.focus()
}

const ideas = ['Explore this project', 'Review recent changes', 'Help me build…']

// An idea or words given to the home page's agent join the message being written.
function addWords(text: string) {
  draft.value = draft.value.trim() ? `${draft.value.trimEnd()}\n\n${text}` : text
}

function startFrom(idea: string) {
  addWords(idea)
  textarea.value?.focus()
}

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
// A single accessible description keeps the visible title short.
const phoneDescription = computed(() => [
  headerState.value?.label || headerProject.value || headerAgent.value,
  heading.value?.provider ? `Latest harness: ${providers[heading.value.provider].label}` : '',
  connectionDescription.value,
].filter(Boolean).join(' · '))
const agents = computed(() => state.installationRole === 'member' && draftAccess.value === null
  ? []
  : state.agents.filter(agent => canUseAgent(draftAccess.value, agent.id)))
// Unknown while the agent, or the conversation that names it, is not read: the server then
// picks the agent's own.
const knownProvider = computed(() => route.params.id && !detail.value
  ? undefined
  : detail.value?.execution?.snapshot?.agent.provider || selectedAgent.value?.provider)
const currentProvider = computed(() => knownProvider.value || 'codex')
// The coding agent a message leaves with. A choice also stays with its catalog when the agent's
// own changes after it: another device moved the conversation, or the agent was edited.
const sentProvider = computed(() => askedProvider.value || (knownProvider.value && catalogProvider.value) || knownProvider.value || '')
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
  get: () => sentProvider.value || currentProvider.value,
  set: (value: Provider) => { provider.value = value },
})

function switchedCodingAgent(value: Provider | '') {
  resumeReasoningIntent.value = { kind: 'untouched' }
  provider.value = value
  model.value = ''
  reasoning.value = ''
  speed.value = ''
}

// A choice made in a catalog keeps its coding agent, whichever the agent turns out to have.
// The choice taken back, the message follows its agent again.
watch([model, reasoning, speed], (choice, previous) => {
  if (!choice.some(Boolean)) {
    forgetCatalog()
  }
  // A model, or a first choice, comes from the catalog shown.
  else if (!previous.some(Boolean) || choice[0] !== previous[0]) {
    catalogProvider.value = chosenProvider.value
    catalogAsked.value = catalogProvider.value !== knownProvider.value
  }
}, { flush: 'sync' })

function forgetCatalog() {
  catalogProvider.value = ''
  catalogAsked.value = false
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
const planBlocked = computed(() => planning.value && (!planAllowed.value || !planAvailable.value))
const planUnavailableMessage = computed(() => planEnabled.value ? 'Plan requires Codex, Claude Code or Antigravity. Choose a compatible agent, or turn Plan off to send an ordinary request.' : 'Plan is disabled for this installation. Enable it in installation settings, or turn Plan off to send an ordinary request.')
// A member can edit a provisional draft before the destination is known.
const targetReady = computed(() => {
  if (route.params.id)
    return detail.value?.id === route.params.id || detail.value?.slug === route.params.id
  if (state.installationRole === 'owner')
    return !!agentId.value
  return draftAccess.value !== null && canUseAgent(draftAccess.value, agentId.value)
})
const dictation = ref<InstanceType<typeof ComposerDictation>>()
const canSend = computed(() => !detail.value?.isComparison && !dictation.value?.active && targetReady.value
  && !readOnly.value && !noAgent.value && !planBlocked.value && !draftGoal.value.blocked
  && !inactive.value && !live.error.value && (!!draft.value.trim() || attachments.value.length > 0) && !attachmentsBlocked.value)
// A plan request cannot join a turn that can already change files.
const steerBlocked = computed(() => currentProvider.value === 'acp' || (planning.value && !detail.value?.execution?.chatExecution?.plan))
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
// A question open in the composer's place hides it, with its draft untouched.
const questionPlaced = ref(false)
let readingRevision = 0
const canFoldComposer = computed(() => !dictation.value?.active && !!detail.value && timeline.value.length > 0
  && !readOnly.value && !noAgent.value && !editing.value && !held.value && !pending.value.length
  && !responding.value && !quota.value && !detail.value.wakeup && !canStopRun(detail.value.execution) && !planning.value
  && !reviewItems.value.length && !hideNext.value && !attachments.value.length && !dragging.value && !submitting.value && !detail.value.codingAgentSwitch)
const compactComposer = computed(() => canFoldComposer.value && !writing.value)

watch(streamPath, () => {
  // History navigation can reuse the focused field across conversations.
  writing.value = document.activeElement === composerForm.value?.querySelector('textarea')
})

const chatFallback = computed(() => detail.value?.fallback)
const runningModel = computed(() => ({ provider: currentProvider.value, model: detail.value?.execution?.snapshot?.agent.model ?? '' }))
const fallbackNotice = computed(() => chatFallback.value
  && chatFallbackNotice(chatFallback.value, runningModel.value, modelCatalogs[chatFallback.value.provider].catalog.models))
const returning = computed(() => !!chatFallback.value
  && returnsToFirstModel(chatFallback.value, runningModel.value, { provider: chosenProvider.value, model: model.value }))

function returnToFirstModel() {
  if (!chatFallback.value)
    return
  const first = firstModelSelection(chatFallback.value)
  resumeReasoningIntent.value = { kind: 'untouched' }
  provider.value = first.provider
  model.value = first.model
  reasoning.value = first.reasoning
  speed.value = first.speed
  analytics.track('conversation_fallback_left', { coding_agent: first.provider })
  // The button leaves with the choice: the message to send is next, in the composer an open
  // question may hide.
  beginWriting()
  questionCard.value?.setAside()
  void nextTick(() => textarea.value?.focus())
}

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
// The destination picker and the draft can have different identities. A plain
// draft can target the same project as a separate deep-linked draft.
const sessions = useDictations()
const draftKey = ref('')
const hasComposition = computed(() => hasDraft.value || sessions.has(draftKey.value))
// A docked question leaves the main draft usable. Stop listening at the
// handoff, but leave the review and discard actions beside that draft.
watch(() => sideQuestions.value?.open, (open) => {
  if (open)
    dictation.value?.pause()
})
const dictationCovered = computed(() => reviewing.value || !!questionCard.value?.open || (!!sideQuestions.value?.open && !docked.value)
  || !targetReady.value || (home.value && phone.value))
const dictationTarget = computed(() => targetReady.value ? draftKey.value : '')
const vocabularyKey = computed(() => projectVocabularyKey(draftScope, (detail.value ? detail.value.projectId : projectId.value) ?? ''))
const suggestedTerms = computed(() => [...new Set([headerProject.value, ...skillNames.value])]
  .filter((term): term is string => !!term && term.length <= 80 && !/[=\r\n]/.test(term) && redactSecrets(term) === term)
  .slice(0, 12))

const visual = shallowRef<VisualSource>()
const comparing = ref(false)
const canEditImage = computed(() => !busy.value && !inactive.value && targetReady.value && !readOnly.value && !noAgent.value && !state.signingOut)
const canCapture = computed(() => canEditImage.value && state.installationRole === 'owner' && attachments.value.length < MAX_ATTACHMENTS)
// Only reuse names issued by this composer. Imported filenames may contain
// private information and must not survive the first flattened export.
const flattened = new WeakSet<File>()

// A removed image can still be cited in the draft. Reserve its name even
// after navigation has recreated the composer with just the draft text.
const issuedImageNames = new Set<string>()

function reservedImageNames() {
  const names = new Set(issuedImageNames)
  for (const item of attachments.value)
    names.add(item.name.toLowerCase())
  for (const match of draft.value.matchAll(/(?:annotated|comparison|live)-\d+\.png/gi))
    names.add(match[0].toLowerCase())
  return names
}

function nextImageName(prefix: string, names: Set<string>) {
  let number = 1
  while (names.has(`${prefix}-${number}.png`))
    number++
  const name = `${prefix}-${number}.png`
  names.add(name)
  return name
}

const visualName = computed(() => {
  if (visual.value && flattened.has(visual.value.file))
    return visual.value.file.name
  return nextImageName(visual.value?.id ? 'annotated' : 'live', reservedImageNames())
})

watch([dictationTarget, vocabularyKey, editing, canEditImage], () => {
  visual.value = undefined
  comparing.value = false
})

function annotate(id: string) {
  const file = imageSource(id)
  if (canEditImage.value && file)
    visual.value = { file, id }
}

function capture(source: VisualSource) {
  showLive.value = false
  if (canCapture.value)
    visual.value = source
}

function commitImages(images: ImageExport[], comment: string) {
  const next = [draft.value, comment].filter(Boolean).join('\n\n')
  if (!canEditImage.value || next.length > 50000)
    return 'Check access and keep the draft under 50,000 characters.'
  const problem = saveImages(images)
  if (problem)
    return problem
  for (const { file } of images) {
    flattened.add(file)
    issuedImageNames.add(file.name)
  }

  draft.value = next
}

async function prepareComparison(chosen: string[], signal: AbortSignal) {
  const names = reservedImageNames()
  const images: ImageExport[] = []
  for (const id of chosen) {
    const file = imageSource(id)
    if (!file || signal.aborted || !comparing.value || !canEditImage.value)
      return 'Draft unavailable.'
    const source = { id, file }
    if (flattened.has(file)) {
      images.push({ source, file })
      continue
    }

    // Decode one import at a time. Never attach the original bytes or name.
    const bitmap = await createImageBitmap(file)
    try {
      signal.throwIfAborted()
      if (bitmap.width * bitmap.height > 16777216 || Math.max(bitmap.width, bitmap.height) > 8192)
        return 'Use images up to 16 megapixels and 8192 pixels per side.'
      images.push({ source, file: await flatten(bitmap, [], nextImageName('comparison', names)) })
    }
    finally {
      bitmap.close()
    }
  }

  if (signal.aborted || !comparing.value)
    return 'Comparison closed.'
  return images
}

function attachComparison(images: ImageExport[], comments: string[]) {
  if (!comparing.value)
    return 'Comparison closed.'
  const labels = comments.map((comment, index) =>
    `${index ? 'After' : 'Before'} (${images[index].file.name}) — ${comment}`)
  return commitImages(images, labels.join('\n'))
}

function attachVisual(source: VisualSource, file: File, comment: string) {
  if (!canEditImage.value || visual.value !== source || (!source.id && !canCapture.value))
    return 'Draft unavailable.'
  const line = comment && `${file.name} — ${comment}`
  const problem = commitImages([{ source, file }], line)
  if (problem)
    return problem
  visual.value = undefined
  beginWriting()
}

function dictate() {
  const field = composerForm.value?.querySelector('textarea')
  dictation.value?.open(field?.selectionEnd ?? draft.value.length, { agentId: agentId.value, projectId: projectId.value })
}

function insertTranscript(text: string, offset: number) {
  const caret = privacy.replaceWithCaret(text, offset)
  beginWriting()
  void nextTick(() => {
    const field = composerForm.value?.querySelector('textarea')
    field?.focus()
    field?.setSelectionRange(caret, caret)
  })
}

const createdChat = shallowRef<Chat>()
const comparingModels = ref(false)
// An ACP profile is tied to one instance, including when a draft retains another provider.
const offersComparison = computed(() => !chatId.value && !createdChat.value && targetReady.value
  && selectedAgent.value?.access.delegation && selectedAgent.value.access.sandbox !== 'read-only' && panelProject.value
  && selectedAgent.value.provider !== 'acp' && chosenProvider.value !== 'acp'
  && worksIn(selectedAgent.value, panelProject.value.id))
const canCompare = computed(() => offersComparison.value && canSend.value && !planning.value
  && !visual.value && !attachments.value.length && !draftGoal.value.command)
watch([canCompare, agentId, projectId], () => {
  comparingModels.value = false
})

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

function saveDraft(key = draftKey.value, text = draft.value, plan = planning.value) {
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

// A message already written keeps the agent and the project it was written for, whatever the Fil shows
// since. What a link asks for comes first.
let keptUnchecked = false

function keepDraftTarget() {
  const pending = sessions.get(draftKey.value)
  const saved = draftTarget(draftKey.value, draftAccess.value, draft.value.trim() ? undefined : pending?.destination)
  const asked = startingTarget({ shown: false })
  const agent = !!draftAgent.value && draftAgent.value === asked.agentId
  const fits = !!saved && (!asked.projectId || !state.agents.length || mayWorkIn(saved.agentId, asked.projectId))
  // Nobody can do what this link asks: the reader's own choice stands.
  const impossible = !!saved && !!asked.projectId && !!state.agents.length && !mayWorkIn(asked.agentId, asked.projectId)
  applyTarget({
    ...started,
    agentId: agent || !(fits || impossible) ? asked.agentId : saved!.agentId,
    projectId: !saved || (linkedProject.value && !impossible) ? asked.projectId : saved.projectId,
    waiting: started.waiting && !state.agents.length,
  })
  // Lists still on their way cannot tell whether that agent and that project are still there.
  keptUnchecked = !state.agents.length || listStatus.projects.phase !== 'ready'
  if (!linkedProject.value || impossible) {
    validateProject()
    started = { ...started, projectId: projectId.value }
  }
}

function saveTarget() {
  if (!chatId.value && draftKey.value)
    saveDraftTarget(draftKey.value, draft.value.trim() ? { agentId: agentId.value, projectId: projectId.value } : undefined)
}

// Words left by a link that asked for no project were picked up, then erased: what follows is a plain message.
function leaveAside() {
  const { agentId, projectId } = started.draft
  if (draft.value || sessions.has(draftKey.value) || chatId.value || linkedProject.value || projectId !== NO_PROJECT
    || draftKey.value !== workspaceDraftKey(draftScope, undefined, agentId, projectId)) {
    return
  }

  started = { ...started, draft: { agentId, projectId: '' } }
  draftKey.value = workspaceDraftKey(draftScope, undefined, agentId, '')
}

function loadDraft({ keepPlanning = false, previousKey, afresh = false }: { keepPlanning?: boolean, previousKey?: string, afresh?: boolean } = {}) {
  restoringDraft = true
  try {
    // Clearing a project out of reach does not make it another new conversation.
    const asStarted = keepsStart()
    if (previousKey)
      validateProject()

    if (!selectedChatId.value && !linkedProject.value) {
      const { agentId } = started.draft
      const pending = sessions.has(workspaceDraftKey(draftScope, undefined, agentId, ''))
      started = { ...started, draft: afresh || pending ? { agentId, projectId: '' } : plainDraft(draftScope, agentId) }
    }

    const target = asStarted ? started.draft : { agentId: agentId.value, projectId: projectId.value }
    draftKey.value = workspaceDraftKey(draftScope, selectedChatId.value, target.agentId, target.projectId)
    if (previousKey)
      migrateWorkspaceDraft(previousKey, draftKey.value, draftScope, draftEdited)
    const slugKey = slugDraftKey()
    if (slugKey)
      reconcileConversationDraft(slugKey, draftKey.value, draftScope)
    const saved = readWorkspaceDraft(draftKey.value)
    rememberWorkingDraft(activeWorkingDraftId(), workspaceDraftStorageScope(draftScope))
    const conversationText = window.location.pathname === '/chats'
      ? takeTransferredConversationText(draftScope.accountId, draftScope.installationId)
      : undefined
    privacy.restore(conversationText ?? saved.text ?? '')
    if (saved.plan !== null || !keepPlanning)
      planning.value = saved.plan === 'true'
    if (conversationText !== undefined) {
      persistDraft(draftKey.value, draft.value, String(planning.value))
      saveDraftTarget(draftKey.value, undefined)
    }

    if (!selectedChatId.value && (draft.value.trim() || sessions.has(draftKey.value)))
      keepDraftTarget()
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
  ? workspaceDraftKey(draftScope, undefined, MAIN_AGENT_ID, started.draft.projectId)
  : undefined
loadDraft({ previousKey: provisionalMainKey })
const stopDraftCleanup = onDraftCleanup((matches) => {
  if (matches(draftKey.value)) {
    draftKey.value = ''
    draftEdited = false
    privacy.restore('')
    planning.value = false
  }
})
onBeforeUnmount(stopDraftCleanup)
watch([draftAccess, agents], ([usable]) => {
  if (route.params.id || usable === null)
    return

  if (canUseAgent(usable, agentId.value)) {
    // The words may have been found under an agent this member can no longer use.
    if (waitingForDraftAgent && !canUseAgent(usable, started.draft.agentId)) {
      applyTarget({ ...startingTarget(), agentId: agentId.value, projectId: projectId.value })
      loadDraft({ previousKey: draftKey.value })
    }

    waitingForDraftAgent = false
    return
  }

  const agent = requestedAgent()
  if (agent === agentId.value)
    return

  if (hasDraft.value) {
    applyTarget({ ...startingTarget(), agentId: agent, projectId: projectId.value })
    validateProject()
    started = { ...started, projectId: projectId.value }
    saveTarget()
  }
  else if (keepsStart()) {
    applyTarget()
  }
  else {
    agentId.value = agent
  }

  // The initial agent can be a placeholder while a member's access is loading.
  if (waitingForDraftAgent && agent)
    loadDraft({ previousKey: draftKey.value })

  if (agent)
    waitingForDraftAgent = false
})
watch([selectedChatId, resolvedChatSlug], ([id]) => {
  loadDraft({ keepPlanning: !!createdChat.value && (id === createdChat.value.id || chatId.value === createdChat.value.slug) })
})
watch([draft, planning], () => {
  // Save user changes before a navigation can change the destination key.
  if (!restoringDraft && draftKey.value) {
    draftEdited = true
    saveDraft()
    saveTarget()
    leaveAside()
  }
}, { flush: 'sync' })
watch(agentId, validateProject, { flush: 'sync' })
// A model belongs to its coding agent: another agent's starts on its own.
watch(agentId, (next, before) => {
  const codingAgent = (id: string) => state.agents.find(agent => agent.id === id)?.provider
  // Its agent may have been edited or deleted since the choice.
  const previous = catalogProvider.value || codingAgent(before)
  // An explicit choice from another agent cannot override an ACP instance, even within ACP.
  if (!route.params.id && (previous === 'acp' || codingAgent(next) === 'acp')) {
    switchedCodingAgent('')
    forgetCatalog()
    return
  }

  if (route.params.id || askedProvider.value || codingAgent(next) === previous)
    return

  model.value = ''
  reasoning.value = ''
  speed.value = ''
  resumeReasoningIntent.value = { kind: 'untouched' }
}, { flush: 'sync' })
watch([agentId, projectId], () => {
  if (!applyingTarget && !restoringDraft)
    saveTarget()
}, { flush: 'sync' })
watch([() => state.agents, () => listStatus.projects.phase], () => {
  if (chatId.value || busy.value || !state.agents.length)
    return
  if (started.waiting && !hasComposition.value && keepsStart())
    applyTarget()
  else if (keptUnchecked && keepsStart() && (draft.value.trim() || sessions.has(draftKey.value)))
    keepDraftTarget()
})
// Showing another project moves a composer still empty there; words already written keep their place.
watch(() => shownProject.value?.id, () => {
  if (!chatId.value && !linkedProject.value && !hasComposition.value && !busy.value && !createdChat.value)
    applyTarget()
})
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
    analytics.observeTurn(run, !!detail.value?.codingAgentSwitch)
}

watch([detail, live.synced, catchingUp, selectedChatId], observeTurn)
// Join latest overrides any saved scroll position, even on a different conversation.
// Resume automatic reads only after its synchronized feed has followed the end.
watch([joining, live.synced, catchingUp, activity, () => detail.value?.id], async ([requested, synced, catching, feed, id]) => {
  if (!workspaceActions || !requested || !synced || catching || !id || id !== selectedChatId.value)
    return
  await feed?.followLatest()
  if (joining.value && selectedChatId.value === id)
    workspaceActions.joiningLatest.value = ''
}, { flush: 'post', immediate: true })

// The open conversation's finished turns are read while the page is visible.
useReadWhileOpen(() => {
  if (workspaceActions?.organizing.value || joining.value)
    return null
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
// Leaves the model of a message to its conversation.
const noChoices = {
  provider: '',
  model: '',
  reasoning: '',
  speed: '',
} as const
/** What a message leaves with, while its files are still on their way. */
let sending: {
  provider: Provider | ''
  model: string
  reasoning: string
  speed: string
} | undefined
let submission: {
  key: string
  // Its key once the conversation has left its model for the fallback.
  movedKey: string
  message: ChatMessageInput & { provider: Provider | '' }
} | undefined

async function focusNewComposer(withContext = false) {
  if (chatId.value)
    return
  const destination = route.fullPath
  if (withContext) {
    // Words already written only move for what the link itself asks.
    const target = startingTarget()
    const moved = hasComposition.value
      ? agentId.value !== requestedAgent() || (linkedProject.value && projectId.value !== draftProject.value)
      : agentId.value !== target.agentId || projectId.value !== target.projectId
    if (moved)
      loadConversation(undefined, undefined)
  }
  else if (!hasComposition.value && !busy.value && keepsStart()) {
    // Emptied since the Fil shows another project: new work starts there.
    applyTarget()
  }

  resetConversationTools()
  connectionOpen.value = false
  assistantPicker.value?.close()
  await nextTick()

  if (route.fullPath === destination)
    textarea.value?.focus()
}

function replaceComposition() {
  comparingModels.value = false
  privacy.forget()
  const generation = ++compositionGeneration
  busy.value = false
  submitting.value = false

  return generation
}

function forgetAttempt() {
  createdChat.value = undefined
  submission = undefined
  outgoing.value = null
  error.value = ''
}

function newConversation(text = '', { focus = true } = {}) {
  const generation = replaceComposition()
  const afresh = !chatId.value
  if (afresh)
    dictation.value?.reset()
  if (chatId.value)
    saveDraft()
  else if (draft.value || planning.value)
    saveDraft(draftKey.value, '', false)
  // The composer resets belong to the destination, not the previous draft.
  draftKey.value = ''
  resetConversationTools()
  draft.value = ''
  clearAttachments()
  provider.value = ''
  model.value = ''
  reasoning.value = ''
  planning.value = false
  resumeReasoningIntent.value = { kind: 'untouched' }
  speed.value = ''
  applyTarget(startingTarget({ linked: false }))
  editing.value = null
  forgetAttempt()
  return router.push('/chats').finally(() => {
    if (generation !== compositionGeneration)
      return
    // Leaving a link may have picked other words up on the way.
    if (afresh)
      applyTarget()
    loadDraft({ afresh })
    if (text)
      addWords(text)
    if (focus)
      void focusNewComposer()
  })
}

function openConversations() {
  titleControl.value?.dismiss()
  analytics.track('conversation_drawer_opened')
  history.value = true
}

const edgeSwipe = drawerSwipe((direction) => {
  if (direction === 'right')
    openConversations()
  else if (detailsButton.value)
    togglePanel(detailsButton.value)
}, () => !home.value && !docked.value && !history.value && !panelOpen.value && !sideOpen.value
  && !openedSubagent.value && !document.querySelector('dialog:modal, :popover-open'))

defineExpose({
  hasDictations: () => sessions.size > 0,
  newConversation,
  focusNewComposer,
  /** Who would receive words that start a new conversation from here. */
  nextAgent() {
    if (chatId.value)
      return nextAgent()
    // This composer is emptied first, or receives them as it is.
    return route.path.startsWith('/chats') || createdChat.value ? nextAgent(draftKey.value) : agentId.value || nextAgent()
  },
  newMessageAgent: computed(() => chatId.value || noAgent.value || createdChat.value ? undefined : agentId.value || undefined),
  addWords,
  /** A first message failed or was never confirmed: new work starts apart from it. */
  attempted: () => !chatId.value && !!createdChat.value,
  forgetAttempt,
  /** The first message of a new conversation is on its way. */
  sendingFirst: computed(() => submitting.value && !chatId.value),
})

async function compare(input: StartModelComparisonInput) {
  if (busy.value || !comparingModels.value || !canCompare.value || draft.value.trim() !== input.task
    || agentId.value !== input.agentId || projectId.value !== input.projectId) {
    throw new Error('Review your draft before comparing models.')
  }

  // Only ordinary sends can restore reviewed values. Comparisons always use the marked draft.
  if (redactSecrets(input.task) !== input.task || input.tests.some(test => redactSecrets(test) !== test))
    throw new Error('Remove possible secrets from the task and common tests before comparing models.')

  const generation = compositionGeneration
  const accept = prepareWorkspaceDraftSend(draftScope, draftKey.value, { text: draft.value, plan: false })
  busy.value = true
  try {
    const result = await startModelComparison(api, input)
    analytics.track('model_comparison_started', { max_concurrent_tasks: input.maxConcurrentTasks, test_count: input.tests.length })
    accept()
    rememberWorkingDraft(activeWorkingDraftId(), workspaceDraftStorageScope(draftScope))

    if (generation === compositionGeneration) {
      if (draft.value.trim() === input.task)
        privacy.forget()
      comparingModels.value = false
      await router.push(chatPath({ id: result.chatId }))
    }
  }
  finally {
    if (generation === compositionGeneration)
      busy.value = false
  }
}

async function send(mode: 'queue' | 'steer' = 'queue', planApproval?: { sourceId: string, revision: string }) {
  const originalDraft = draft.value
  const originalPlan = planning.value
  // Editing a queued message keeps what it is: only a new message sets or changes the goal.
  const command = planApproval ? null : draftGoal.value.command
  if (dictation.value?.active || readOnly.value || noAgent.value || (!planApproval && !canSend.value) || busy.value)
    return
  const problem = command && goalProblem(command, !!detail.value?.goal, originalPlan)
  if (problem) {
    error.value = problem
    return
  }

  const origin = chatId.value
  const generation = compositionGeneration
  const currentComposition = () => generation === compositionGeneration && chatId.value === origin
  if (command?.kind === 'update') {
    if (await updateGoal(command.action) && currentComposition() && draft.value === originalDraft)
      draft.value = ''
    return
  }

  const goal = !!command
  // A goal starts with its own turn.
  if (goal)
    mode = 'queue'
  const text = planApproval ? 'Implement the plan you proposed.' : command ? command.objective : originalDraft.trim()
  const approved = planApproval ? [] : detections.value.filter(entry => entry.include).map(entry => entry.marker)
  const deliveryText = planApproval
    ? { text }
    : privacy.prepare(text, count =>
        // Ask synchronously so navigation or another edit cannot change the confirmed message.
        // eslint-disable-next-line no-alert
        window.confirm(`Send ${count} hidden ${count === 1 ? 'value' : 'values'} as ordinary text? Only confirm if the detection was wrong. The agent will receive the text and it will be stored in this conversation.`))
  if (!deliveryText)
    return
  if (approved.length)
    analytics.track('secret_reviewed', { action: 'include' })

  // Submission authority belongs to the originating draft, never the draft
  // navigation might load while creation or attachment uploads are outstanding.
  const requestedPlan = !planApproval && originalPlan
  const asked = askedProvider.value
  const choices: NonNullable<typeof sending> = {
    provider: sentProvider.value,
    model: model.value,
    reasoning: reasoning.value,
    speed: speed.value,
  }
  sending = choices
  const selectedAttachments = [...attachments.value]
  const editingMessage = editing.value
  // A conversation left by a failed first message is reused only for the same agent and project.
  const retried = createdChat.value?.agentId === agentId.value && (createdChat.value.projectId ?? '') === projectId.value ? createdChat.value : undefined
  const target = detail.value ?? retried
  const targetAgent = agentId.value
  const targetProject = projectId.value || null
  const acceptDraftSend = prepareWorkspaceDraftSend(draftScope, draftKey.value, { text: originalDraft, plan: originalPlan }, target?.id, target?.slug)
  submitting.value = true
  const readingAtSend = readingRevision
  const direct = !editing.value && !held.value && (mode === 'steer' || (!responding.value && !pending.value.length))
  const resumes = !editing.value && resumesOnSend.value
  busy.value = true
  error.value = ''
  try {
    const chat = target ?? await createChat(api, { agentId: targetAgent, projectId: targetProject })
    if (!target) {
      analytics.track('conversation_created', {
        coding_agent: choices.provider || undefined,
        has_model: Boolean(choices.model),
        has_reasoning: Boolean(choices.reasoning),
        has_speed: Boolean(choices.speed),
        plan_mode: requestedPlan,
        attachment_count: selectedAttachments.length,
        project_count: targetProject ? 1 : 0,
        source: 'composer',
      })
    }

    if (!currentComposition())
      return
    createdChat.value = chat
    const uploaded = await uploadAttachments(chat.id, selectedAttachments, currentComposition)
    if (!uploaded || !currentComposition())
      return
    const attachmentIds = selectedAttachments.map(attachment => attachment.id)
    const content = {
      text,
      mode,
      provider: choices.provider,
      model: choices.model,
      reasoning: choices.reasoning,
      plan: requestedPlan,
      speed: choices.speed,
      attachmentIds,
      ...(planApproval ? { planApproval } : {}),
      ...(goal ? { goal } : {}),
    }
    // Retain the id after a network failure only for the same target and content. The mode is
    // no part of it: the first try may have started the turn that a second one joins.
    const keyOf = (changes = {}) => JSON.stringify({
      chatId: chat.id,
      editing: editingMessage,
      approved,
      ...content,
      ...changes,
      mode: '',
      provider: '',
    })
    const submissionKey = keyOf()
    // Another coding agent makes another message. A first try left it to the server when the
    // agent was not read, as this one may: without a choice, it is the same message.
    const firstProvider = submission?.message.provider
    const repeats = firstProvider === choices.provider || (!asked && (!firstProvider || !choices.provider))
    if (submission?.key !== submissionKey || !repeats) {
      submission = {
        key: submissionKey,
        movedKey: keyOf(noChoices),
        message: { id: crypto.randomUUID(), ...content },
      }
    }
    else {
      submission.message.mode = mode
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

    // Only the confirmed HTTP request may contain the original false positive.
    // Retry state and the optimistic message keep the redacted version.
    const message = { ...submission.message, ...deliveryText }
    if (editingMessage) {
      await editChatMessage(api, { chatId: chat.id, messageId: editingMessage, message })
    }
    else {
      await sendChatMessage(api, { chatId: chat.id, message })
      analytics.track('conversation_message_sent', {
        coding_agent: choices.provider || undefined,
        mode: direct && mode !== 'steer' ? 'send' : mode,
        plan_mode: requestedPlan,
        attachment_count: selectedAttachments.length,
        plan_approval: Boolean(planApproval),
      })
      if (goal)
        analytics.track('conversation_goal_set')
      analytics.turnSent(chat.id, message.id)
      // The stream can beat the POST acknowledgement.
      observeTurn()
    }

    acceptDraftSend()
    rememberWorkingDraft(activeWorkingDraftId(), workspaceDraftStorageScope(draftScope))

    // The message and its attachments are already accepted. A failed queue
    // resume must not leave the image behind for a second send without its text.
    const sameComposer = currentComposition()
    const sentDraft = sameComposer && draft.value === originalDraft && planning.value === originalPlan
    if (sentDraft) {
      restoringDraft = true
      try {
        draft.value = ''
      }
      finally { restoringDraft = false }
    }

    if (sameComposer) {
      editing.value = null
      clearAttachments()
      submission = undefined
    }

    if (resumes) {
      try {
        await setChatPaused(api, { chatId: chat.id, paused: false })
      }
      catch {
        if (currentComposition()) {
          outgoing.value = null
          error.value = 'Message accepted. Check the queue and resume it if still paused.'
        }

        return
      }
    }

    // Another conversation was opened meanwhile; its composer is not this message's.
    if (!currentComposition())
      return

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
// Return focus to the panel trigger after the confirmation closes.
const compactionOpener = ref<HTMLElement>()

const context = computed(() => contextSummary(detail.value?.contextUsage))
const contextAlert = computed(() => contextNeedsAttention(context.value))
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

function visibleMenuTrigger() {
  return detailsButton.value
}

async function refocus(opener: HTMLElement | undefined) {
  await nextTick()
  const target = opener?.isConnected && opener.getClientRects().length ? opener : visibleMenuTrigger()
  target?.focus()
}

function closeCompaction() {
  compacting.value = false
  void refocus(compactionOpener.value)
}

function closeConnection(handingOffFocus = false) {
  connectionOpen.value = false
  if (!handingOffFocus)
    void refocus(connectionOpener.value)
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

// Construct only actions allowed for this conversation and account.
const conversationActions = computed(() => {
  const chat = detail.value
  const actions: ConversationAction[] = []
  if (chat && !inactive.value && state.installationRole === 'owner') {
    actions.push({
      id: 'share',
      label: 'Share conversation',
      tile: 'Share',
      icon: Share2,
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
      tile: 'Fork',
      icon: GitFork,
      dialog: true,
      run: () => forking.value = { from: null },
    })
  }

  if (chat && !inactive.value && !readOnly.value) {
    actions.push({
      id: 'review',
      label: 'Review changes',
      hint: 'Compare files and send comments to the agent',
      icon: FileCode,
      dialog: true,
      run: () => { reviewing.value = true },
    })
  }

  // Everyone may hold or stop the work; only people with access to the agent start it again. After a
  // stop or a failure that holds nothing, the next message does: resuming would run that turn again.
  if (chat && !inactive.value) {
    if (!resumesOnSend.value && (!readOnly.value || !chat.paused)) {
      actions.push({
        id: 'pause',
        label: chat.paused ? 'Resume the queue' : 'Pause the queue',
        tile: chat.paused ? 'Resume' : 'Pause',
        hint: chat.paused ? 'Messages go out again in order' : 'Nothing is sent until you resume',
        icon: chat.paused ? Play : Pause,
        disabled: busy.value,
        stays: true,
        run: () => action('pause', { paused: !chat.paused }),
      })
    }

    if (canStopRun(chat.execution) || chat.wakeup) {
      actions.push({
        id: 'stop',
        label: scheduled.value ? 'Cancel the scheduled wait' : 'Stop the agent',
        tile: scheduled.value ? 'Cancel' : 'Stop',
        hint: 'This also stops all active delegated tasks.',
        icon: Square,
        danger: true,
        disabled: busy.value,
        stays: true,
        run: () => action('stop'),
      })
    }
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

  if (chat && !inactive.value && state.installationRole === 'owner') {
    actions.push({
      id: 'live',
      label: 'Live sessions',
      icon: Layers,
      dialog: true,
      run: () => { showLive.value = true },
    })
  }

  if (chat?.execution && !inactive.value && !readOnly.value) {
    actions.push({
      id: 'github',
      label: 'GitHub links',
      hint: 'Follow pull requests and issues',
      icon: GitBranch,
      dialog: true,
      run: () => { githubOpen.value = true },
    })
  }

  if (chat?.execution && !inactive.value) {
    actions.push({
      id: 'technical-details',
      label: 'Technical details',
      icon: Info,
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

  return chat?.isComparison
    ? actions.filter(action => ['rename', 'delete', 'connection'].includes(action.id))
    : actions
})
const shareAction = computed(() => conversationActions.value.find(item => item.id === 'share'))

const panelProps = computed(() => ({
  docked: docked.value,
  summary: {
    projectName: headerProject.value,
    title: heading.value?.title || 'New conversation',
    agentName: headerAgent.value,
    agentId: heading.value?.agentId || selectedAgent.value?.id,
    provider: heading.value?.provider,
    loading: !!route.params.id && !heading.value,
    status: detail.value ? chatStatus.value : undefined,
    failed: headerState.value?.failed,
    working: working.value,
    context: detail.value?.execution ? context.value : undefined,
  },
  requester: heading.value?.requester,
  actions: conversationActions.value,
  onAction: detailAction,
  project: headerProject.value,
  origin: panelProject.value?.origin,
  prompts: activity.value?.prompts ?? [],
  plan: activity.value?.plan,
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
  onLatest: async () => {
    if (!docked.value) {
      closePanel()
      await nextTick()
    }

    activity.value?.followLatest()
  },
}))

async function runChatAction(run: (chatId: string) => Promise<void>) {
  const chat = detail.value
  if (!chat || chat.id !== selectedChatId.value || busy.value)
    return false

  const generation = compositionGeneration
  busy.value = true
  error.value = ''
  try {
    await run(chat.id)
    return generation === compositionGeneration && chat.id === selectedChatId.value
  }
  catch (e) {
    if (generation === compositionGeneration && chat.id === selectedChatId.value)
      error.value = (e as Error).message
    return false
  }
  finally {
    if (generation === compositionGeneration)
      busy.value = false
  }
}

function action(name: 'pause' | 'stop' | 'compact', body?: { paused?: boolean }) {
  return runChatAction(async (chatId) => {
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
  })
}

const followups = ref<InstanceType<typeof ChatFollowups>>()

function scheduledDraft(chat: string, original: string) {
  if (detail.value?.id === chat && draft.value === original && !editing.value && !dictation.value?.active)
    draft.value = ''
}

function updateGoal(update: ChatGoalAction) {
  return runChatAction(async (chatId) => {
    await updateChatGoal(api, { chatId, action: update })
    analytics.track('conversation_goal_updated', { action: update })
  })
}

/** Stops the turn that blocks a ready wait; Cairn then continues with the wait's result. */
function resumeWait(wakeupId: string) {
  if (readOnly.value)
    return
  return runChatAction(async (chatId) => {
    await resumeChatWait(api, { chatId, wakeupId })
    analytics.track('conversation_wait_resumed')
  })
}

const reportResumeDiagnostic = createResumeDiagnosticReporter()

async function resumeQuota() {
  reportResumeDiagnostic({ stage: 'handler-entered' })
  const chat = detail.value
  if (!chat || chat.id !== selectedChatId.value) {
    reportResumeDiagnostic({ stage: 'guard-no-detail' })
    return
  }

  if (busy.value) {
    reportResumeDiagnostic({ stage: 'guard-busy' })
    return
  }

  const generation = compositionGeneration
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
    if (generation === compositionGeneration && chat.id === selectedChatId.value)
      error.value = (e as Error).message
  }
  finally {
    if (generation === compositionGeneration)
      busy.value = false
  }
}

function resolveDelivery(message: ChatMessage, resend: boolean) {
  if (readOnly.value || detail.value?.id !== message.chatId)
    return
  return runChatAction(async (chatId) => {
    await resolveChatDelivery(api, { chatId, messageId: message.id, resend })
  })
}

async function update(message: ChatMessage, mode?: 'steer') {
  if (message.chatId !== selectedChatId.value || message.chatId !== detail.value?.id)
    return
  const generation = compositionGeneration
  error.value = ''
  try {
    const reference = { chatId: message.chatId, messageId: message.id }
    if (mode) {
      const detected = redactSecrets(message.text) !== message.text
      // The queue contains ordinary chat text. An earlier confirmation applied
      // only to the original send, never to a later change in delivery.
      // eslint-disable-next-line no-alert
      if (detected && !window.confirm('This queued message may contain a secret. Send it to the agent now? Only confirm if the detection was wrong.'))
        return
      if (detected)
        analytics.track('secret_reviewed', { action: 'include' })
      await editChatMessage(api, {
        ...reference,
        message: {
          ...message,
          mode,
          attachmentIds: message.attachments.map(attachment => attachment.id),
          ...(detected ? { allowSensitiveText: true } : {}),
        },
      })
    }
    else {
      await deleteChatMessage(api, reference)
    }
  }
  catch (e) {
    if (generation === compositionGeneration && message.chatId === selectedChatId.value)
      error.value = (e as Error).message
  }
}

function editContents() {
  return JSON.stringify([
    draft.value,
    attachments.value.map(attachment => attachment.id),
    provider.value,
    model.value,
    reasoning.value,
    planning.value,
    speed.value,
  ])
}

let originalEdit = ''

function edit(message: ChatMessage) {
  if (editing.value ? editContents() !== originalEdit : hasDraft.value || dictation.value?.active) {
    error.value = editing.value
      ? 'Save or cancel your changes before editing a queued message.'
      : 'Send or clear your draft before editing a queued message.'
    return
  }

  editing.value = message.id
  resumeReasoningIntent.value = { kind: 'untouched' }
  clearAttachments()
  attachments.value = [...(message.attachments ?? [])]
  draft.value = message.text
  // While the agent is not read, the server keeps picking its own.
  provider.value = message.provider || knownProvider.value || ''
  model.value = message.model
  reasoning.value = message.reasoning || ''
  planning.value = message.plan === true
  speed.value = message.speed || ''
  forgetCatalog()
  originalEdit = editContents()
  // The message to edit is in the composer, which an open question may hide.
  questionCard.value?.setAside()
  void nextTick(() => textarea.value?.focus())
}

// The model chosen for a message is kept for the next ones. Once the conversation has left that
// model for its fallback, only a new choice goes back.
let seenMove: SeenMove | null = null
watch(() => detail.value && { chat: detail.value.id, at: chatFallback.value?.at }, (current) => {
  if (!current)
    return
  const { seen, moved } = followMove(seenMove, current)
  seenMove = seen
  if (!moved || !chatFallback.value)
    return
  const { provider: first } = chatFallback.value
  // So does a message still sending its files.
  if (sending && leftWithFirstModel(chatFallback.value, { provider: sending.provider || first, model: sending.model }))
    Object.assign(sending, noChoices)
  // A send whose response was lost follows too: tried again, it stays the same message.
  if (submission && leftWithFirstModel(chatFallback.value, { provider: submission.message.provider || first, model: submission.message.model }))
    submission = { key: submission.movedKey, movedKey: submission.movedKey, message: { ...submission.message, ...noChoices } }
  if (!leftWithFirstModel(chatFallback.value, { provider: chosenProvider.value, model: model.value }))
    return
  const unchanged = !!editing.value && editContents() === originalEdit
  switchedCodingAgent('')
  if (unchanged)
    originalEdit = editContents()
})

// A turn that failed or stopped returns the messages it never delivered to the person who wrote
// them: they come back to their composer, ahead of any draft, and leave the conversation so no
// other device restores them again. Restoring waits for an edit or a send to finish.
const restored = new Set<string>()
watch([() => detail.value?.messages, () => state.accountId, readOnly, inactive, editing, busy], () => {
  const chat = detail.value
  // While switching conversations the previous one is still loaded: its messages are not this draft's.
  if (!chat || chat.id !== selectedChatId.value || !state.accountId || readOnly.value || inactive.value || busy.value)
    return

  const messages = returnedMessages(chat, state.accountId, restored)
  const edited = messages.find(message => message.id === editing.value)
  if (!messages.length || (editing.value && !edited))
    return
  for (const message of messages)
    restored.add(message.id)

  // A returned edit is already in the composer. Keep the person's changes.
  if (edited) {
    editing.value = null
    if (commandText(edited.text, chat.goal) !== edited.text.trim() && !goalCommand(draft.value))
      draft.value = `/goal ${draft.value.trim()}`
  }

  const returned = edited ? messages.filter(message => message.id !== edited.id) : messages
  if (returned.length) {
    // A send whose response was lost and whose message came back starts over with a new identifier.
    if (returned.some(message => message.id === submission?.message.id))
      submission = undefined
    // The message comes back as written: its plan request and agent choices included.
    // A draft already written keeps its own agent choices; a plan request stays one either way.
    const empty = !hasDraft.value
    const composer = restoredComposer(returned, draft.value, chat.goal, privacy.returnedText)
    draft.value = composer.text
    restoreAttachments(composer.attachments)
    if (empty) {
      provider.value = composer.provider || knownProvider.value || ''
      model.value = composer.model
      reasoning.value = composer.reasoning
      speed.value = composer.speed
      forgetCatalog()
    }

    planning.value = planning.value || composer.plan
  }

  // Another device of the same person may have restored and withdrawn it first.
  const generation = compositionGeneration
  void Promise.all(messages.map(message => deleteChatMessage(api, { chatId: chat.id, messageId: message.id })
    .catch((e: unknown) => {
      if (!(e instanceof ApiError && e.status === 404))
        throw e
    })))
    .catch((e: Error) => {
      if (generation === compositionGeneration && chat.id === selectedChatId.value)
        error.value = e.message
    })
}, { immediate: true })

// Leaving plan mode is explicit: this queues an ordinary turn in the same conversation,
// with the agent's usual permissions.
async function implementPlan(sourceId: string) {
  if (dictation.value?.active || hasDraft.value || editing.value || active.value || pending.value.length || delivery.value.sending.length)
    return
  writing.value = true
  planning.value = false
  await send('queue', { sourceId, revision: detail.value!.revision })
}

// The view stays mounted across conversations and across new drafts with different contexts.
function loadConversation(id: string | undefined, previousId: string | undefined) {
  // A pending action belongs to the chat it started in. A first send keeps its
  // composition while opening the conversation it created.
  const replaceDraft = !id && (busy.value || (!previousId && draftKey.value))
  if (replaceDraft || (id && !submitting.value))
    replaceComposition()

  side.closeSubagent()
  resetConversationTools()
  showLive.value = false
  githubOpen.value = false
  sharing.value = false
  reviewing.value = false
  forking.value = undefined
  renaming.value = false
  deletingConversation.value = undefined
  compacting.value = false
  // Coming back to a conversation opens it again, so its current status is not news; the previous
  // conversation's status no longer applies.
  openedId = undefined
  clearTimeout(announcement)
  announcedStatus.value = ''
  connectionOpen.value = false
  technicalDetailsOpen.value = false
  editing.value = null
  error.value = ''
  clearAttachments()
  provider.value = ''
  model.value = ''
  reasoning.value = ''
  resumeReasoningIntent.value = { kind: 'untouched' }
  const opening = !!createdChat.value && createdChat.value.slug === id
  speed.value = ''
  submission = undefined
  const destinationId = opening ? createdChat.value!.id : selectedChatId.value
  createdChat.value = undefined
  // A first message keeps its optimistic bubble while the new chat opens.
  if (outgoing.value?.chatId !== destinationId)
    outgoing.value = null
  if (!id) {
    // An explicit project stays so the server can validate it against the agent's access.
    applyTarget()
  }

  // Plan mode follows the first message into the conversation it created.
  loadDraft({ keepPlanning: opening })
}

watch([chatId, draftAgent, draftProject, linkedProject], ([id], [previousId]) => loadConversation(id, previousId))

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
  <ModelComparisonDialog
    v-if="comparingModels && selectedAgent && panelProject"
    :agent="selectedAgent"
    :project="panelProject"
    :task="draft.trim()"
    :initial-choice="{ provider: chosenProvider, model, reasoning, speed }"
    :scope="workspaceDraftStorageScope(draftScope)"
    :start="compare"
    @close="comparingModels = false"
  />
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
  <ConversationDeletion
    v-if="deletingConversation"
    :chat="deletingConversation"
    @close="closeDeletion"
    @deleted="() => { deletingConversation = undefined; newConversation('', { focus: false }) }"
  />
  <ChatGithubLinks
    v-if="githubOpen && detail && !inactive && !readOnly"
    :key="`${state.installationId}:${state.accountId}:${detail.id}`"
    :chat="detail"
    :can-wait="detail.execution?.status === 'succeeded' && !detail.environmentExpired && !detail.wakeup && !pending.length && !detail.pendingQuestions && !detail.paused"
    @close="githubOpen = false"
  />
  <LiveSessions
    v-if="showLive && detail"
    :key="detail.id"
    :chat-id="detail.id"
    :can-capture="canCapture"
    @capture="capture"
    @close="showLive = false"
  />
  <VisualEditor
    v-if="visual"
    :source="visual"
    :filename="visualName"
    :attach="attachVisual"
    @close="visual = undefined"
  />
  <VisualComparison
    v-if="comparing && editableImages.length >= 2"
    :images="editableImages"
    :attachments="attachments"
    :prepare="prepareComparison"
    :attach="attachComparison"
    @close="comparing = false"
  />
  <ConversationSharing
    v-if="sharing && detail"
    :key="detail.id"
    :chat-id="detail.id"
    @close="sharing = false"
  />
  <ConversationReview
    v-if="reviewing && detail && !readOnly && !inactive"
    :key="JSON.stringify([state.installationId, state.accountId, detail.id])"
    :chat="detail"
    :timeline="timeline"
    @close="reviewing = false"
  />
  <ConversationFork
    v-if="forking && detail"
    :key="detail.id"
    :chat-id="detail.id"
    :timeline="timeline"
    :sources="forkSources"
    :from="forking.from"
    @close="forking = undefined"
  />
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
  <!-- A phone's home is the Fil alone: a composer kept from a wider window stays out of sight. -->
  <div v-show="!home || !phone" class="flex h-full min-h-0 min-w-0 flex-1">
    <div :class="{ 'restoring-motion': restoringMotion, 'reading-chat': feedShown, 'file-beside': fileBeside && docked }" class="chat-page relative flex h-full min-h-0 min-w-0 flex-1 flex-col gap-3 px-6 pb-4 pt-3 phone:gap-0 phone:px-3 phone:pb-2 phone:pt-[env(safe-area-inset-top)]" v-on="edgeSwipe">
      <ChatSwitcher
        v-if="history"
        :chats="chats"
        :selected="selectedChatId"
        :anchor="switcherAnchor"
        @close="history = false"
        @create="workspaceActions ? workspaceActions.followNewConversation($event) : newConversation()"
        @deleted="id => { if (id === selectedChatId) newConversation('', { focus: false }) }"
      >
        <RouterLink v-slot="{ href, navigate }" to="/" custom>
          <a :href="href" aria-label="Back to the Fil" @click="workspaceActions ? workspaceActions.returnToPhoneFil($event, navigate) : navigate($event)"><Icon :name="Layers" :size="18" />Fil</a>
        </RouterLink>
        <RouterLink v-slot="{ href, navigate }" to="/rules" custom>
          <a :href="href" @click="workspaceActions ? workspaceActions.followWorkspacePage($event, navigate, '/rules') : navigate($event)"><Icon :name="Zap" :size="18" />Rules</a>
        </RouterLink>
        <RouterLink v-slot="{ href, navigate }" to="/settings" custom>
          <a :href="href" @click="workspaceActions ? workspaceActions.followSettings($event, navigate) : navigate($event)"><Icon :name="Settings" :size="18" />Settings</a>
        </RouterLink>
      </ChatSwitcher>
      <header v-if="!home" class="chat-header">
        <span role="status" class="sr-only">{{ announcedStatus }}</span>
        <button
          class="chat-float hidden size-11 place-items-center phone:grid"
          data-responsive-nav="fil-conversation-back"
          aria-label="Conversations"
          aria-haspopup="dialog"
          :aria-expanded="history"
          @click="openConversations"
        >
          <Icon :name="PanelLeft" :size="20" />
        </button>
        <button
          ref="sidebarButton"
          class="chat-float grid size-11 place-items-center phone:hidden"
          aria-controls="workspace-sidebar"
          :aria-label="sidebarCollapsed ? 'Show sidebar' : 'Hide sidebar'"
          :data-tip="sidebarCollapsed ? 'Show sidebar' : 'Hide sidebar'"
          data-side="bottom"
          :aria-expanded="!sidebarCollapsed"
          @click="toggleSidebar"
        >
          <Icon :name="PanelLeft" :size="20" />
        </button>
        <ConversationTitle
          :key="chatId"
          ref="titleControl"
          :title="heading?.title || 'New conversation'"
          :project="headerProject"
          :requester="heading?.requester"
          :description="phoneDescription"
          :disk-wait="diskWait"
          :disk-label="diskWait ? waitNotice?.message : undefined"
          @switch="openConversations"
        />
        <div class="flex justify-self-end gap-2.5">
          <button
            v-if="shareAction"
            class="chat-float grid size-11 place-items-center tablet:hidden"
            :aria-label="shareAction.label"
            aria-haspopup="dialog"
            :data-tip="shareAction.label"
            data-side="bottom"
            @click="shareAction.run()"
          >
            <Icon :name="Share2" :size="19" />
          </button>
          <button
            ref="detailsButton"
            class="chat-float relative grid size-11 place-items-center"
            aria-label="Conversation panel"
            :aria-expanded="(panelOpen || sideOpen) && !fileBeside"
            :aria-description="[liveStatus, files.length ? `Files: ${files.length}` : ''].filter(Boolean).join(' · ') || undefined"
            @click="togglePanel($event.currentTarget as HTMLElement)"
          >
            <Icon :name="PanelRight" :size="20" />
            <span v-if="headerState?.failed || nodeExecution?.attention || contextAlert" aria-hidden="true" class="absolute top-0 right-0 size-2.5 rounded-full bg-coral ring-2 ring-surface" />
          </button>
        </div>
      </header>
      <NodeExecution
        v-if="detail?.execution && state.installationRole === 'owner'"
        ref="nodeExecution"
        :key="detail.execution.chatId"
        variant="panel"
        :run="detail.execution"
        :fallback-focus="visibleMenuTrigger"
      />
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
        :covered="fileBeside"
        @show="side.uncover"
        @back="backToPanel"
        @close="closePanel"
        @reveal="revealSideReply"
      />
      <!-- Retire the desktop transition with its layout, even mid-exit, before the drawer takes over. -->
      <Transition v-if="docked" name="conversation-panel">
        <aside
          v-if="panelOpen"
          v-show="!subagentTeam && !fileBeside"
          class="absolute top-[68px] right-4 bottom-4 z-10 flex w-84 flex-col overflow-hidden rounded-[20px] border border-line bg-surface shadow-[0_3px_8px_#10182806,0_14px_38px_#1018280d]"
          aria-label="Conversation panel"
        >
          <ConversationPanel ref="overview" v-bind="panelProps" />
        </aside>
      </Transition>
      <aside
        v-if="subagentTeam && docked"
        v-show="!fileBeside"
        ref="subagentActivity"
        class="absolute top-[68px] right-4 bottom-4 z-10 w-100 overflow-hidden rounded-[20px] border border-line bg-surface shadow-lg"
        aria-label="Subagent activity"
      >
        <SubagentPanel
          :class="{ 'restoring-motion': restoringMotion }"
          :team="subagentTeam"
          :selected="openedSubagent!"
          :active="runActive"
          @select="side.openSubagent"
          @close="closeSubagent"
        />
      </aside>
      <div class="flex min-h-0 flex-1 flex-col [container-type:inline-size]">
        <section
          ref="chatBody"
          class="chat-workspace relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
          :class="[docked && (fileBeside ? 'with-file' : subagentTeam || sideOpen ? 'with-thread' : panelOpen && 'with-panel'), { 'chat-start': centred }]"
          :style="{ '--dock-overlap': `${dockOverlap}px` }"
          :aria-busy="!!route.params.id && !detail"
          aria-label="Chat workspace"
          @click.capture="returnToReading"
        >
          <!-- A floating pill, as on Android: connection status never moves the conversation. -->
          <p v-if="connectionNotice && !detail?.isComparison" role="status" class="pointer-events-none absolute top-[calc(var(--chat-head,0px)+12px)] left-[calc((100%-var(--scroll-extension))/2)] z-10 m-0! -translate-x-1/2 rounded-full border border-line bg-surface/95 px-3 py-1.5 text-xs whitespace-nowrap text-muted shadow-[0_4px_16px_#0000000f] backdrop-blur-sm">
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
          <ModelComparison
            v-else-if="detail?.isComparison"
            :key="detail.id"
            :chat-id="detail.id"
            :scope="workspaceDraftStorageScope(draftScope)"
            :read-only="readOnly || !selectedAgent?.access.delegation || !panelProject || !worksIn(selectedAgent, panelProject.id)"
          />
          <div v-else-if="starting && phone" class="chat-chooser flex min-h-0 flex-1 flex-col overflow-auto px-6 pb-[8vh] pt-8 text-center phone:px-2 phone:py-5">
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
                  v-for="idea in ideas"
                  :key="idea"
                  class="rounded-full bg-surface px-4 py-2.5 text-xs text-muted hover:bg-hover hover:text-ink disabled:opacity-50"
                  :disabled="busy"
                  @click="startFrom(idea)"
                >
                  {{ idea }}
                </button>
              </div>
            </div>
          </div>
          <header v-else-if="centred" class="mx-auto w-full max-w-188 shrink-0 px-5" :class="balanced ? 'pt-10 pb-7 text-center short:pt-4 short:pb-3' : 'flex items-center gap-4 pt-14 pb-5 short:pt-4'">
            <img
              src="/brand/cairn-stones.webp"
              alt=""
              width="420"
              height="443"
              class="shrink-0"
              :class="balanced ? 'mx-auto mb-5 h-37 w-auto short:h-16 short:mb-2' : 'h-15.5 w-auto'"
            >
            <div class="min-w-0">
              <component :is="home ? 'h1' : 'h2'" class="font-heading font-extrabold tracking-[-.035em] text-ink" :class="balanced ? 'text-4xl!' : 'text-[28px]!'">
                {{ balanced ? 'All balanced' : 'What are we building?' }}
              </component>
              <p v-if="balanced" class="mt-1.5 text-[15px] wrap-anywhere text-muted">
                {{ balancedNote }}
              </p>
            </div>
            <ResourceListStatus
              v-if="!detail && !targetReady && !noAgent"
              kind="agents"
              errors-only
            />
          </header>
          <ActivityFeed
            v-else
            ref="activity"
            :key="streamPath"
            :cache-key="streamPath"
            :position="joining ? undefined : live.position"
            :synced="live.synced.value"
            :deliverables="deliverables"
            :outcome="detail?.execution?.status === 'succeeded' ? detail.execution.outcome : null"
            :sending="delivery.sending"
            :events="events"
            :timeline="timeline"
            :environment-expired="detail?.environmentExpired"
            :environment-expired-at="detail?.environmentExpiredAt"
            :read-only="readOnly"
            :quota="quota"
            :chat-id="detail?.id"
            :coding-agent-switch="detail?.codingAgentSwitch"
            :can-manage-accounts="state.installationRole === 'owner'"
            :busy="busy"
            :wakeup="liveWait"
            :active="detail?.execution?.status === 'running' && !quota && !diskWait"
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
            :skills="skillNames"
            :subagent-bar="!!overview?.home && panelOpen && !fileBeside && subagentBar"
            :can-ask="!readOnly && !!detail?.canAskSideQuestion"
            :fork-sources="forkSources"
            :side-questions="sideQuestionCounts"
            :panel-open="panelOpen || sideOpen"
            :files-docked="docked && fileFits"
            compact-toolbar
            chat
            :can-implement="!readOnly && !dictation?.active && !hasDraft && !editing && !busy && !inactive && !active && !pending.length && !delivery.sending.length"
            @toggle-panel="togglePanel"
            @file-beside="fileBeside = $event"
            @fork="forking = { from: $event }"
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
            v-if="!inactive && !detail?.isComparison"
            ref="dock"
            :class="[centred ? 'max-w-188' : 'max-w-205 pt-3', { 'chat-dock': feedShown, 'is-compact': compactComposer && !questionPlaced }]"
            class="mx-auto w-full shrink-0 px-5 pb-1 phone:px-0 phone:pt-2"
          >
            <UiNotice
              v-if="detail?.environmentExpired && detail.environmentError"
              role="status"
              class="mb-3"
              tone="info"
            >
              Cleanup will retry: {{ detail.environmentError }}
            </UiNotice>
            <ChatSecretRequests
              v-if="detail && !readOnly && detail.id === selectedChatId && state.installationRole === 'owner'"
              :key="`${state.accountId}:${state.installationId}:${detail.id}`"
              :chat-id="detail.id"
              :agent="headerAgent"
              :active="active"
            />
            <ChatQuestions
              v-if="detail"
              ref="questionCard"
              :conversation="detail.id"
              :questions="detail.questions || []"
              :active="active"
              :suspended="suspended"
              :highlighted="typeof route.query.question === 'string' ? route.query.question : undefined"
              :read-only="readOnly"
              :inline="!phone"
              :writing="hasDraft || !!editing"
              :agent="detail.agentName"
              @place="questionPlaced = $event"
              @release="textarea?.focus()"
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
                To keep your current Privacy settings, <NewConversationLink :query="{ agent: detail?.agentId, project: detail?.projectId ?? '' }" class="font-medium text-accent underline">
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
              v-if="shownNotice && !diskWait && !quota && !recovery"
              role="status"
              class="mb-3"
              :tone="shownNotice.account ? 'warning' : 'info'"
              :icon="shownNotice.account ? KeyRound : Hourglass"
              :title="shownNotice.account ? `${shownNotice.account} account needed` : undefined"
            >
              <p>
                {{ shownNotice.message }}
              </p>
              <RouterLink v-if="shownNotice.account && state.installationRole === 'owner'" to="/connections" class="mt-1 inline-flex font-semibold text-accent underline">
                Open Connections
              </RouterLink>
            </UiNotice>
            <UiNotice
              v-if="fallbackNotice && !quota && !recovery && !waitNotice"
              role="note"
              class="mb-3"
              tone="info"
              :icon="Repeat"
              :title="fallbackNotice.title"
              data-testid="chat-fallback"
            >
              <p role="status">
                {{ returning ? `Your next message returns to ${fallbackNotice.first}.` : fallbackNotice.reason }}
              </p>
              <template v-if="!readOnly && !returning" #action>
                <UiButton
                  size="small"
                  class="self-center"
                  :disabled="busy || !!editing"
                  :aria-label="`Return to ${fallbackNotice.first}`"
                  @click="returnToFirstModel"
                >
                  <span>Return<span class="tablet:hidden">&nbsp;to {{ fallbackNotice.first }}</span></span>
                </UiButton>
              </template>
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
            <ChatFollowups
              v-if="detail && !detail.isComparisonTrial"
              :key="`followups:${streamPath}`"
              ref="followups"
              :chat="detail"
              :disabled="busy"
              :read-only="readOnly || noAgent"
              @scheduled="scheduledDraft"
            />
            <GoalBar
              v-if="detail?.goal && !detail.isComparisonTrial"
              :key="`goal:${streamPath}`"
              :chat="detail"
              :busy="busy"
              :can-resume="!readOnly"
              @update="updateGoal"
            />
            <PlanBar v-if="currentPlan" :key="streamPath" :plan="currentPlan" />
            <ComposerDictation
              ref="dictation"
              :target="dictationTarget"
              :chat-id="detail?.id"
              :project-key="vocabularyKey"
              :project-name="headerProject || undefined"
              :suggestions="suggestedTerms"
              :draft="draft"
              :disabled="readOnly || noAgent || !!editing || state.signingOut"
              :covered="dictationCovered"
              @insert="insertTranscript"
            />
            <form
              v-show="!questionPlaced"
              ref="composerForm"
              class="chat-composer relative rounded-card border border-line bg-surface p-1 focus-within:border-focus-ring"
              :class="{ 'z-10': centred }"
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
                  :comparison-task-id="detail?.comparisonTaskId"
                  :models="codexModels"
                  :paused="!!detail?.paused"
                  :working="active"
                  :queue-only="currentProvider === 'acp'"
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
                    :disabled="busy"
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
                  :editable-images="canEditImage ? editableImages : []"
                  :disabled="busy"
                  class="mb-1.5"
                  @annotate="annotate"
                  @remove="removeAttachment"
                />
                <UiButton
                  v-if="editableImages.length >= 2"
                  size="small"
                  :disabled="!canEditImage"
                  @click="comparing = true"
                >
                  Compare images
                </UiButton>
                <p
                  v-if="planBlocked"
                  role="status"
                  class="px-2 text-sm text-danger"
                  data-testid="plan-unavailable"
                >
                  {{ planUnavailableMessage }}
                </p>
                <p
                  v-if="draftGoal.hint"
                  role="status"
                  class="mb-1.5! px-2 text-xs text-muted"
                  data-testid="goal-hint"
                >
                  {{ draftGoal.hint }}
                </p>
                <div v-if="reviewItems.length || hideNext" class="mb-2 grid max-h-36 gap-2 overflow-auto rounded-xl bg-soft p-2 text-xs">
                  <p role="status">
                    {{ hideNext ? 'Your next text paste will be hidden.' : 'Possible secrets removed. Only the numbered markers will be saved in drafts.' }}
                    <button
                      v-if="hideNext"
                      type="button"
                      class="font-semibold text-accent"
                      @click="hidePaste"
                    >
                      Cancel hidden paste
                    </button>
                    Detection can miss secrets. For passwords, ask the agent to request a private 1Password fill.
                  </p>
                  <div v-if="reviewItems.length" class="flex flex-wrap items-center gap-2">
                    <div v-for="{ marker, entry } in reviewItems" :key="marker" class="inline-flex flex-wrap items-center gap-2 rounded-xl border border-line bg-surface px-2 py-1">
                      <label v-if="entry" class="inline-flex! flex-row! items-center gap-1 text-xs!">
                        <input v-model="entry.include" type="checkbox" :disabled="busy">
                        {{ marker }} · Not a secret, include on send
                      </label>
                      <span v-else>{{ marker }} · Original forgotten</span>
                      <button
                        type="button"
                        class="font-semibold text-accent"
                        :aria-label="`Remove ${marker}`"
                        :disabled="busy"
                        @click="discardSecrets(marker)"
                      >
                        Remove
                      </button>
                    </div>
                    <button
                      v-if="detections.length"
                      type="button"
                      class="font-semibold text-accent"
                      :disabled="busy"
                      @click="discardSecrets()"
                    >
                      Forget originals
                    </button>
                  </div>
                </div>
                <div class="composer-entry">
                  <SkillTextarea
                    ref="textarea"
                    v-model="draft"
                    :compact="compactComposer"
                    :skills="skills"
                    aria-label="Message"
                    autocomplete="off"
                    :spellcheck="false"
                    :disabled="readOnly || noAgent"
                    :placeholder="compactComposer ? `Message ${headerAgent}…` : readOnly || noAgent ? 'Only people with access to this agent can write here' : planning ? 'Describe what to plan… The agent proposes without changing anything' : liveWait?.wakeup ? (held ? 'Add to the queue — this cancels the wait' : 'Reply now — this cancels the wait') : diskWait ? 'Add a message…' : steers ? 'Message the agent while it works…' : responding ? 'Add a follow-up…' : skills.length ? `${centred && !detail ? 'Give a task to an agent' : 'Message your agent'}… Type $ for skills` : centred && !detail ? 'Give a task to an agent…' : 'Message your agent…'"
                    :menu-below="centred"
                    :rows="feedShown ? 1 : 2"
                    maxlength="50000"
                    @paste="privacy.paste"
                    @focus="beginWriting"
                    @input="beginWriting"
                    @click="beginWriting"
                    @keydown="key"
                    @skills-open="refreshSkills().catch(() => {})"
                  />
                </div>
                <div class="composer-tools flex items-center justify-between gap-2 pt-2">
                  <div class="flex min-w-0 flex-1 items-center gap-1" :class="{ 'flex-wrap gap-y-2': centred }">
                    <AttachMenu
                      :trigger-class="iconButton"
                      :disabled="busy || readOnly || noAgent"
                      :full="attachments.length >= MAX_ATTACHMENTS"
                      :hiding="hideNext"
                      :dictation="!dictationCovered && !editing && !dictation?.active"
                      :live="!!detail && state.installationRole === 'owner'"
                      @dictate="dictate"
                      @live="showLive = true"
                      @files="addFiles"
                      @hide-paste="hidePaste"
                    />
                    <ComposerTarget
                      v-if="centred && !detail && targetReady"
                      v-model:agent="agentId"
                      v-model:project="projectId"
                      :agents="agents"
                      :projects="projects"
                      :disabled="busy"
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
                        @reasoning-choice="resumeReasoningIntent = $event"
                      />
                      <button
                        v-if="offersComparison"
                        type="button"
                        class="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-full px-3 text-sm font-medium text-muted hover:bg-hover disabled:opacity-50 phone:px-2"
                        aria-label="Compare models"
                        aria-haspopup="dialog"
                        :title="canCompare ? 'Compare models on separate copies of this project' : 'Write a text message without attachments, a goal or plan mode to compare models'"
                        :disabled="busy || !canCompare"
                        @click="comparingModels = true"
                      >
                        <Icon :name="GitFork" :size="15" /><span class="phone:hidden">Compare</span>
                      </button>
                      <button
                        v-if="planAllowed || planning"
                        type="button"
                        class="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-full px-3 text-sm font-medium disabled:opacity-50"
                        :class="planning ? 'bg-soft text-accent' : 'text-muted hover:bg-hover'"
                        :aria-pressed="planning"
                        aria-label="Plan first"
                        :title="planAllowed && planAvailable ? 'Plan first: the agent explores and proposes an approach without changing files, using the network from its shell or calling tools with external effects. Implement it afterwards in this conversation.' : planUnavailableMessage"
                        :disabled="busy || ((!planAllowed || !planAvailable) && !planning)"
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
                      v-if="detail && !detail.isComparisonTrial && !editing && !readOnly && !noAgent && !planning && !attachments.length && !detections.some(entry => entry.include) && !compactComposer && !draftGoal.command"
                      type="button"
                      class="round-action text-muted hover:bg-hover"
                      aria-label="Schedule message"
                      title="Schedule message"
                      :disabled="busy || !!dictation?.active"
                      @click="followups?.open(draft)"
                    >
                      <Icon :name="CalendarClock" :size="18" />
                    </button>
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
          <div v-if="centred && !detail && !noAgent" class="mx-auto w-full max-w-188 shrink-0 px-5 pb-10">
            <div
              v-if="pairs.length && !balanced"
              class="flex flex-wrap items-center gap-2"
              role="group"
              aria-label="Recent pairs"
            >
              <span aria-hidden="true" class="mr-1 ml-1 text-[13px] text-muted">Recent pairs</span>
              <button
                v-for="pair in pairs"
                :key="pair.key"
                type="button"
                class="press inline-flex h-9 max-w-full items-center gap-2 rounded-full border border-line bg-surface pr-3.5 pl-1.5 text-[13px] text-ink hover:bg-hover disabled:opacity-50"
                :aria-label="`${pair.agentName}, ${pair.projectName || 'all projects'}`"
                :disabled="busy"
                @click="startWith(pair)"
              >
                <AgentAvatar :name="pair.agentName" :identity="pair.agentId" :size="22" />
                <span class="truncate font-medium">{{ pair.agentName }}</span>
                <span class="truncate text-muted">{{ pair.projectName || 'All projects' }}</span>
              </button>
            </div>
            <div v-else class="flex flex-wrap gap-2" :class="{ 'justify-center': balanced }">
              <button
                v-for="idea in ideas"
                :key="idea"
                type="button"
                class="press inline-flex h-9 items-center rounded-full border border-line bg-surface px-3.5 text-[13px] font-medium text-ink hover:bg-hover disabled:opacity-50"
                :disabled="busy"
                @click="startFrom(idea)"
              >
                {{ idea }}
              </button>
            </div>
            <FilHome v-if="home && shellFil" />
          </div>
        </section>
      </div>
    </div>
    <Modal
      v-if="panelOpen && !docked"
      title="Conversation panel"
      lateral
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
      @select="side.openSubagent"
      @close="closeSubagent"
    />
  </Modal>
</template>

<style scoped>
@media (prefers-reduced-motion: no-preference) {
  /* Fade in at rest, usable at once: a control sliding from under the pointer mid-press loses its click. */
  .conversation-panel-enter-active {
    transition: opacity 180ms ease;
  }
  .conversation-panel-leave-active {
    transition: transform 260ms var(--ease-signal), opacity 180ms ease;
    transform-origin: center right;
  }
  .conversation-panel-enter-from {
    opacity: 0;
  }
  .conversation-panel-leave-to {
    transform: translateX(24px) scale(.97);
    opacity: 0;
    pointer-events: none;
  }
}
.reading-chat {
  --chat-head: 76px;
}
/* A softer blur carries the transition into the first readable line. */
.reading-chat::before,
.reading-chat::after {
  content: "";
  position: absolute;
  inset: 0 0 auto;
  height: calc(var(--chat-head) + env(safe-area-inset-top));
  /* Above the history, below the composer and its popovers. */
  z-index: 9;
  pointer-events: none;
}
.reading-chat::before {
  backdrop-filter: blur(2px);
  mask-image: linear-gradient(to bottom, black 50%, transparent);
}
.reading-chat::after {
  background: color-mix(in srgb, var(--color-canvas) 30%, transparent);
  backdrop-filter: blur(12px);
  mask-image: linear-gradient(to bottom, black 10%, transparent 85%);
}
.reading-chat .chat-header {
  position: absolute;
  top: max(8px, env(safe-area-inset-top));
  inset-inline: 24px;
  pointer-events: none;
  z-index: 15;
}
.reading-chat .chat-header > :not(.sr-only) { pointer-events: auto; }
@media (max-width: 640px) {
  .reading-chat .chat-header { inset-inline: 12px; top: max(6px, env(safe-area-inset-top)); }
}
.file-beside .chat-header { inset-inline-end: calc(var(--file-width) + 32px); }
.chat-header {
  display: grid;
  grid-template-columns: minmax(max-content, 1fr) minmax(0, auto) minmax(max-content, 1fr);
  align-items: center;
  gap: 10px;
  flex: none;
  padding-block: 6px;
}
.chat-header :deep(.chat-float) {
  min-width: 0;
  border: 1px solid var(--color-line);
  border-radius: 26px;
  background: color-mix(in srgb, var(--color-raised) 79%, transparent);
  color: var(--color-ink);
  box-shadow: 0 2px 3px #302b2210, 0 6px 24px -8px #16151d21;
  backdrop-filter: blur(16px);
  transition: background .16s, color .16s;
}
.chat-header :deep(.chat-float:hover) { background: var(--color-hover); }
.chat-header button[aria-expanded=true].chat-float:not([aria-controls="workspace-sidebar"]) { background: var(--color-accent); color: var(--color-on-brand); }
@media (max-width: 640px) {
 .chat-header { gap: 7px; padding-block: 8px; }
}
/* One scroller holds the title, the composer and what follows; short pages sit in the middle. */
.chat-start {
  overflow: hidden auto;
  overscroll-behavior: contain;
}
.chat-start > :nth-child(1 of header) { margin-top: auto; }
.chat-start > :last-child { margin-bottom: auto; }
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
