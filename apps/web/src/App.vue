<script setup lang="ts">
import type { LocationQueryRaw, NavigationFailure } from 'vue-router'
import type { SnoozeTrigger } from '../../../packages/contracts/generated/typescript/SnoozeTrigger'
import type { IconName } from './icons'
import type { FilConversationOrigin } from './navigation-focus'
import type Chats from './views/Chats.vue'
import {
  computed,
  defineAsyncComponent,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  onWatcherCleanup,
  provide,
  ref,
  shallowRef,
  watch,
} from 'vue'
import {
  isNavigationFailure,
  NavigationFailureType,
  useRoute,
  useRouter,
} from 'vue-router'
import { useAgentPortraits } from './agent-avatars'
import { analytics } from './analytics'
import {
  notify,
  ownerPage,
  refreshUsableAgents,
  state,
  useWorkspaceRefresh,
} from './api'
import {
  clearStoredWorkspacePath,
  consumeWorkspaceReturnPath,
  installationHost,
  isWorkspaceKeyboardReturn,
  rememberWorkingDraft,
  rememberWorkspacePath,
  storedWorkspacePath,
  workspaceKeyboardDestination,
  workspaceKeyboardReturnParam,
  workspaceLatestParam,
  workspaceReturnParam,
} from './beacon-location'
import { useChatList } from './chat-list'
import AgentsColumn from './components/AgentsColumn.vue'
import CommandPalette from './components/CommandPalette.vue'
import ConnectionSheet from './components/ConnectionSheet.vue'
import FilColumn from './components/FilColumn.vue'
import Icon from './components/Icon.vue'
import InstallationHeader from './components/InstallationHeader.vue'
import Modal from './components/Modal.vue'
import NavRail from './components/NavRail.vue'
import SettingsNav from './components/SettingsNav.vue'
import ShortcutSheet from './components/ShortcutSheet.vue'
import UiButton from './components/UiButton.vue'
import { provideDictations } from './dictation-sessions'
import { snoozeConversation } from './dismissals'
import { filBadge } from './fil-home'
import {
  filFocusedControl,
  filSearchFocused,
  filSearchSelection,
  filSnoozeDate,
  filSnoozing,
  resetFilView,
} from './fil-view'
import {
  ArrowLeft,
  Check,
  Inbox,
  LoaderCircle,
  Plus,
  Settings,
  Zap,
} from './icons'
import { installationKey } from './installation-context'
import {
  conversationFilOrigin,
  filConversationBack,
  focusAndReveal,
  focusIsUnclaimed,
  focusNavigationDestination,
  focusOpenFilRow,
  focusPageHeading,
  focusPhoneFilOrigin,
  focusResponsiveNav,
  focusWorkspaceReturn,
  menuTrigger,
  plainLinkActivation,
  responsiveNavKey,
  restoreUnclaimedFocus,
  trackLayoutFocus,
  workspaceShortcutDestination,
} from './navigation-focus'
import { nextAgent, projectOpen } from './new-conversation'
import { localReads } from './reads'
import { preloadWorkspacePages, startConversationFromCentralAccount, workspaceNavigationTarget } from './router'
import { scheduledTimestamp } from './schedule-time'
import {
  focusSettingsDestinationKey,
  integrationPage,
  pendingPhoneSectionFocus,
  phoneLayoutKey,
  phoneSettingsFocusParam,
  phoneSettingsReturnSection,
  settingsPage,
} from './settings-paths'
import { settingsSectionId, settingsSectionRequest } from './settings-sections'
import { typingTarget } from './shortcuts'
import { filOf, filSections, filViews } from './signal'
import { useSpaceNotes } from './space-status'
import { useConfigurationScroll } from './use-configuration-scroll'
import {
  activateNewConversation,
  newComposerHash,
  spaceNotesKey,
  workspaceActionsKey,
  workspaceFilKey,
} from './workspace-actions'
import {
  accountDraftReturnParam,
  activeWorkingDraftId,
  activeWorkingDraftScope,
  restoreAccountDrafts,
  validAccountDraftReturn,
} from './workspace-drafts'
import { fullWidthPage, workspaceSection } from './workspace-section'

const emit = defineEmits<{ newComposer: [] }>()

useAgentPortraits()
provideDictations()

const router = useRouter()
const route = useRoute()
const ConversationOrganizer = defineAsyncComponent(() => import('./components/ConversationOrganizer.vue'))
// The hosted shell mounts on a new document. Consume the intent before Chats
// restores a paused reading position, then remove the flag with the other handoffs.
const joiningLatest = ref(installationHost && route.path.startsWith('/chats/') && route.query[workspaceLatestParam] === '1' ? route.path : '')
const organizer = shallowRef<{ query: string, projectId?: string }>()
const paletteOpen = ref(false)

function organize(query: string, projectId?: string) {
  closePalette()
  organizer.value = { query, projectId }
}

// Discard searches and personal selections even if the shell survives a change of identity.
watch(() => [state.accountId, state.installationId, state.authenticated, state.signingOut], () => {
  joiningLatest.value = ''
  organizer.value = undefined
  paletteOpen.value = false
}, { flush: 'sync' })
const palette = ref<InstanceType<typeof CommandPalette>>()
watch(paletteOpen, (open) => {
  if (open)
    analytics.track('command_palette_opened')
})
watch(
  () => !state.installationId ? 'none' : state.connectionLost || state.installationOnline === false ? 'offline' : state.transportRoute === 'direct' ? 'direct' : 'relay',
  (route, previous) => {
    analytics.setContext({ transportRoute: route })
    if (previous && previous !== 'none' && route !== 'none' && route !== previous) {
      analytics.track('transport_route_changed', {
        route,
        previous_route: previous,
        connection_lost: state.connectionLost,
        installation_online: state.installationOnline,
        document_hidden: document.hidden,
      })
    }
  },
  { immediate: true },
)
const shortcutsOpen = ref(false)
const dialogRow = ref<string>()

// A dialog owns focus while open. Keep its Fil opener mounted across
// scroll, resizing and live reordering until the dialog returns focus.
watch([paletteOpen, shortcutsOpen, filSnoozing], async ([palette, shortcuts, snoozing]) => {
  if (palette || shortcuts || snoozing) {
    const active = document.activeElement
    const opener = menuTrigger(active) ?? active
    dialogRow.value = snoozing?.key ?? opener?.closest<HTMLElement>('[data-fil-key]')?.dataset.filKey ?? dialogRow.value
    return
  }

  await nextTick()
  if (!paletteOpen.value && !shortcutsOpen.value && !filSnoozing.value)
    dialogRow.value = undefined
})

const conversationView = ref<InstanceType<typeof Chats>>()
const mainLandmark = ref<HTMLElement>()
const mainScroller = ref<HTMLElement>()
const sidebarCollapsed = ref(false)

async function joinConversation(to: string) {
  joiningLatest.value = to
  if (route.path !== to)
    await navigateWorkspace(to, true)
  if (route.path !== to)
    joiningLatest.value = ''
  organizer.value = undefined
}

// Only conversations have a control for reopening the desktop sidebar.
watch(() => route.path.startsWith('/chats'), (inChat) => {
  if (!inChat)
    sidebarCollapsed.value = false
})

const pointerOutsideConversation = ref(false)
const connectionOpen = ref(false)
let connectionOpener: HTMLButtonElement | undefined
provide(workspaceActionsKey, {
  search: () => { paletteOpen.value = true },
  organizing: computed(() => !!organizer.value),
  joiningLatest,
  organize,
  sidebarCollapsed,
  connectionOpen,
  openConnection: (opener) => {
    connectionOpener = opener
    connectionOpen.value = true
  },
  followNewConversation,
  startConversationWith: (text, opener, query) => openNewConversation(text, true, opener, query),
  followWorkspacePage,
  followSettings,
  openPhoneFilConversation,
  returnToPhoneFil,
})

function closeNewComposerDialogs() {
  emit('newComposer')
  shortcutsOpen.value = false
  connectionOpen.value = false
  filSnoozing.value = null
}

function connectionReturnFocus() {
  if (connectionOpener?.getClientRects().length)
    return connectionOpener

  const controls = document.querySelectorAll<HTMLButtonElement>('button[data-responsive-nav="installation-connection"]')
  return Array.from(controls).find(control => control.getClientRects().length) ?? mainScroller.value
}

function trackConversationPointer(event: PointerEvent) {
  pointerOutsideConversation.value = !(event.target instanceof Element && event.target.closest('main, [data-fil-key]'))
}

const phoneQuery = window.matchMedia('(width <= 640px)')
const phone = ref(phoneQuery.matches)
// The agent of the message being prepared on the home page of a wide window.
const newMessageAgent = computed(() => route.path === '/' && !phone.value ? conversationView.value?.newMessageAgent : undefined)

// Who receives words given from the palette, read as it opens.
const paletteAgent = computed(() => {
  if (!paletteOpen.value)
    return ''
  return newMessageAgent.value ?? conversationView.value?.nextAgent?.() ?? nextAgent()
})

async function newConversation(text: string, keyboard: boolean, query?: LocationQueryRaw) {
  // Until the home page's message has left, words added to it would go to the wrong conversation.
  if (route.path === '/' && conversationView.value?.sendingFirst) {
    notify('Your message is still being sent. Try again in a moment.')
    return
  }

  // On the home page, words typed in the palette join the message being prepared, with its files and choices.
  if (!query && text && newMessageAgent.value && !conversationView.value?.attempted()) {
    closeNewComposerDialogs()
    conversationView.value?.addWords(text)
    await conversationView.value?.focusNewComposer()
    return
  }

  if (!query && conversationView.value?.newConversation && (route.path.startsWith('/chats') || conversationView.value.attempted())) {
    closeNewComposerDialogs()
    return conversationView.value.newConversation(text)
  }

  if (await startConversationFromCentralAccount(text, keyboard, query))
    return

  if (!conversationView.value?.focusNewComposer) {
    // The destination may be replayed after a discard confirmation or opened on another origin.
    const failure = await router.push({ path: '/chats', query, hash: newComposerHash })
    if (!failure && text) {
      await nextTick()
      if (route.path === '/chats')
        conversationView.value?.addWords(text)
    }

    return failure
  }

  if (route.path === '/')
    conversationView.value.forgetAttempt()
  const failure = await router.push({ path: '/chats', query })
  const duplicate = isNavigationFailure(failure, NavigationFailureType.duplicated)
  if (!failure || duplicate) {
    closeNewComposerDialogs()
    await nextTick()
    if (text && route.path === '/chats')
      conversationView.value?.addWords(text)
    await conversationView.value?.focusNewComposer?.(duplicate && !!(query?.agent || query?.project))
  }

  return failure
}

const routerReady = ref(false)
watch([routerReady, () => route.hash, conversationView], async ([ready, hash, view]) => {
  if (!ready || hash !== newComposerHash || route.params.id || !view?.focusNewComposer)
    return

  const destination = { path: route.path, query: route.query }
  closeNewComposerDialogs()
  const failure = await router.replace(destination)
  if (!failure && route.fullPath === router.resolve(destination).fullPath)
    await view.focusNewComposer()
}, { flush: 'post' })

// The rail holds the places of the workspace, new work, search and the account. The list beside it
// follows the place: the Fil, or the sections of the space and of the settings, with the
// installation at its foot. Phones keep their dock with the Fil, Rules and Settings.
const installation = inject(installationKey, null)
const settingsMode = computed(() => settingsPage(route.path))
const settingsScope = computed(() => workspaceSection(route.path) === 'settings' ? 'settings' : workspaceSection(route.path) === 'agents' ? 'agents' : 'space')
// The Rules page fills this list itself. Its editor takes the whole width instead.
const rulesPage = computed(() => workspaceSection(route.path) === 'rules')
// A list beside the page it opens: each scrolls on its own, and choosing keeps the list in place.
const skillsPage = computed(() => /^\/skills(?:\/|$)/.test(route.path))
const splitPage = computed(() => rulesPage.value || skillsPage.value)
const listHidden = computed(() => fullWidthPage(route.path))
const rulesList = computed(() => rulesPage.value && !listHidden.value)
const integrations = computed(() => [
  { to: '/connections', label: 'All' },
  { to: '/plugins', label: 'Plugins' },
  { to: '/mcps', label: 'MCP servers' },
].filter(item => state.installationRole === 'owner' || !ownerPage(item.to)))
const integrationSection = computed(() => integrationPage(route.path) && !route.path.startsWith('/mcps/callback') && !route.path.startsWith('/plugins/oauth/')
  ? integrations.value.find(item => route.path === item.to || route.path.startsWith(`${item.to}/`))
  : undefined)
// Leaving the Settings mode returns to the last page outside it.
const restoredWorkspacePath = consumeWorkspaceReturnPath() ?? storedWorkspacePath(state.accountId, state.installationId)
const workspacePath = ref(restoredWorkspacePath && !settingsPage(new URL(restoredWorkspacePath, window.location.origin).pathname) ? restoredWorkspacePath : '/')
const workspacePathPersisted = rememberWorkspacePath(workspacePath.value, state.accountId, state.installationId)
const returnedSection = phoneSettingsReturnSection(window.location.pathname, window.location.search)
if (returnedSection)
  pendingPhoneSectionFocus.set(router, returnedSection)

void router.isReady().then(async () => {
  const hasWorkspaceReturn = workspaceReturnParam in route.query
  const keyboardReturn = route.query[workspaceKeyboardReturnParam]
  if (hasWorkspaceReturn || phoneSettingsFocusParam in route.query || workspaceKeyboardReturnParam in route.query || workspaceLatestParam in route.query) {
    const query = { ...route.query }
    delete query[workspaceReturnParam]
    delete query[phoneSettingsFocusParam]
    delete query[workspaceKeyboardReturnParam]
    delete query[workspaceLatestParam]
    await router.replace({ path: route.path, query, hash: route.hash })
    if (hasWorkspaceReturn && !workspacePathPersisted)
      rememberWorkspacePath(workspacePath.value, state.accountId, state.installationId)
    if (keyboardReturn === workspaceKeyboardDestination) {
      await nextTick()
      focusDestination(route.path)
    }
    else if (isWorkspaceKeyboardReturn(keyboardReturn) && !settingsMode.value) {
      await restoreWorkspaceFocus()
    }
  }

  routerReady.value = true
})
const navigationDisabled = computed(() => Boolean(installation?.current.value?.disabled))
const backToWorkspaceUrl = computed(() => installation?.current.value?.returnTo)
const inlineAccountDraft = computed(() => route.path === '/settings/account' ? route.query[accountDraftReturnParam] : undefined)
const workspaceLink = computed(() => {
  const target = router.resolve(workspacePath.value).href
  const draftReturn = inlineAccountDraft.value
  if (!validAccountDraftReturn(draftReturn))
    return target

  const url = new URL(target, window.location.origin)
  url.searchParams.set(accountDraftReturnParam, draftReturn)
  return url.href
})
const sidebarBackLink = ref<HTMLAnchorElement>()
const workspaceReturnFromKeyboard = ref(false)
const pendingFilReturn = shallowRef<{ path: string, fallback: Element }>()
provide(phoneLayoutKey, phone)
const phoneFil = ref<HTMLElement>()
const returningPhoneRow = ref<string>()

async function restorePhoneFocus(origin: FilConversationOrigin) {
  // The selected conversation may already be outside the virtual window.
  const fallback = document.activeElement
  returningPhoneRow.value = origin.key
  await nextTick()
  if (route.path === '/' && phone.value && document.activeElement === fallback)
    focusPhoneFilOrigin(phoneFil.value, origin)
  returningPhoneRow.value = undefined
}

let phoneFilOrigin: { path: string, origin: FilConversationOrigin } | undefined
let pendingPhoneFilReturn: { id: string, fallback: Element | null } | undefined
let phoneFilPointerReturn = false

async function openPhoneFilConversation(to: string, origin: FilConversationOrigin, keyboard: boolean) {
  const source = document.activeElement
  const destination = router.resolve(to)
  const failure = await router.push(to)
  if (failure || route.fullPath !== destination.fullPath)
    return

  phoneFilOrigin = { path: destination.path, origin }
  await nextTick()
  if (keyboard && phone.value && route.fullPath === destination.fullPath
    && (document.activeElement === source || focusIsUnclaimed(document))) {
    focusAndReveal(mainScroller.value?.querySelector<HTMLElement>(filConversationBack))
  }
}

async function returnToPhoneFil(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) {
  phoneFilPointerReturn = plainLinkActivation(event) && event.detail > 0
  try {
    await navigate(event)
  }
  finally {
    phoneFilPointerReturn = false
  }
}

watch(settingsMode, (entering) => {
  if (entering || !workspaceReturnFromKeyboard.value)
    return

  workspaceReturnFromKeyboard.value = false
  void restoreWorkspaceFocus()
}, { flush: 'post' })

async function restoreWorkspaceFocus() {
  // The Fil restores its saved scroll position when it mounts.
  await nextTick()

  const path = route.path
  const fallback = focusWorkspaceReturn(document, mainScroller.value, path.startsWith('/chats/'))
  pendingFilReturn.value = fallback && !phone.value ? { path, fallback } : undefined
}

function returnToWorkspace(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) {
  if (navigationDisabled.value) {
    workspaceReturnFromKeyboard.value = false
    event.preventDefault()
    return
  }

  if (plainLinkActivation(event)) {
    const snapshot = inlineAccountDraft.value
    if (validAccountDraftReturn(snapshot)) {
      restoreAccountDrafts(snapshot, activeWorkingDraftId(), { accountId: state.accountId, installationId: state.installationId })
      rememberWorkingDraft(activeWorkingDraftId(), activeWorkingDraftScope())
    }

    workspaceReturnFromKeyboard.value = event.detail === 0
    if (!workspaceReturnFromKeyboard.value) {
      filFocusedControl.value = null
      filSearchFocused.value = false
      filSearchSelection.value = null
    }
  }

  void navigate(event)
}

function focusMain() {
  mainLandmark.value?.focus({ preventScroll: true })
}

function focusDestination(path: string) {
  const section = path.startsWith('/settings/') && settingsSectionId(path.slice('/settings/'.length), route.hash)
  if (section) {
    settingsSectionRequest.value = { id: section, keyboard: true }
    return
  }

  focusNavigationDestination(mainScroller.value, path, sidebarBackLink.value)
}

provide(focusSettingsDestinationKey, () => focusDestination(route.path))

async function handOffNavigation(
  navigate: () => Promise<NavigationFailure | void | undefined>,
  keyboard: boolean,
  opener?: HTMLElement | null,
) {
  // Let the palette close before a route guard opens its discard dialog.
  if (keyboard)
    await nextTick()
  const failure = await navigate()
  await nextTick()

  if (keyboard && isNavigationFailure(failure, NavigationFailureType.aborted))
    restoreUnclaimedFocus(document, opener)

  return !failure || isNavigationFailure(failure, NavigationFailureType.duplicated)
}

async function navigateWorkspace(to: string, keyboard: boolean, opener?: HTMLElement | null) {
  const destination = router.resolve(to)
  const target = workspaceNavigationTarget(destination, keyboard, destination.path === joiningLatest.value)
  if (await handOffNavigation(() => router.push(target), keyboard, opener) && keyboard && route.fullPath === destination.fullPath)
    focusDestination(route.path)
}

async function openNewConversation(text: string, keyboard: boolean, opener: HTMLElement | null, query?: LocationQueryRaw) {
  try {
    const opened = await handOffNavigation(() => newConversation(text, keyboard, query), keyboard, opener)
    if (opened && keyboard && route.path === '/chats')
      focusDestination(route.path)
    return opened
  }
  catch (error) {
    notify(error instanceof Error ? error.message : 'Unable to open the conversation. Please try again.')
    if (keyboard)
      restoreUnclaimedFocus(document, opener)
    return false
  }
}

async function followWorkspacePage(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>, path: string) {
  const keyboard = event.detail === 0 && plainLinkActivation(event)
  if (keyboard) {
    const target = workspaceNavigationTarget(router.resolve(path), true)
    if (typeof target !== 'string') {
      event.preventDefault()
      await router.push(target)
      return
    }
  }

  await navigate(event)
  await nextTick()
  if (keyboard && route.path === router.resolve(path).path)
    focusDestination(route.path)
}

function followSettings(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) {
  if (navigationDisabled.value) {
    event.preventDefault()
    return
  }

  return followWorkspacePage(event, navigate, '/settings')
}

function followNewConversation(event: MouseEvent, query?: LocationQueryRaw) {
  activateNewConversation(event, navigationDisabled.value, (keyboard, opener) => {
    void openNewConversation('', keyboard, opener, query)
  })
}

async function backFromIntegrations(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) {
  const keyboard = event.detail === 0 && plainLinkActivation(event)
  const failure = await navigate(event)
  if (failure || !keyboard || route.path !== '/settings')
    return

  await nextTick()
  const entries = document.querySelectorAll<HTMLAnchorElement>('[data-integrations-entry]')
  Array.from(entries).some(focusAndReveal)
}

function followBackToWorkspace(event: MouseEvent) {
  if (navigationDisabled.value) {
    event.preventDefault()
    return
  }

  if (!plainLinkActivation(event))
    return
  const destination = backToWorkspaceUrl.value
  if (destination && installation?.returnToWorkspace) {
    event.preventDefault()
    installation.returnToWorkspace(destination, event.detail === 0)
  }
}

watch(() => route.fullPath, async () => {
  if (!settingsPage(route.path)) {
    workspacePath.value = route.fullPath
    rememberWorkspacePath(route.fullPath, state.accountId, state.installationId)
  }
  else if (workspacePath.value !== '/') {
    await nextTick()
    if (settingsPage(route.path) && workspacePath.value !== '/')
      rememberWorkspacePath(workspacePath.value, state.accountId, state.installationId)
  }
}, { immediate: true })
watch(() => [state.authenticated, state.accountId, state.installationId], ([authenticated, accountId, installationId], [, previousAccount, previousInstallation]) => {
  if (!authenticated || (previousAccount && accountId !== previousAccount) || (previousInstallation && installationId !== previousInstallation)) {
    clearStoredWorkspacePath(String(previousAccount || ''), String(previousInstallation || ''))
    resetFilView()
    phoneFilOrigin = undefined
    pendingPhoneFilReturn = undefined
    workspacePath.value = '/'
  }
  else if (authenticated && settingsPage(route.path)) {
    const saved = storedWorkspacePath(String(accountId || ''), String(installationId || ''))
    if (saved) {
      workspacePath.value = saved
      rememberWorkspacePath(saved, String(accountId || ''), String(installationId || ''))
    }
  }
})

const layoutFocus = trackLayoutFocus(document)

async function closeConnection(handingOffFocus = false) {
  // WebKit can apply phone CSS before updating the existing MediaQueryList.
  // Read the breakpoint afresh so Vue mounts the opener before focus returns.
  phone.value = window.matchMedia(phoneQuery.media).matches
  // A keyboard handoff needs the dialog closed before the destination takes focus on the next tick.
  if (!handingOffFocus)
    await nextTick()
  connectionOpen.value = false
}

function closePalette() {
  // Escape can arrive before the responsive controls have caught up with a resize.
  phone.value = phoneQuery.matches
  paletteOpen.value = false
}

async function onPhone() {
  const focused = layoutFocus.current()
  const source = focused?.isConnected ? focused : undefined
  const responsiveKey = responsiveNavKey(source ?? null)
  const fromSidebar = source?.closest('.fil, [aria-controls="workspace-sidebar"]')
  const isPhone = phoneQuery.matches
  phone.value = isPhone
  if (isPhone)
    sidebarCollapsed.value = false
  // The target may be a newly mounted Fil or Settings control.
  await nextTick()
  if (!source || phone.value !== isPhone)
    return

  if (isPhone && fromSidebar && route.path.startsWith('/chats')
    && (document.activeElement === source || focusIsUnclaimed(document))
    && focusAndReveal(mainScroller.value?.querySelector<HTMLElement>(filConversationBack))) {
    return
  }

  // The replacement Fil restores the filter's focus and selection together.
  if (route.path === '/' && source.matches('[data-responsive-nav="fil-filter-input"]'))
    return

  focusResponsiveNav(document, source, () => {
    if (settingsMode.value && !phone.value && focusAndReveal(sidebarBackLink.value))
      return

    if (!focusPageHeading(mainScroller.value))
      focusMain()
  }, responsiveKey)
}

const places: Array<{
  to: string
  label: string
  icon: IconName
}> = [
  {
    to: '/',
    label: 'Fil',
    icon: Inbox,
  },
  {
    to: '/rules',
    label: 'Rules',
    icon: Zap,
  },
  {
    to: '/settings',
    label: 'Settings',
    icon: Settings,
  },
]
watch(() => [state.installationRole, route.path], () => {
  if (state.installationRole === 'member' && ownerPage(route.path))
    void router.replace('/settings')
}, { immediate: true })

const {
  configurationActions,
  scrollFromBody,
  scrollFromConfigurationKey,
  scrollFromConfigurationWheel,
  touchConfigurationScrollport,
  handOffConfigurationTouch,
  finishConfigurationScrollportTouch,
  beginConfigurationSwipe,
  moveConfigurationSwipe,
  endConfigurationSwipe,
} = useConfigurationScroll(mainScroller)

const filPage = computed(() => route.path === '/')
// A window narrowed to a phone over home keeps its hidden composer, with its files and choices.
const composerKept = ref(false)
watch([filPage, phone], ([home, narrow], [previousHome, previousNarrow]) => {
  // The phone Fil is also the route between two conversations. Leave any
  // pending reviews mounted, hidden, and scoped to their original draft.
  composerKept.value = home && narrow && (composerKept.value || (previousHome && !previousNarrow) || !!conversationView.value?.hasDictations?.())
}, { flush: 'sync' })
const filWorkspace = computed(() => filPage.value || route.path.startsWith('/chats'))
watch(() => route.path, async () => {
  await nextTick()
  if (!filWorkspace.value)
    mainScroller.value?.scrollTo(0, 0)
}, { flush: 'post' })
const place = computed(() => filWorkspace.value ? 0 : route.path.startsWith('/rules') ? 1 : settingsMode.value ? 2 : -1)
// Reading screens take the whole phone; the dock returns on the three places.
// The agent and MCP pages keep their own save bar at the bottom.
const reading = computed(() => route.path.startsWith('/chats') || route.path.startsWith('/agents/') || route.path.startsWith('/mcps/') || route.path.startsWith('/projects/') || route.path === '/authorize' || route.path.startsWith('/settings/') || listHidden.value || /^\/skills\/./.test(route.path))
const chats = useChatList()
const routeChatId = computed(() => route.path.startsWith('/chats/') && typeof route.params.id === 'string' ? route.params.id : undefined)

function findConversation(id: string | undefined) {
  return id ? chats.value.find(chat => chat.id === id || chat.slug === id) : undefined
}

const listedConversation = computed(() => findConversation(routeChatId.value))
const selectedChatId = computed(() => listedConversation.value?.id ?? routeChatId.value)
const filNow = ref(Date.now())
const filClock = window.setInterval(() => filNow.value = Date.now(), 30000)
onBeforeUnmount(() => clearInterval(filClock))
const fil = computed(() => filOf(chats.value, localReads, filNow.value, state.usableAgents))
provide(workspaceFilKey, { fil, now: filNow })
// Phones list the places of the space in their Settings screen.
const spaceNotes = useSpaceNotes(computed(() => state.authenticated && (phone.value ? route.path === '/settings' : settingsMode.value && settingsScope.value === 'space')), fil)
provide(spaceNotesKey, spaceNotes)
const unread = computed(() => filViews(fil.value).unread)
const selectedFilOrigin = computed(() => conversationFilOrigin(selectedChatId.value, filSections(fil.value)))

// A return from Beacon starts a new document. The Fil can mount before its conversation list.
watch([chats, () => route.path, phone], () => {
  const pending = pendingFilReturn.value
  if (pending && (pending.path !== route.path || phone.value || document.activeElement !== pending.fallback || focusOpenFilRow(document)))
    pendingFilReturn.value = undefined

  const phoneReturn = pendingPhoneFilReturn
  if (!phoneReturn)
    return
  if (route.path !== '/' || !phone.value || document.activeElement !== phoneReturn.fallback) {
    pendingPhoneFilReturn = undefined
    return
  }

  const conversation = findConversation(phoneReturn.id)
  if (conversation) {
    pendingPhoneFilReturn = undefined
    const origin = conversationFilOrigin(conversation.id, filSections(fil.value))!
    void restorePhoneFocus(origin)
  }
}, { flush: 'post' })

watch([() => route.path, routeChatId, selectedFilOrigin, listedConversation], async ([path], [previous, id, departingOrigin, wasListed]) => {
  if (path === previous)
    return

  const explicitOrigin = phoneFilOrigin?.path === previous ? phoneFilOrigin.origin : undefined
  phoneFilOrigin = undefined
  if (path !== '/' || !id || !phone.value || phoneFilPointerReturn)
    return

  // The Fil restores its scroll offset before revealing the returning keyboard focus.
  await nextTick()
  if (route.path !== '/' || !phone.value || !focusIsUnclaimed(document))
    return

  const conversation = findConversation(id)
  const origin = conversationFilOrigin(conversation?.id, filSections(fil.value), explicitOrigin ?? departingOrigin)
  if (origin)
    await restorePhoneFocus(origin)

  // A direct link can open before the list resolves its slug to the Fil row's ID.
  if (!explicitOrigin && !conversation && !wasListed)
    pendingPhoneFilReturn = { id, fallback: document.activeElement }
}, { flush: 'post' })

// Coral while something waits for the person, the accent when work only waits to be read.
const badge = computed(() => filBadge(fil.value))

// The owner may give or remove access to agents at any time: a member's open tab follows
// within a short delay, and at once when it comes back into view.
const USABLE_REFRESH_MS = 30_000
let usableTimer = 0
let chordTimer: number | undefined

function visible() {
  if (!document.hidden && state.authenticated)
    void refreshUsableAgents()
}

useWorkspaceRefresh()
let cancelPreload: (() => void) | undefined
onBeforeUnmount(() => cancelPreload?.())

onMounted(() => {
  cancelPreload = preloadWorkspacePages()
  phoneQuery.addEventListener('change', onPhone)
  document.addEventListener('keydown', key)
  document.addEventListener('pointerdown', trackConversationPointer, true)
  document.addEventListener('visibilitychange', visible)
  usableTimer = window.setInterval(visible, USABLE_REFRESH_MS)
})
onBeforeUnmount(() => {
  layoutFocus.stop()
  phoneQuery.removeEventListener('change', onPhone)
  document.removeEventListener('keydown', key)
  document.removeEventListener('pointerdown', trackConversationPointer, true)
  document.removeEventListener('visibilitychange', visible)
  window.clearInterval(usableTimer)
  window.clearTimeout(chordTimer)
})

watch(() => route.fullPath, () => {
  if (!palette.value?.kept)
    paletteOpen.value = false
})
watch(() => route.path, (path) => {
  connectionOpen.value = false
  organizer.value = undefined
  if (path !== joiningLatest.value)
    joiningLatest.value = ''
})

// Global shortcuts: ⌘K anywhere; single keys only outside fields and dialogs. G starts a chord.
const chordDuration = 1200
const chordUntil = ref(0)

function key(event: KeyboardEvent) {
  if (!state.authenticated || navigationDisabled.value)
    return
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault()
    if (organizer.value)
      return
    if (paletteOpen.value)
      closePalette()
    else
      paletteOpen.value = true

    return
  }

  if (event.key === 'Escape' && event.target instanceof HTMLTextAreaElement && event.target.closest('.chat-composer')) {
    event.target.blur()
    return
  }

  const dialogOpen = !!document.querySelector('dialog:modal')
  if (!dialogOpen)
    scrollFromBody(event)

  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || event.isComposing || typingTarget(event.target) || dialogOpen)
    return
  const letter = event.key.toLowerCase()
  if (Date.now() < chordUntil.value) {
    window.clearTimeout(chordTimer)
    chordUntil.value = 0
    const destination = workspaceShortcutDestination(letter)
    if (destination) {
      event.preventDefault()
      void navigateWorkspace(destination, true, document.activeElement as HTMLElement | null)
    }

    return
  }

  if (letter === 'g') {
    window.clearTimeout(chordTimer)
    chordUntil.value = Date.now() + chordDuration
    chordTimer = window.setTimeout(() => chordUntil.value = 0, chordDuration)
  }
  else if (event.key === '?') {
    event.preventDefault()
    shortcutsOpen.value = true
  }
  else if (letter === 'c') {
    event.preventDefault()
    // On the page of an agent or a project, a new conversation is with that agent or in that project.
    const query = route.path.startsWith('/agents/') && route.params.id !== 'new'
      ? { agent: route.params.id }
      : route.path.startsWith('/projects/') && projectOpen(String(route.params.id)) ? { project: route.params.id } : undefined
    void openNewConversation('', true, document.activeElement as HTMLElement | null, query)
  }
  else if (letter === 'r') {
    // An open question has the composer's place.
    const question = document.querySelector('.question-card')
    const field = question
      ? question.querySelector<HTMLElement>('input:checked') ?? question.querySelector<HTMLElement>('input, textarea')
      : document.querySelector<HTMLElement>('.chat-composer textarea')
    if (field) {
      event.preventDefault()
      field.focus()
    }
  }
}

function openShortcuts() {
  paletteOpen.value = false
  shortcutsOpen.value = true
}

const snoozeTrigger = ref<SnoozeTrigger | ''>('')
const snoozeNow = ref(Date.now())
const lastSnoozeKey = ref<string | null>(null)
const snoozeDeadline = computed(() => scheduledTimestamp(filSnoozeDate.value, Intl.DateTimeFormat().resolvedOptions().timeZone))
watch(filSnoozing, (item) => {
  if (!item)
    return
  snoozeTrigger.value = ''
  lastSnoozeKey.value = item.key
  snoozeNow.value = Date.now()
  const timer = window.setInterval(() => {
    snoozeNow.value = Date.now()
  }, 30_000)
  onWatcherCleanup(() => window.clearInterval(timer))
})

function snoozeReturnFocus() {
  const key = lastSnoozeKey.value
  const visibleFil = [...document.querySelectorAll<HTMLElement>('.fil')]
    .find(el => el.getClientRects().length > 0)
  if (!visibleFil)
    return undefined
  if (key) {
    const row = visibleFil.querySelector<HTMLElement>(`[data-fil-key="${CSS.escape(key)}"]`)
    const more = row?.querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')
    if (more?.getClientRects().length) {
      more.scrollIntoView({ block: 'nearest' })
      return more
    }
  }

  const toggle = visibleFil.querySelector<HTMLButtonElement>('[data-fil-section] button[aria-expanded]:not(:disabled)')
  if (toggle?.getClientRects().length)
    return toggle
  return visibleFil.querySelector<HTMLButtonElement>('button[aria-label="Filter the Fil"]') ?? undefined
}

function submitSnooze() {
  const item = filSnoozing.value
  const deadline = snoozeDeadline.value
  if (!item || deadline === null || deadline <= Date.now())
    return
  filSnoozing.value = null
  filSnoozeDate.value = ''
  void snoozeConversation(item.chatId, item.snoozeAt ?? item.at, deadline, snoozeTrigger.value || undefined)
}
</script>

<template>
  <div v-if="!state.ready" class="loading-screen min-h-dvh grid place-items-center text-muted">
    Loading…
  </div>
  <div v-else class="shell relative flex min-h-0 overflow-hidden bg-table phone:bg-canvas" :class="state.installationId ? 'flex-1' : 'h-dvh'">
    <a
      href="#main-content"
      class="absolute top-3 left-3 z-50 rounded-lg bg-ink px-4 py-2 font-semibold text-canvas focus-visible:inset-ring-2 focus-visible:inset-ring-canvas [&:not(:focus)]:sr-only"
      @click.prevent="focusMain"
    >
      Skip to main content
    </a>
    <p
      v-if="state.connectionLost"
      role="status"
      aria-live="polite"
      class="pointer-events-none absolute left-1/2 top-2 z-40 m-0 flex -translate-x-1/2 items-center gap-1.5 whitespace-nowrap rounded-full bg-canvas px-3 py-1 text-xs text-muted"
    >
      <Icon :name="LoaderCircle" :size="12" class="animate-spin motion-reduce:animate-none" />
      Connection lost · reconnecting…
    </p>
    <!-- The rail and the list rest on the table; the page beside them is a sheet laid on it. -->
    <aside class="sidebar z-30 flex min-h-0 shrink-0 phone:hidden" aria-label="Sidebar">
      <NavRail
        :disabled="navigationDisabled"
        :badge="badge.count"
        :badge-label="badge.label"
        :urgent="badge.urgent"
        @shortcuts="shortcutsOpen = true"
      />
      <div
        v-show="!listHidden"
        id="workspace-sidebar"
        class="list-column flex min-h-0 w-76 shrink-0 flex-col max-[1400px]:w-68 max-[1000px]:w-59"
        :inert="sidebarCollapsed"
      >
        <template v-if="rulesList">
          <div class="flex min-h-15.5 shrink-0 items-center gap-1 pt-2 pr-3 pl-5.5">
            <p class="mr-auto font-heading text-[21px] font-bold tracking-tight text-ink">
              Rules
            </p>
            <div id="rules-list-actions" class="flex items-center gap-1" />
          </div>
          <div id="rules-list" class="flex min-h-0 flex-1 flex-col" />
        </template>
        <div v-else-if="!settingsMode && !listHidden" data-fil-scroller class="flex min-h-0 flex-1 flex-col short:overflow-y-auto short:[scrollbar-width:thin] short:scroll-pb-2">
          <FilColumn
            v-if="!phone"
            class="min-h-0 flex-1 short:h-auto short:flex-none"
            embedded
            :fil="fil"
            :now="filNow"
            :selected="selectedChatId"
            :return-key="dialogRow"
            :pointer-outside-conversation="pointerOutsideConversation"
          />
        </div>
        <template v-else-if="settingsMode">
          <div class="flex min-h-15.5 shrink-0 items-center gap-1 px-3 pt-2">
            <a
              v-if="backToWorkspaceUrl"
              ref="sidebarBackLink"
              :href="backToWorkspaceUrl"
              class="list-back"
              :class="{ 'pointer-events-none opacity-50': navigationDisabled }"
              data-responsive-nav="back-to-cairn"
              aria-label="Back to Cairn"
              title="Back to Cairn"
              :aria-disabled="navigationDisabled ? 'true' : undefined"
              :tabindex="navigationDisabled ? -1 : undefined"
              @click="followBackToWorkspace"
            >
              <Icon :name="ArrowLeft" :size="18" />
            </a>
            <RouterLink
              v-else
              v-slot="{ navigate }"
              :to="workspacePath"
              custom
            >
              <a
                ref="sidebarBackLink"
                :href="workspaceLink"
                class="list-back"
                :class="{ 'pointer-events-none opacity-50': navigationDisabled }"
                data-responsive-nav="back-to-cairn"
                aria-label="Back to Cairn"
                title="Back to Cairn"
                :aria-disabled="navigationDisabled ? 'true' : undefined"
                :tabindex="navigationDisabled ? -1 : undefined"
                @click="returnToWorkspace($event, navigate)"
              >
                <Icon :name="ArrowLeft" :size="18" />
              </a>
            </RouterLink>
            <p class="font-heading text-[21px] font-bold tracking-tight text-ink">
              {{ { agents: 'Agents', space: 'Space', settings: 'Settings' }[settingsScope] }}
            </p>
            <RouterLink
              v-if="settingsScope === 'agents' && state.installationRole === 'owner'"
              to="/agents/new"
              class="list-back ml-auto"
              :class="{ 'pointer-events-none opacity-50': navigationDisabled }"
              aria-label="Create an agent"
              title="Create an agent"
              :tabindex="navigationDisabled ? -1 : undefined"
            >
              <Icon :name="Plus" :size="19" />
            </RouterLink>
          </div>
          <AgentsColumn
            v-if="settingsScope === 'agents'"
            :fil="fil"
            :disabled="navigationDisabled"
            class="min-h-0 flex-1 overflow-y-auto px-3 pt-1 pb-4 [scrollbar-width:thin]"
          />
          <SettingsNav
            v-else
            :scope="settingsScope"
            :disabled="navigationDisabled"
            :notes="settingsScope === 'space' ? spaceNotes : undefined"
            class="min-h-0 flex-1 overflow-y-auto px-3 pt-1 pb-4 [scrollbar-width:thin]"
          />
        </template>
        <InstallationHeader v-if="installation?.current.value" sidebar class="shrink-0 px-5 pt-1 pb-3.5" />
      </div>
    </aside>
    <main
      id="main-content"
      ref="mainLandmark"
      tabindex="-1"
      class="sheet relative m-2.5 ml-0 flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-[22px] bg-canvas phone:m-0 phone:rounded-none"
      :class="{ 'ml-2.5!': sidebarCollapsed }"
      @touchstart.capture.passive="touchConfigurationScrollport"
      @touchend.capture="finishConfigurationScrollportTouch"
      @touchcancel.capture="finishConfigurationScrollportTouch"
      @pointercancel.capture="handOffConfigurationTouch"
    >
      <div
        ref="mainScroller"
        tabindex="-1"
        class="page flex-1 min-h-0 min-w-0 overflow-auto overscroll-contain [scrollbar-width:thin] [scroll-padding-top:var(--editor-top-clearance,0px)] [scroll-padding-bottom:var(--editor-save-clearance,0px)] [&.page-default]:mx-auto [&.page-default]:w-full [&.page-default]:max-w-340 [&.page-default]:px-9 [&.page-default]:pt-8 [&.page-default]:pb-7 tablet:[&.page-default]:px-6 phone:[&.page-default]:px-3 phone:[&.page-default]:pt-[max(14px,env(safe-area-inset-top))] phone:[&.page-default]:pb-32 [&.page-tasks]:flex [&.page-tasks]:flex-col [&.page-tasks]:overflow-hidden phone:[&.page-tasks]:pb-24 [&.page-fil]:overflow-hidden [&.page-flush]:pb-0!"
        :class="{
          'page-fil': filPage,
          'page-tasks': splitPage,
          'phone:pb-0!': splitPage && reading,
          'flex overflow-hidden': filWorkspace,
          'page-chat': route.path.startsWith('/chats'),
          // Wide windows give the week, a rule and its editor, or the skills, the whole sheet.
          'page-default': !filPage && !route.path.startsWith('/chats') && !(splitPage && !phone),
          'phone:[&.page-default]:[scroll-padding-bottom:max(var(--editor-save-clearance,0px),calc(6.5rem+env(safe-area-inset-bottom)))]': !configurationActions,
          '[&[data-configuration-visible-focus]:focus-within]:[overflow-anchor:none]': configurationActions,
          // These editors own the spacing around their sticky save bar.
          'page-flush': route.path.startsWith('/agents/') || (route.path.startsWith('/mcps/') && route.path !== '/mcps/callback') || route.path.startsWith('/settings/coding-agents/'),
        }"
      >
        <!-- On phones the Fil is the home screen; it keeps its filter, scroll and selection while a conversation opens. -->
        <aside
          v-if="filWorkspace && phone"
          ref="phoneFil"
          class="w-full shrink-0"
          :class="{ hidden: reading }"
          aria-label="Fil"
        >
          <FilColumn
            :fil="fil"
            :now="filNow"
            :selected="selectedChatId"
            :pointer-outside-conversation="pointerOutsideConversation"
            :return-key="returningPhoneRow ?? dialogRow"
            :active="!reading"
          />
        </aside>
        <RouterLink
          v-if="integrationSection"
          v-slot="{ href, navigate }"
          to="/settings"
          custom
        >
          <a
            :href="href"
            class="mb-2 hidden min-h-11 items-center gap-1.5 rounded-lg text-sm text-muted hover:text-ink phone:inline-flex"
            @click="backFromIntegrations($event, navigate)"
          ><Icon :name="ArrowLeft" :size="16" />Back to settings</a>
        </RouterLink>
        <nav v-if="integrationSection" class="integration-tabs -mx-1 mb-6 flex items-center gap-1 overflow-x-auto px-1 pb-1 [scrollbar-width:none] phone:mb-4" aria-label="Connections">
          <RouterLink
            v-for="item in integrations"
            :key="item.to"
            :to="item.to"
            class="press inline-flex shrink-0 items-center whitespace-nowrap rounded-full px-3.5 py-2 text-[13px] phone:min-h-11 font-semibold transition-colors focus-visible:-outline-offset-3"
            :class="item === integrationSection ? 'bg-ink text-canvas focus-visible:outline-filled-tab-focus' : 'text-muted hover:bg-hover hover:text-ink'"
            :aria-current="item === integrationSection ? 'page' : undefined"
          >
            {{ item.label }}
          </RouterLink>
        </nav>
        <!-- Chats and the Fil stay mounted between what they open so switching swaps content in place. -->
        <RouterView v-if="state.installationRole === 'owner' || !ownerPage(route.path)" v-slot="{ Component }">
          <!-- The phone's home is the Fil alone; wide windows keep one composer from home into the conversation. -->
          <component
            :is="Component"
            v-if="!filPage || !phone || composerKept"
            ref="conversationView"
            :key="filWorkspace ? '/chats' : skillsPage ? '/skills' : route.path"
          >
            <template #account>
              <slot name="settings-account" />
            </template>
            <template #installation>
              <slot name="settings-installation" />
            </template>
            <template #account-action>
              <slot name="settings-account-action" />
            </template>
            <template #account-end>
              <slot name="settings-account-end" />
            </template>
            <template v-if="$slots['settings-installation-heading']" #installation-heading>
              <slot name="settings-installation-heading" />
            </template>
            <template #sensitive>
              <slot name="settings-sensitive" />
            </template>
          </component>
        </RouterView>
      </div>
      <div
        v-if="configurationActions"
        id="coding-configuration-actions"
        class="mx-auto w-full max-w-340 shrink-0 px-9 tablet:px-6 phone:px-3"
        @wheel="scrollFromConfigurationWheel"
        @keydown="scrollFromConfigurationKey"
        @touchstart.passive="beginConfigurationSwipe"
        @touchmove="moveConfigurationSwipe"
        @touchend="endConfigurationSwipe"
        @touchcancel="endConfigurationSwipe"
      />
    </main>
    <nav v-if="!reading" class="dock fixed bottom-[max(14px,env(safe-area-inset-bottom))] left-1/2 z-30 hidden -translate-x-1/2 items-center gap-1 rounded-full border border-line bg-surface/90 p-1.5 shadow-lift backdrop-blur-md phone:flex" aria-label="Quick navigation">
      <span v-if="place >= 0" class="dock-pill absolute left-1.5 top-1.5 h-13 w-19 rounded-full bg-hover" :style="{ transform: `translateX(${place * 80}px)` }" />
      <RouterLink
        v-for="(item, index) in places"
        :key="item.to"
        v-slot="{ href, navigate }"
        :to="item.to"
        custom
      >
        <a
          :href="href"
          class="relative grid h-13 w-19 place-items-center rounded-full text-muted"
          :class="{ 'text-ink!': place === index, 'pointer-events-none opacity-50': navigationDisabled }"
          :aria-label="item.label"
          :aria-current="place === index ? 'page' : undefined"
          :aria-disabled="navigationDisabled ? 'true' : undefined"
          :tabindex="navigationDisabled ? -1 : undefined"
          :aria-description="index === 0 && badge.count ? badge.label : undefined"
          :data-responsive-nav="item.to"
          @click="(event) => {
            if (item.to === '/settings') {
              followSettings(event, navigate)
            }
            else if (navigationDisabled) {
              event.preventDefault()
            }
            else if (event.detail === 0 && plainLinkActivation(event)) {
              const target = workspaceNavigationTarget(router.resolve(item.to), true)
              if (typeof target !== 'string') {
                event.preventDefault()
                void router.push(target)
              }
              else {
                navigate(event)
              }
            }
            else {
              navigate(event)
            }
          }"
        >
          <span class="relative flex flex-col items-center gap-0.5">
            <Icon :name="item.icon" :size="20" />
            <span class="text-[10.5px] font-semibold">{{ item.label }}</span>
            <span
              v-if="index === 0 && badge.count"
              class="absolute -right-3 -top-1.5 grid h-4 min-w-4 place-items-center rounded-full px-1 text-[10px] font-bold"
              :class="badge.urgent ? 'bg-danger text-on-danger' : 'bg-accent text-on-brand'"
              aria-hidden="true"
            >{{ badge.count }}</span>
          </span>
        </a>
      </RouterLink>
      <RouterLink v-slot="{ href }" to="/chats" custom>
        <a
          :href="href"
          class="press ml-1 grid size-13 place-items-center rounded-full bg-accent text-surface shadow-[0_8px_20px_-8px_var(--color-accent)] focus-visible:inset-ring-2 focus-visible:inset-ring-surface"
          :class="{ 'pointer-events-none opacity-50': navigationDisabled }"
          aria-label="New conversation"
          data-responsive-nav="/chats"
          :aria-disabled="navigationDisabled ? 'true' : undefined"
          :tabindex="navigationDisabled ? -1 : undefined"
          @click="followNewConversation"
        >
          <Icon :name="Plus" :size="22" />
        </a>
      </RouterLink>
    </nav>
    <Transition name="signal-pop">
      <p v-if="chordUntil" class="fixed bottom-6 left-1/2 z-40 m-0 flex -translate-x-1/2 items-center gap-2 rounded-full bg-bubble px-4 py-2 text-xs font-semibold text-on-bubble shadow-lift" role="status">
        <kbd class="keycap">G</kbd> then <kbd class="keycap">F</kbd> Fil · <kbd class="keycap">A</kbd> Agents · <kbd class="keycap">R</kbd> Rules · <kbd class="keycap">P</kbd> Space · <kbd class="keycap">S</kbd> Settings
      </p>
    </Transition>
  </div>
  <Transition name="toast">
    <div v-if="state.toast" class="toast fixed bottom-[25px] left-[50%] [transform:translateX(-50%)] bg-bubble text-on-bubble rounded-full [box-shadow:var(--shadow-lift)] z-100 flex items-center gap-[9px] text-xs font-medium max-w-[calc(100vw_-_30px)] phone:bottom-[calc(96px_+_env(safe-area-inset-bottom))] px-5 py-[12px]" role="status">
      <Icon :name="Check" :size="17" />{{ state.toast }}
    </div>
  </Transition>
  <CommandPalette
    v-if="paletteOpen"
    ref="palette"
    :unread="unread"
    :agent-id="paletteAgent"
    :sending="route.path === '/' && conversationView?.sendingFirst"
    @close="closePalette"
    @shortcuts="openShortcuts"
    @organize="organize"
    @navigate="navigateWorkspace"
    @create="openNewConversation"
    @create-for-agent="(agent, keyboard, opener) => openNewConversation('', keyboard, opener, { agent })"
  />
  <ConversationOrganizer
    v-if="organizer"
    :key="JSON.stringify(organizer)"
    :initial="organizer"
    :fil="fil"
    @close="organizer = undefined"
    @join="joinConversation"
  />
  <ShortcutSheet v-if="shortcutsOpen" @close="shortcutsOpen = false" />
  <ConnectionSheet v-if="connectionOpen" :return-focus="connectionReturnFocus" @close="closeConnection" />
  <Modal
    v-if="filSnoozing"
    title="Snooze conversation"
    :return-focus="snoozeReturnFocus"
    @close="filSnoozing = null"
  >
    <form class="grid gap-4 p-5" @submit.prevent="submitSnooze">
      <label>Bring back on
        <select v-model="snoozeTrigger">
          <option value="">New activity</option>
          <option value="attention">Next request for attention</option>
          <option v-if="filSnoozing.quotaWait" value="quota">Quota recovery</option>
        </select>
      </label>
      <label>Until<input v-model="filSnoozeDate" type="datetime-local" required></label>
      <small class="text-muted">Returns by this time even if nothing changes, up to 30 days from now.</small>
      <UiButton type="submit" variant="primary" :disabled="snoozeDeadline === null || snoozeDeadline <= snoozeNow">
        Snooze
      </UiButton>
    </form>
  </Modal>
</template>

<style scoped>
.dock-pill { transition: transform 0.36s var(--ease-spring); }
/* Focus mode keeps the rail and lets the sheet take the list's place. */
.sidebar { --list-width: 304px; }
@media (width < 1400px) { .sidebar { --list-width: 272px; } }
@media (width < 1000px) { .sidebar { --list-width: 236px; } }
.list-column[inert] {
  visibility: hidden;
  opacity: 0;
  margin-right: calc(-1 * var(--list-width));
}

.sheet { box-shadow: 0 0 0 1px color-mix(in srgb, var(--color-line) 70%, transparent), var(--shadow-lift); }

@media (width > 640px) and (prefers-reduced-motion: no-preference) {
  .list-column {
    transition: margin-right 220ms var(--ease-signal), opacity 160ms, visibility 220ms;
  }
}

.list-back { display: grid; width: 34px; height: 34px; flex-shrink: 0; place-items: center; border-radius: 11px; color: var(--color-muted); }
.list-back:hover { background: var(--color-table-hover); color: var(--color-ink); }
/* Each place rises in as it opens. */
.page:not(.page-fil):not(.page-chat) > :deep(*) { animation: page-in 0.32s var(--ease-signal) both; }
@keyframes page-in { from { transform: translateY(6px); } }
</style>
