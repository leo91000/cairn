<script setup lang="ts">
import type { LocationQueryRaw } from 'vue-router'
import type { IconName } from './icons'
import type Chats from './views/Chats.vue'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  provide,
  ref,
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
  ownerPage,
  refresh,
  refreshUsableAgents,
  signOut,
  state,
} from './api'
import { useChatList } from './chat-list'
import CommandPalette from './components/CommandPalette.vue'
import FilColumn from './components/FilColumn.vue'
import Icon from './components/Icon.vue'
import NewConversationLink from './components/NewConversationLink.vue'
import ShortcutSheet from './components/ShortcutSheet.vue'
import ThemeControl from './components/ThemeControl.vue'
import {
  Check,
  Inbox,
  Keyboard,
  Layers,
  LoaderCircle,
  LogOut,
  Plus,
  Search,
  Zap,
} from './icons'
import { localReads } from './reads'
import { modifier, typingTarget } from './shortcuts'
import { filOf, filViews } from './signal'
import { newComposerHash, workspaceActionsKey } from './workspace-actions'

const emit = defineEmits<{ newComposer: [] }>()

useAgentPortraits()
const router = useRouter()
const route = useRoute()
const paletteOpen = ref(false)
const shortcutsOpen = ref(false)
const filColumn = ref<InstanceType<typeof FilColumn>>()
const conversationView = ref<InstanceType<typeof Chats>>()
provide(workspaceActionsKey, {
  search: () => { paletteOpen.value = true },
  followNewConversation,
})

function closeNewComposerDialogs() {
  emit('newComposer')
  shortcutsOpen.value = false
  filColumn.value?.closeSnooze()
}

function newConversation(text?: string) {
  if (route.path.startsWith('/chats') && conversationView.value?.newConversation) {
    closeNewComposerDialogs()
    conversationView.value.newConversation(text)
    return
  }

  void openNewComposer(text ? { draft: text } : undefined)
}

async function openNewComposer(query?: LocationQueryRaw) {
  if (!conversationView.value?.focusNewComposer) {
    // The destination may be replayed after a discard confirmation or opened on another origin.
    await router.push({ path: '/chats', query, hash: newComposerHash })
    return
  }

  const failure = await router.push({ path: '/chats', query })
  const duplicate = isNavigationFailure(failure, NavigationFailureType.duplicated)
  if (!failure || duplicate) {
    closeNewComposerDialogs()
    await nextTick()
    await conversationView.value?.focusNewComposer?.(duplicate && !!(query?.agent || query?.project))
  }
}

watch([() => route.hash, conversationView], async ([hash, view]) => {
  if (hash !== newComposerHash || route.params.id || !view?.focusNewComposer)
    return

  const destination = { path: route.path, query: route.query }
  closeNewComposerDialogs()
  const failure = await router.replace(destination)
  if (!failure && route.fullPath === router.resolve(destination).fullPath)
    await view.focusNewComposer()
}, { flush: 'post' })

function followNewConversation(event: MouseEvent, query?: LocationQueryRaw) {
  if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
    return
  event.preventDefault()
  if (query)
    void openNewComposer(query)
  else
    newConversation()
}

async function openTrash() {
  if (!route.path.startsWith('/chats'))
    await router.push('/chats')
  await nextTick()
  conversationView.value?.openTrash?.()
}

// The three places of « Signal »: the Fil (home and conversations), Rules and the Atelier.
const atelierPaths = ['/atelier', '/agents', '/projects', '/skills', '/mcps', '/connections', '/plugins', '/nodes', '/settings', '/runs']
const atelierSections = computed(() => [
  { to: '/agents', label: 'Agents' },
  { to: '/projects', label: 'Projects' },
  { to: '/skills', label: 'Skills' },
  { to: '/mcps', label: 'MCPs' },
  { to: '/connections', label: 'Connections' },
  { to: '/plugins', label: 'Plugins' },
  { to: '/runs', label: 'Runs' },
  { to: '/nodes', label: 'Nodes' },
  { to: '/settings', label: 'Settings' },
].filter(item => state.installationRole === 'owner' || !ownerPage(item.to)))
const atelierSection = computed(() => atelierSections.value.find(item => route.path === item.to || (item.to === '/plugins' && route.path.startsWith('/plugins/')) || (item.to === '/settings' && route.path.startsWith('/settings/'))))
const atelierOverview = computed(() => route.path === '/atelier')
const places: Array<{
  to: string
  label: string
  icon: IconName
  keys: string
}> = [
  {
    to: '/',
    label: 'Fil',
    icon: Inbox,
    keys: 'G F',
  },
  {
    to: '/rules',
    label: 'Rules',
    icon: Zap,
    keys: 'G R',
  },
  {
    to: '/atelier',
    label: 'Atelier',
    icon: Layers,
    keys: 'G A',
  },
]
watch(() => [state.installationRole, route.path], () => {
  if (state.installationRole === 'member' && ownerPage(route.path))
    void router.replace('/atelier')
}, { immediate: true })

const configurationActions = computed(() => route.meta.configurationActions === true)
const webkit = navigator.vendor === 'Apple Computer, Inc.'
const main = ref<HTMLElement>()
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
  const scroller = main.value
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
  const scroller = main.value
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
  const scroller = main.value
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
  const scroller = main.value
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
    if (main.value !== scroller || route.fullPath !== configurationRoute || scroller.scrollTop !== previousTop)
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
const place = computed(() => filPage.value || route.path.startsWith('/chats') ? 0 : route.path.startsWith('/rules') ? 1 : atelierPaths.some(path => route.path.startsWith(path)) ? 2 : -1)
// Reading screens take the whole phone; the dock returns on the three places.
// The agent and MCP pages keep their own save bar at the bottom.
const reading = computed(() => route.path.startsWith('/chats') || route.path.startsWith('/agents/') || route.path.startsWith('/mcps/') || /^\/runs\/./.test(route.path) || route.path === '/authorize' || route.path.startsWith('/settings/') || route.path.startsWith('/rules/'))
const chats = useChatList()
const selectedChatId = computed(() => {
  if (!route.path.startsWith('/chats/'))
    return undefined
  const id = route.params.id as string
  return chats.value.find(chat => chat.id === id || chat.slug === id)?.id ?? id
})
const fil = computed(() => filOf(chats.value, localReads, undefined, state.usableAgents))
const toRead = computed(() => filViews(fil.value).unread.length)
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

onMounted(async () => {
  document.addEventListener('keydown', key)
  document.addEventListener('focusin', recordConfigurationScrollAnchor)
  document.addEventListener('pointerdown', recordConfigurationScrollAnchor, true)
  document.addEventListener('visibilitychange', visible)
  usableTimer = window.setInterval(visible, USABLE_REFRESH_MS)

  try {
    if (state.authenticated)
      await refresh()
  }
  catch (e) {
    state.error = (e as Error).message
    state.ready = true
  }
})
onBeforeUnmount(() => {
  stopConfigurationFlick()
  document.removeEventListener('keydown', key)
  document.removeEventListener('focusin', recordConfigurationScrollAnchor)
  document.removeEventListener('pointerdown', recordConfigurationScrollAnchor, true)
  document.removeEventListener('visibilitychange', visible)
  window.clearInterval(usableTimer)
})

watch(() => route.fullPath, () => {
  configurationScrollAnchor = undefined
  paletteOpen.value = false
})

// Global shortcuts: ⌘K anywhere; single keys only outside fields and dialogs. G starts a chord.
let chord = 0
const chordHint = ref(false)

function key(event: KeyboardEvent) {
  if (!state.authenticated)
    return
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault()
    paletteOpen.value = !paletteOpen.value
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
    const destination = { f: '/', r: '/rules', a: '/atelier' }[letter]
    if (destination) {
      event.preventDefault()
      void router.push(destination)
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
    newConversation()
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
</script>

<template>
  <div v-if="!state.ready" class="loading-screen min-h-dvh grid place-items-center text-muted">
    Loading…
  </div>
  <div v-else class="shell relative flex min-h-0 overflow-hidden" :class="state.installationId ? 'flex-1' : 'h-dvh'">
    <p
      v-if="state.connectionLost"
      role="status"
      aria-live="polite"
      class="pointer-events-none absolute left-1/2 top-2 z-40 m-0 flex -translate-x-1/2 items-center gap-1.5 whitespace-nowrap rounded-full bg-canvas px-3 py-1 text-xs text-muted"
    >
      <Icon :name="LoaderCircle" :size="12" class="animate-spin motion-reduce:animate-none" />
      Connection lost · reconnecting…
    </p>
    <nav class="rail z-30 flex w-19 shrink-0 flex-col items-center gap-1 border-r border-line bg-canvas pb-4 pt-4 phone:hidden" aria-label="Workspace navigation">
      <RouterLink to="/" class="press mb-4 grid size-10 place-items-center rounded-xl" aria-label="Cairn home">
        <img
          src="/brand/cairn-app-dark.svg"
          alt=""
          width="40"
          height="40"
        >
      </RouterLink>
      <div class="relative flex flex-col gap-1">
        <span v-if="place >= 0" class="rail-pill absolute left-0 top-0 h-15 w-15 rounded-2xl bg-surface shadow-arcade" :style="{ transform: `translateY(${place * 64}px)` }" />
        <RouterLink
          v-for="(item, index) in places"
          :key="item.to"
          :to="item.to"
          class="rail-item relative grid h-15 w-15 place-items-center rounded-2xl text-muted transition-colors hover:text-ink"
          :class="{ 'text-ink!': place === index }"
          :aria-current="place === index ? 'page' : undefined"
          :aria-label="item.label"
          :aria-description="index === 0 && filBadge ? filBadgeLabel : undefined"
          :data-tip="item.label"
          :data-kbd="item.keys"
          data-side="right"
        >
          <span class="relative flex flex-col items-center gap-1">
            <Icon :name="item.icon" :size="20" />
            <span class="text-[10.5px] font-semibold">{{ item.label }}</span>
            <span
              v-if="index === 0 && filBadge"
              class="absolute -right-2.5 -top-1.5 grid h-4 min-w-4 place-items-center rounded-full px-1 text-[10px] font-bold"
              :class="needsYou ? 'bg-coral text-white' : 'bg-accent text-surface'"
              aria-hidden="true"
              :title="filBadgeLabel"
            >{{ filBadge }}</span>
          </span>
        </RouterLink>
      </div>
      <NewConversationLink
        class="press mt-4 grid size-12 place-items-center rounded-full bg-accent text-surface shadow-[0_10px_24px_-10px_var(--color-accent)]"
        aria-label="New conversation"
        data-tip="New conversation"
        data-kbd="C"
        data-side="right"
      >
        <Icon :name="Plus" :size="22" />
      </NewConversationLink>
      <div class="mt-auto flex flex-col items-center gap-1">
        <button
          type="button"
          class="grid size-10 place-items-center rounded-xl text-muted hover:bg-hover hover:text-ink"
          aria-label="Search workspace"
          data-tip="Search"
          :data-kbd="`${modifier} K`"
          data-side="right"
          @click="paletteOpen = true"
        >
          <Icon :name="Search" :size="19" />
        </button>
        <button
          type="button"
          class="grid size-10 place-items-center rounded-xl text-muted hover:bg-hover hover:text-ink"
          aria-label="Keyboard shortcuts"
          data-tip="Shortcuts"
          data-kbd="?"
          data-side="right"
          @click="shortcutsOpen = true"
        >
          <Icon :name="Keyboard" :size="19" />
        </button>
        <ThemeControl compact />
        <button
          type="button"
          class="grid size-10 place-items-center rounded-xl text-muted hover:bg-coral-soft hover:text-coral"
          aria-label="Sign out"
          data-tip="Sign out"
          data-side="right"
          :disabled="state.signingOut"
          @click="signOut"
        >
          <Icon :name="LogOut" :size="18" />
        </button>
      </div>
    </nav>
    <!-- Keep the scrollport mounted when entering or leaving a configuration route. -->
    <main
      class="flex min-h-0 min-w-0 flex-1 flex-col"
      @touchstart.capture.passive="touchConfigurationScrollport"
      @touchend.capture="finishConfigurationScrollportTouch"
      @touchcancel.capture="finishConfigurationScrollportTouch"
      @pointercancel.capture="handOffConfigurationTouch"
    >
      <div
        ref="main"
        class="page flex-1 min-h-0 min-w-0 overflow-auto overscroll-contain [scrollbar-width:thin] [&.page-default]:mx-auto [&.page-default]:w-full [&.page-default]:max-w-340 [&.page-default]:px-9 [&.page-default]:pt-8 [&.page-default]:pb-7 tablet:[&.page-default]:px-6 phone:[&.page-default]:px-3 phone:[&.page-default]:pt-[max(14px,env(safe-area-inset-top))] phone:[&.page-default]:pb-32 [&.page-tasks]:flex [&.page-tasks]:flex-col [&.page-tasks]:overflow-hidden phone:[&.page-tasks]:pb-24 [&.page-run]:flex [&.page-run]:flex-col [&.page-run]:overflow-hidden [&.page-fil]:overflow-hidden [&.page-flush]:pb-0!"
        :class="{
          'page-fil': filPage,
          'page-tasks': route.path === '/rules',
          'page-run': /^\/runs\/./.test(route.path),
          'flex overflow-hidden': filWorkspace,
          'page-chat': route.path.startsWith('/chats'),
          'page-default': !filPage && !route.path.startsWith('/chats'),
          // The configuration editor keeps a visible focused control in view during resize.
          '[&[data-configuration-visible-focus]:focus-within]:[overflow-anchor:none]': configurationActions,
          // These editors own the spacing around their sticky save bar.
          'page-flush': route.path.startsWith('/agents/') || (route.path.startsWith('/mcps/') && route.path !== '/mcps/callback') || route.path.startsWith('/settings/coding-agents/'),
        }"
      >
        <!-- Keep the Fil's filter, scroll and selection while its reading pane changes. -->
        <aside
          v-if="filWorkspace"
          class="w-88 shrink-0 border-r border-line bg-inset tablet:w-full tablet:border-0 tablet:bg-transparent"
          :class="{ 'tablet:hidden': reading }"
          aria-label="Fil"
        >
          <FilColumn
            ref="filColumn"
            :chats="chats"
            :selected="selectedChatId"
          />
        </aside>
        <nav v-if="atelierSection || atelierOverview" class="atelier-sections -mx-1 mb-6 flex items-center gap-1 overflow-x-auto px-1 pb-1 [scrollbar-width:none] phone:mb-4" aria-label="Atelier sections">
          <RouterLink
            to="/atelier"
            class="press grid size-9 shrink-0 place-items-center rounded-full transition-colors"
            :class="atelierOverview ? 'bg-ink text-canvas' : 'text-muted hover:bg-hover hover:text-ink'"
            :aria-current="atelierOverview ? 'page' : undefined"
            aria-label="Atelier overview"
          >
            <Icon :name="Layers" :size="17" />
          </RouterLink>
          <RouterLink
            v-for="item in atelierSections"
            :key="item.to"
            :to="item.to"
            class="press shrink-0 whitespace-nowrap rounded-full px-3.5 py-2 text-[13px] font-semibold transition-colors"
            :class="item === atelierSection ? 'bg-ink text-canvas' : 'text-muted hover:bg-hover hover:text-ink'"
            :aria-current="item === atelierSection ? 'page' : undefined"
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
        :to="item.to"
        class="relative grid h-13 w-19 place-items-center rounded-full text-muted"
        :class="{ 'text-ink!': place === index }"
        :aria-label="item.label"
        :aria-current="place === index ? 'page' : undefined"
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
      </RouterLink>
      <NewConversationLink class="press ml-1 grid size-13 place-items-center rounded-full bg-accent text-surface shadow-[0_8px_20px_-8px_var(--color-accent)]" aria-label="New conversation">
        <Icon :name="Plus" :size="22" />
      </NewConversationLink>
    </nav>
    <Transition name="signal-pop">
      <p v-if="chordHint" class="fixed bottom-6 left-1/2 z-40 m-0 flex -translate-x-1/2 items-center gap-2 rounded-full bg-bubble px-4 py-2 text-xs font-semibold text-on-bubble shadow-lift" role="status">
        <kbd class="keycap">G</kbd> then <kbd class="keycap">F</kbd> Fil · <kbd class="keycap">R</kbd> Rules · <kbd class="keycap">A</kbd> Atelier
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
    @close="paletteOpen = false"
    @shortcuts="openShortcuts"
    @create="newConversation"
    @create-for-agent="agent => openNewComposer({ agent })"
    @trash="openTrash"
  />
  <ShortcutSheet v-if="shortcutsOpen" @close="shortcutsOpen = false" />
</template>

<style scoped>
.rail-pill, .dock-pill { transition: transform 0.36s var(--ease-spring); }
/* Each place rises in as it opens. */
.page:not(.page-fil):not(.page-chat) > :deep(*) { animation: page-in 0.32s var(--ease-signal) both; }
@keyframes page-in { from { opacity: 0; transform: translateY(6px); } }
@media (prefers-reduced-motion: reduce) {
  .rail-pill, .dock-pill { transition: none; }
  .page > :deep(*) { animation: none; }
}
</style>
