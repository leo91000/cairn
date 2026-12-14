<script setup lang="ts">
import type { LocationQueryRaw, NavigationFailure } from 'vue-router'
import type { IconName } from './icons'
import type { FilConversationOrigin } from './navigation-focus'
import type Chats from './views/Chats.vue'
import {
  computed,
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
import {
  notify,
  ownerPage,
  refreshUsableAgents,
  signOut,
  state,
  useWorkspaceRefresh,
} from './api'
import {
  clearStoredWorkspacePath,
  consumeWorkspaceReturnPath,
  isWorkspaceKeyboardReturn,
  rememberWorkingDraft,
  rememberWorkspacePath,
  storedWorkspacePath,
  workspaceKeyboardDestination,
  workspaceKeyboardReturnParam,
  workspaceReturnParam,
} from './beacon-location'
import { useChatList } from './chat-list'
import AccountMenu from './components/AccountMenu.vue'
import CommandPalette from './components/CommandPalette.vue'
import ConnectionSheet from './components/ConnectionSheet.vue'
import FilColumn from './components/FilColumn.vue'
import Icon from './components/Icon.vue'
import InstallationHeader from './components/InstallationHeader.vue'
import Modal from './components/Modal.vue'
import SettingsNav from './components/SettingsNav.vue'
import ShortcutSheet from './components/ShortcutSheet.vue'
import UiButton from './components/UiButton.vue'
import { snoozeConversation } from './dismissals'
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
  LogOut,
  Plus,
  Search,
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
import { modifier, typingTarget } from './shortcuts'
import { filOf, filSections, filViews } from './signal'
import { activateNewConversation, newComposerHash, workspaceActionsKey } from './workspace-actions'
import {
  accountDraftReturnParam,
  activeWorkingDraftId,
  activeWorkingDraftScope,
  restoreAccountDrafts,
  validAccountDraftReturn,
} from './workspace-drafts'

const emit = defineEmits<{ newComposer: [] }>()

useAgentPortraits()
const router = useRouter()
const route = useRoute()
const paletteOpen = ref(false)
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
const workspaceSidebar = ref<HTMLElement>()
const pointerOutsideConversation = ref(false)
const connectionOpen = ref(false)
let connectionOpener: HTMLButtonElement | undefined
provide(workspaceActionsKey, {
  search: () => { paletteOpen.value = true },
  connectionOpen,
  openConnection: (opener) => {
    connectionOpener = opener
    connectionOpen.value = true
  },
  followNewConversation,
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

async function newConversation(text: string, keyboard: boolean, query?: LocationQueryRaw) {
  if (!query && route.path.startsWith('/chats') && conversationView.value?.newConversation) {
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
        conversationView.value?.setDraft(text)
    }

    return failure
  }

  const failure = await router.push({ path: '/chats', query })
  const duplicate = isNavigationFailure(failure, NavigationFailureType.duplicated)
  if (!failure || duplicate) {
    closeNewComposerDialogs()
    await nextTick()
    if (text && route.path === '/chats')
      conversationView.value?.setDraft(text)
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

// One sidebar holds the whole navigation: the installation, new work, search, Rules
// and the Fil, with the account at its foot. The Settings mode replaces it with what equips the
// agents and configures Cairn. Phones keep their dock with the Fil, Rules and Settings.
const installation = inject(installationKey, null)
const settingsMode = computed(() => settingsPage(route.path))
const integrations = computed(() => [
  { to: '/connections', label: 'Connections' },
  { to: '/plugins', label: 'Plugins' },
  { to: '/mcps', label: 'MCPs' },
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
  if (hasWorkspaceReturn || phoneSettingsFocusParam in route.query || workspaceKeyboardReturnParam in route.query) {
    const query = { ...route.query }
    delete query[workspaceReturnParam]
    delete query[phoneSettingsFocusParam]
    delete query[workspaceKeyboardReturnParam]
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
const phoneQuery = window.matchMedia('(width <= 640px)')
const phone = ref(phoneQuery.matches)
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
  const target = workspaceNavigationTarget(destination, keyboard)
  if (await handOffNavigation(() => router.push(target), keyboard, opener) && keyboard && route.fullPath === destination.fullPath)
    focusDestination(route.path)
}

async function openNewConversation(text: string, keyboard: boolean, opener: HTMLElement | null, query?: LocationQueryRaw) {
  try {
    if (await handOffNavigation(() => newConversation(text, keyboard, query), keyboard, opener) && keyboard && route.path === '/chats')
      focusDestination(route.path)
  }
  catch (error) {
    notify(error instanceof Error ? error.message : 'Unable to open the conversation. Please try again.')
    if (keyboard)
      restoreUnclaimedFocus(document, opener)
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
  if (keyboard && route.path === path)
    focusDestination(path)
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

async function closeConnection() {
  // Escape can arrive with the sidebar already hidden by CSS and the phone
  // Fil still unmounted. Read the laid-out sidebar and mount the return target
  // before the native dialog closes and restores focus.
  phone.value = workspaceSidebar.value ? !workspaceSidebar.value.getClientRects().length : phoneQuery.matches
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
  const filOwnedFocus = Boolean(source?.closest('.fil'))
  const isPhone = phoneQuery.matches
  phone.value = isPhone
  // The target may be a newly mounted Fil or Settings control.
  await nextTick()
  if (!source || phone.value !== isPhone)
    return

  if (isPhone && filOwnedFocus && route.path.startsWith('/chats')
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

const configurationActions = computed(() => route.meta.configurationActions === true)
const webkit = navigator.vendor === 'Apple Computer, Inc.'
let configurationScrollAnchor: string | undefined
const touchScrollThreshold = 8
let actionTouch: {
  id: number
  x: number
  y: number
  time: number
  velocity: number
  scrolling: boolean
} | undefined
let actionFlickFrame = 0
let stoppingTouch: number | undefined

// Keep scrolling available from the reserved action row as well as the editor.
function scrollFromConfigurationWheel(event: WheelEvent) {
  const scroller = mainScroller.value
  if (!scroller || event.ctrlKey || (!event.deltaX && !event.deltaY))
    return

  const shiftToHorizontal = event.shiftKey && !event.deltaX && !webkit
  const horizontal = shiftToHorizontal ? event.deltaY : event.deltaX
  const vertical = shiftToHorizontal ? 0 : event.deltaY
  const page = event.deltaMode === WheelEvent.DOM_DELTA_PAGE
  const distance = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 40 : 1
  event.preventDefault()
  scroller.scrollBy(
    horizontal * (page ? scroller.clientWidth : distance),
    vertical * (page ? scroller.clientHeight : distance),
  )
}

function scrollFromConfigurationKey(event: KeyboardEvent) {
  const scroller = mainScroller.value
  if (!scroller || event.defaultPrevented || event.isComposing)
    return

  const {
    key,
    altKey,
    ctrlKey,
    metaKey,
    shiftKey,
  } = event
  const arrow = key === 'ArrowUp' || key === 'ArrowDown'
  const space = key === ' ' && !(event.target instanceof HTMLButtonElement)
  const page = key === 'PageUp' || key === 'PageDown' || space
  const boundary = key === 'Home' || key === 'End'
  if (!arrow && !page && !boundary)
    return

  const chromium = navigator.vendor === 'Google Inc.'
  const firefox = navigator.vendor === ''
  const firefoxOnMac = firefox && modifier === '⌘'
  const backwards = key === 'ArrowUp' || key === 'PageUp' || key === 'Home' || (space && shiftKey)
  const shiftPage = shiftKey && !altKey && !ctrlKey && !metaKey && (space || (firefox && page))
  const edge = backwards ? scroller.scrollTop : scroller.scrollHeight
  const viewport = scroller.clientHeight * 0.9
  const line = webkit ? 75 : 40
  let distance = arrow ? line : page ? viewport : edge

  if (altKey || ctrlKey || metaKey || shiftKey) {
    // Keep the focused button's scroll shortcuts when it is outside the scrollport.
    if (webkit && arrow) {
      if (modifier === '⌘' && metaKey)
        distance = edge
      else if (modifier === '⌘' && altKey)
        distance = viewport
    }
    else if ((chromium || firefoxOnMac) && arrow && altKey && !ctrlKey && !metaKey && !shiftKey) {
      distance = viewport
    }
    else if (firefoxOnMac && arrow && metaKey && !altKey && !ctrlKey && !shiftKey) {
      distance = edge
    }
    else if (ctrlKey && !altKey && !metaKey && !shiftKey && ((firefox && !firefoxOnMac && (arrow || boundary)) || (chromium && boundary))) {
      distance = edge
    }
    else if (!shiftPage) {
      return
    }
  }

  event.preventDefault()
  scroller.scrollBy(0, backwards ? -distance : distance)
}

function recordConfigurationScrollAnchor(event: FocusEvent | PointerEvent) {
  const target = event.target
  if (!(target instanceof Element) || (event.type === 'focusin' && target === document.body))
    return

  // Keep the browser's Tab starting point in the detached row when focus falls to body.
  configurationScrollAnchor = configurationActions.value && target.closest('#coding-configuration-actions')
    ? route.fullPath
    : undefined
}

function beginConfigurationSwipe(event: TouchEvent) {
  const touch = event.touches.length === 1 ? event.touches[0] : undefined
  actionTouch = touch
    ? {
        id: touch.identifier,
        x: touch.clientX,
        y: touch.clientY,
        time: event.timeStamp,
        velocity: 0,
        scrolling: false,
      }
    : undefined
}

function moveConfigurationSwipe(event: TouchEvent) {
  const scroller = mainScroller.value
  const touch = event.touches.length === 1 ? event.touches[0] : undefined
  if (!scroller || !actionTouch || !touch || touch.identifier !== actionTouch.id || !event.cancelable)
    return

  const deltaY = actionTouch.y - touch.clientY
  const horizontal = Math.abs(actionTouch.x - touch.clientX)
  const vertical = Math.abs(deltaY)
  if (!actionTouch.scrolling && Math.max(horizontal, vertical) < touchScrollThreshold)
    return

  // Keep the gesture on the detached row while a curved swipe resolves into vertical scrolling.
  event.preventDefault()
  if (!actionTouch.scrolling && horizontal > vertical)
    return

  actionTouch.scrolling = true
  scroller.scrollBy(0, deltaY)
  actionTouch.velocity = deltaY / Math.max(1, event.timeStamp - actionTouch.time)
  actionTouch.y = touch.clientY
  actionTouch.time = event.timeStamp
}

function endConfigurationSwipe(event: TouchEvent) {
  const action = actionTouch
  actionTouch = undefined
  const scroller = mainScroller.value
  if (!scroller || !action?.scrolling || event.type === 'touchcancel' || event.timeStamp - action.time > 100)
    return

  // A fast release continues the flick. A finger that paused leaves the editor in place.
  const distance = Math.min(scroller.clientHeight, Math.abs(action.velocity) * 120)
  if (distance >= 24)
    continueConfigurationFlick(scroller, Math.sign(action.velocity) * distance)
}

function continueConfigurationFlick(scroller: HTMLElement, distance: number) {
  const start = scroller.scrollTop
  const end = Math.max(0, Math.min(scroller.scrollHeight - scroller.clientHeight, start + distance))
  if (start === end)
    return

  const startedAt = performance.now()
  const duration = Math.min(280, Math.max(150, Math.abs(end - start) * 2))
  const configurationRoute = route.fullPath
  let previousTop = start

  function advance(now: number) {
    actionFlickFrame = 0
    if (mainScroller.value !== scroller || route.fullPath !== configurationRoute || scroller.scrollTop !== previousTop)
      return

    const progress = Math.max(0, Math.min(1, (now - startedAt) / duration))
    const eased = 1 - (1 - progress) ** 3
    scroller.scrollTop = start + (end - start) * eased
    previousTop = scroller.scrollTop
    if (progress < 1)
      actionFlickFrame = requestAnimationFrame(advance)
  }

  actionFlickFrame = requestAnimationFrame(advance)
}

function stopConfigurationFlick() {
  if (!actionFlickFrame)
    return false

  cancelAnimationFrame(actionFlickFrame)
  actionFlickFrame = 0
  return true
}

function touchConfigurationScrollport(event: TouchEvent) {
  const wasFlicking = stopConfigurationFlick()
  stoppingTouch = wasFlicking && event.touches.length === 1 ? event.touches[0]?.identifier : undefined
}

function handOffConfigurationTouch(event: PointerEvent) {
  // The browser has taken over a native pan or otherwise cancelled this pointer.
  if (event.pointerType === 'touch' && event.isPrimary)
    stoppingTouch = undefined
}

function finishConfigurationScrollportTouch(event: TouchEvent) {
  const identifier = stoppingTouch
  stoppingTouch = undefined
  if (identifier === undefined || event.type === 'touchcancel' || !event.cancelable)
    return

  // Suppress a stopping tap on release, including drift the browser still considers a tap.
  if (Array.from(event.changedTouches).some(touch => touch.identifier === identifier))
    event.preventDefault()
}

const filPage = computed(() => route.path === '/')
const filWorkspace = computed(() => filPage.value || route.path.startsWith('/chats'))
watch(() => route.path, async () => {
  await nextTick()
  if (!filWorkspace.value)
    mainScroller.value?.scrollTo(0, 0)
}, { flush: 'post' })
const place = computed(() => filWorkspace.value ? 0 : route.path.startsWith('/rules') ? 1 : settingsMode.value ? 2 : -1)
// Reading screens take the whole phone; the dock returns on the three places.
// The agent and MCP pages keep their own save bar at the bottom.
const reading = computed(() => route.path.startsWith('/chats') || route.path.startsWith('/agents/') || route.path.startsWith('/mcps/') || route.path === '/authorize' || route.path.startsWith('/settings/') || route.path.startsWith('/rules/'))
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

const toRead = computed(() => unread.value.length)
const needsYou = computed(() => 0)
// The Fil's badge: coral when something needs the user, the accent when work only waits to be read.
const filBadge = computed(() => needsYou.value || toRead.value)
const filBadgeLabel = computed(() => [needsYou.value ? `${needsYou.value} need you` : '', toRead.value ? `${toRead.value} to read` : ''].filter(Boolean).join(' · '))

// The owner may give or remove access to agents at any time: a member's open tab follows
// within a short delay, and at once when it comes back into view.
const USABLE_REFRESH_MS = 30_000
let usableTimer = 0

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
  document.addEventListener('focusin', recordConfigurationScrollAnchor)
  document.addEventListener('pointerdown', recordConfigurationScrollAnchor, true)
  document.addEventListener('visibilitychange', visible)
  usableTimer = window.setInterval(visible, USABLE_REFRESH_MS)
})
onBeforeUnmount(() => {
  layoutFocus.stop()
  phoneQuery.removeEventListener('change', onPhone)
  document.removeEventListener('keydown', key)
  document.removeEventListener('pointerdown', trackConversationPointer, true)
  stopConfigurationFlick()
  document.removeEventListener('focusin', recordConfigurationScrollAnchor)
  document.removeEventListener('pointerdown', recordConfigurationScrollAnchor, true)
  document.removeEventListener('visibilitychange', visible)
  window.clearInterval(usableTimer)
})

watch(() => route.fullPath, () => {
  configurationScrollAnchor = undefined
  paletteOpen.value = false
})
watch(() => route.path, () => {
  connectionOpen.value = false
})

// Global shortcuts: ⌘K anywhere; single keys only outside fields and dialogs. G starts a chord.
let chord = 0
const chordHint = ref(false)

function key(event: KeyboardEvent) {
  if (!state.authenticated || navigationDisabled.value)
    return
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault()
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

  const dialogOpen = !!document.querySelector('dialog[open]')
  if (event.target === document.body && configurationScrollAnchor === route.fullPath && !dialogOpen)
    scrollFromConfigurationKey(event)

  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || event.isComposing || typingTarget(event.target) || dialogOpen)
    return
  const letter = event.key.toLowerCase()
  if (chord && Date.now() - chord < 1200) {
    chord = 0
    chordHint.value = false
    const destination = workspaceShortcutDestination(letter)
    if (destination) {
      event.preventDefault()
      void navigateWorkspace(destination, true, document.activeElement as HTMLElement | null)
    }

    return
  }

  if (letter === 'g') {
    chord = Date.now()
    chordHint.value = true
    setTimeout(() => chordHint.value = false, 1200)
  }
  else if (event.key === '?') {
    event.preventDefault()
    shortcutsOpen.value = true
  }
  else if (letter === 'c') {
    event.preventDefault()
    void openNewConversation('', true, document.activeElement as HTMLElement | null)
  }
  else if (letter === 'r') {
    const composer = document.querySelector<HTMLTextAreaElement>('.chat-composer textarea')
    if (composer) {
      event.preventDefault()
      composer.focus()
    }
  }
}

function openShortcuts() {
  paletteOpen.value = false
  shortcutsOpen.value = true
}

const snoozeNow = ref(Date.now())
const lastSnoozeKey = ref<string | null>(null)
const snoozeDeadline = computed(() => scheduledTimestamp(filSnoozeDate.value, Intl.DateTimeFormat().resolvedOptions().timeZone))
watch(filSnoozing, (item) => {
  if (!item)
    return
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
  void snoozeConversation(item.chatId, item.snoozeAt ?? item.at, deadline)
}
</script>

<template>
  <div v-if="!state.ready" class="loading-screen min-h-dvh grid place-items-center text-muted">
    Loading…
  </div>
  <div v-else class="shell relative flex min-h-0 overflow-hidden" :class="state.installationId ? 'flex-1' : 'h-dvh'">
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
    <aside ref="workspaceSidebar" class="sidebar z-30 flex w-68 shrink-0 flex-col border-r border-line bg-sidebar phone:hidden" aria-label="Sidebar">
      <template v-if="!settingsMode">
        <div data-fil-scroller class="flex min-h-0 flex-1 flex-col short:overflow-y-auto short:[scrollbar-width:thin] short:scroll-pb-2">
          <div class="shrink-0 px-3.5 pb-2 pt-3.5">
            <InstallationHeader v-if="installation?.current.value" sidebar />
            <RouterLink
              v-else
              to="/"
              class="press grid size-8 place-items-center rounded-[9px]"
              aria-label="Cairn home"
            >
              <img
                src="/brand/cairn-app-dark.svg"
                alt=""
                width="32"
                height="32"
              >
            </RouterLink>
          </div>
          <nav class="flex shrink-0 flex-col gap-px px-2.5" aria-label="Workspace navigation">
            <RouterLink v-slot="{ href }" to="/chats" custom>
              <a
                :href="href"
                data-responsive-nav="/chats"
                class="press mb-2 flex h-9.5 items-center gap-2 rounded-[10px] bg-accent px-3 text-[13.5px] font-semibold text-surface shadow-[0_8px_18px_-10px_var(--color-accent)] focus-visible:inset-ring-2 focus-visible:inset-ring-surface"
                @click="followNewConversation"
              >
                <Icon :name="Plus" :size="17" />New conversation<kbd aria-hidden="true" class="keycap ml-auto border-surface/30! bg-transparent! text-surface/80!">C</kbd>
              </a>
            </RouterLink>
            <button
              type="button"
              class="sidebar-item"
              aria-label="Search workspace"
              data-responsive-nav="workspace-search"
              @click="paletteOpen = true"
            >
              <Icon :name="Search" :size="16" />Search<kbd class="keycap ml-auto">{{ modifier }} K</kbd>
            </button>
            <RouterLink
              v-slot="{ href, navigate }"
              to="/rules"
              custom
            >
              <a
                :href="href"
                class="sidebar-item"
                :class="{ 'sidebar-item-current': route.path.startsWith('/rules') }"
                :aria-current="route.path.startsWith('/rules') ? 'page' : undefined"
                data-responsive-nav="/rules"
                @click="followWorkspacePage($event, navigate, '/rules')"
              ><Icon :name="Zap" :size="16" />Rules</a>
            </RouterLink>
          </nav>
          <div class="mx-3.5 mt-2.5 shrink-0 border-t border-line" />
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
      </template>
      <template v-else>
        <a
          v-if="backToWorkspaceUrl"
          ref="sidebarBackLink"
          :href="backToWorkspaceUrl"
          data-responsive-nav="back-to-cairn"
          class="mx-2.5 mt-3.5 flex h-9 items-center gap-2 rounded-lg px-2 text-[13.5px] font-semibold text-muted hover:bg-hover hover:text-ink"
          :class="{ 'pointer-events-none opacity-50': navigationDisabled }"
          :aria-disabled="navigationDisabled ? 'true' : undefined"
          :tabindex="navigationDisabled ? -1 : undefined"
          @click="followBackToWorkspace"
        >
          <Icon :name="ArrowLeft" :size="16" />Back to Cairn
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
            data-responsive-nav="back-to-cairn"
            class="mx-2.5 mt-3.5 flex h-9 items-center gap-2 rounded-lg px-2 text-[13.5px] font-semibold text-muted hover:bg-hover hover:text-ink"
            :class="{ 'pointer-events-none opacity-50': navigationDisabled }"
            :aria-disabled="navigationDisabled ? 'true' : undefined"
            :tabindex="navigationDisabled ? -1 : undefined"
            @click="returnToWorkspace($event, navigate)"
          >
            <Icon :name="ArrowLeft" :size="16" />Back to Cairn
          </a>
        </RouterLink>
        <p class="px-4.5 pb-3 pt-3 font-heading text-xl font-extrabold tracking-tight text-ink">
          Settings
        </p>
        <SettingsNav :disabled="navigationDisabled" class="min-h-0 flex-1 overflow-y-auto px-2.5 pb-4 [scrollbar-width:thin]" />
      </template>
      <footer class="flex items-center gap-1 border-t border-line px-2.5 py-2">
        <AccountMenu
          v-if="installation?.current.value"
          :email="installation.current.value.email"
          :disabled="installation.current.value.disabled"
          responsive-nav
          labelled
          shortcuts
          @settings="installation.accountSettings"
          @sign-out="installation.signOut()"
          @shortcuts="shortcutsOpen = true"
        />
        <button
          v-else
          type="button"
          class="flex h-9 flex-1 items-center gap-2 rounded-lg px-2 text-[13px] text-muted hover:bg-coral-soft hover:text-coral"
          :disabled="state.signingOut"
          @click="signOut"
        >
          <Icon :name="LogOut" :size="16" />Sign out
        </button>
        <RouterLink v-slot="{ href, navigate }" to="/settings" custom>
          <a
            :href="href"
            class="grid size-9 shrink-0 place-items-center rounded-lg text-muted hover:bg-hover hover:text-ink"
            :class="{ 'bg-hover text-ink!': settingsMode, 'pointer-events-none opacity-50': navigationDisabled }"
            aria-label="Settings"
            :aria-current="settingsMode ? 'page' : undefined"
            :aria-disabled="navigationDisabled ? 'true' : undefined"
            :tabindex="navigationDisabled ? -1 : undefined"
            data-tip="Settings"
            data-kbd="G S"
            data-side="top"
            data-responsive-nav="/settings"
            @click="followSettings($event, navigate)"
          >
            <Icon :name="Settings" :size="18" />
          </a>
        </RouterLink>
      </footer>
    </aside>
    <main
      id="main-content"
      ref="mainLandmark"
      tabindex="-1"
      class="flex min-h-0 min-w-0 flex-1 flex-col"
      @touchstart.capture.passive="touchConfigurationScrollport"
      @touchend.capture="finishConfigurationScrollportTouch"
      @touchcancel.capture="finishConfigurationScrollportTouch"
      @pointercancel.capture="handOffConfigurationTouch"
    >
      <div
        ref="mainScroller"
        tabindex="-1"
        class="page flex-1 min-h-0 min-w-0 overflow-auto overscroll-contain [scrollbar-width:thin] [scroll-padding-bottom:var(--editor-save-clearance,0px)] [&.page-default]:mx-auto [&.page-default]:w-full [&.page-default]:max-w-340 [&.page-default]:px-9 [&.page-default]:pt-8 [&.page-default]:pb-7 tablet:[&.page-default]:px-6 phone:[&.page-default]:px-3 phone:[&.page-default]:pt-[max(14px,env(safe-area-inset-top))] phone:[&.page-default]:pb-32 [&.page-tasks]:flex [&.page-tasks]:flex-col [&.page-tasks]:overflow-hidden phone:[&.page-tasks]:pb-24 [&.page-fil]:overflow-hidden [&.page-flush]:pb-0!"
        :class="{
          'page-fil': filPage,
          'page-tasks': route.path === '/rules',
          'flex overflow-hidden': filWorkspace,
          'page-chat': route.path.startsWith('/chats'),
          'page-default': !filPage && !route.path.startsWith('/chats'),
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
            class="mb-2 inline-flex min-h-11 items-center gap-1.5 rounded-lg text-sm text-muted hover:text-ink"
            @click="backFromIntegrations($event, navigate)"
          ><Icon :name="ArrowLeft" :size="16" />Back to settings</a>
        </RouterLink>
        <nav v-if="integrationSection" class="integration-tabs -mx-1 mb-6 flex items-center gap-1 overflow-x-auto px-1 pb-1 [scrollbar-width:none] phone:mb-4" aria-label="Integrations">
          <RouterLink
            v-for="item in integrations"
            :key="item.to"
            :to="item.to"
            class="press shrink-0 whitespace-nowrap rounded-full px-3.5 py-2 text-[13px] font-semibold transition-colors focus-visible:-outline-offset-3"
            :class="item === integrationSection ? 'bg-ink text-canvas focus-visible:outline-filled-tab-focus' : 'text-muted hover:bg-hover hover:text-ink'"
            :aria-current="item === integrationSection ? 'page' : undefined"
          >
            {{ item.label }}
          </RouterLink>
        </nav>
        <!-- Chats and the Fil stay mounted between what they open so switching swaps content in place. -->
        <RouterView v-if="state.installationRole === 'owner' || !ownerPage(route.path)" v-slot="{ Component }">
          <component :is="Component" ref="conversationView" :key="route.path.startsWith('/chats/') ? '/chats' : filPage ? '/' : route.path">
            <template #account>
              <slot name="settings-account" />
            </template>
            <template #installation>
              <slot name="settings-installation" />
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
          :aria-description="index === 0 && filBadge ? filBadgeLabel : undefined"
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
              v-if="index === 0 && filBadge"
              class="absolute -right-3 -top-1.5 grid h-4 min-w-4 place-items-center rounded-full px-1 text-[10px] font-bold"
              :class="needsYou ? 'bg-coral text-white' : 'bg-accent text-surface'"
              aria-hidden="true"
            >{{ filBadge }}</span>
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
      <p v-if="chordHint" class="fixed bottom-6 left-1/2 z-40 m-0 flex -translate-x-1/2 items-center gap-2 rounded-full bg-bubble px-4 py-2 text-xs font-semibold text-on-bubble shadow-lift" role="status">
        <kbd class="keycap">G</kbd> then <kbd class="keycap">F</kbd> Fil · <kbd class="keycap">R</kbd> Rules · <kbd class="keycap">S</kbd> Settings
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
    :unread="unread"
    @close="closePalette"
    @shortcuts="openShortcuts"
    @navigate="navigateWorkspace"
    @create="openNewConversation"
    @create-for-agent="(agent, keyboard, opener) => openNewConversation('', keyboard, opener, { agent })"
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
      <label>Until<input v-model="filSnoozeDate" type="datetime-local" required></label>
      <UiButton type="submit" variant="primary" :disabled="snoozeDeadline === null || snoozeDeadline <= snoozeNow">
        Snooze
      </UiButton>
    </form>
  </Modal>
</template>

<style scoped>
.dock-pill { transition: transform 0.36s var(--ease-spring); }
.sidebar-item { display: flex; height: 2rem; align-items: center; gap: 0.625rem; border-radius: 0.5rem; padding-inline: 0.5rem; font-size: 13.5px; font-weight: 500; color: var(--color-muted); transition: color 0.15s, background-color 0.15s; }
.sidebar-item:hover { background: var(--color-hover); color: var(--color-ink); }
.sidebar-item-current { background: var(--color-surface); color: var(--color-ink); font-weight: 600; box-shadow: var(--shadow-arcade); }
/* Each place rises in as it opens. */
.page:not(.page-fil):not(.page-chat) > :deep(*) { animation: page-in 0.32s var(--ease-signal) both; }
@keyframes page-in { from { transform: translateY(6px); } }
@media (prefers-reduced-motion: reduce) {
  .dock-pill { transition: none; }
  .page > :deep(*) { animation: none; }
}
</style>
