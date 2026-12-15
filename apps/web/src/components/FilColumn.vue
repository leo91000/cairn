<script setup lang="ts">
import type { ReadAheadRow } from '../fil-read-ahead'
import type { Fil, FilItem } from '../signal'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
  watch,
} from 'vue'
import { useRouter } from 'vue-router'
import { waitLeft } from '../chat-wait'
import { restoreConversation } from '../dismissals'
import { filReadAhead } from '../fil-read-ahead'
import {
  canReadOpenConversation,
  captureFilScrollAnchor,
  captureFilScrollOffset,
  collapsedFilSections,
  filFilter,
  filFocusedControl,
  filPreviewContainsPoint,
  filPreviewCoversFocus,
  filPreviewFocusBounds,
  filPreviewOwnsFocus,
  filPreviewPlacement,
  filRowDescription,
  filRowShortcut,
  filScrollAnchor,
  filScrollOffset,
  filSearchFocused,
  filSearchOpen,
  filSearchSelection,
  keepFilFilterOpen,
  keepFilPreviewOnScroll,
  openFilSnooze,
  restoredFilScrollTop,
  revealFocusedFilControl,
  setFilSectionCollapsed,
  toggleFilSection,
  visibleFilMenuControl,
} from '../fil-view'
import { useFilWindow } from '../fil-window'
import {
  Check,
  CheckCheck,
  ChevronDown,
  ChevronRight,
  Circle,
  CircleAlert,
  CirclePause,
  CircleX,
  Clock,
  CornerDownRight,
  ListFilter,
  MoreHorizontal,
  Search,
  X,
} from '../icons'
import { focusIsClipped, focusIsUnclaimed } from '../navigation-focus'
import { markRead } from '../reads'
import { typingTarget } from '../shortcuts'
import {
  filReadShortcutItem,
  filSections,
  filThread,
  filViews,
  isUnread,
  shortAge,
} from '../signal'
import { readAhead, warmHistory } from '../use-live-run'
import { workspaceActionsKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import HarnessMark from './HarnessMark.vue'
import Icon from './Icon.vue'
import InstallationHeader from './InstallationHeader.vue'
import MenuButton from './MenuButton.vue'

// `embedded` places the Fil in the workspace sidebar, below the navigation; on phones it is
// the whole home screen with the installation above it.
const props = withDefaults(defineProps<{
  fil: Fil
  now: number
  selected?: string | null
  returnKey?: string
  embedded?: boolean
  active?: boolean
  pointerOutsideConversation: boolean
}>(), { selected: null, embedded: false, active: true })
const router = useRouter()
const workspaceActions = inject(workspaceActionsKey)
const filter = filFilter
const filterToggle = ref<HTMLButtonElement>()
const filterInput = ref<HTMLInputElement>()
const markAllButton = ref<HTMLButtonElement>()
const atWorkButton = ref<HTMLButtonElement>()
const listScroller = ref<HTMLElement>()
const filRoot = ref<HTMLElement>()
const filId = useId()
const cursor = ref<string | null>(null)
const views = computed(() => filViews(props.fil))
const query = computed(() => filter.value.trim().toLowerCase())
const opened = (item: FilItem) => item.chatId === props.selected
const current = (item: FilItem) => opened(item) || cursor.value === item.key
// One list in sections. A folded section keeps the open conversation in view, and a filter
// shows its matches in every section.
const sections = computed(() => filSections(props.fil).map((section) => {
  const items = query.value
    ? section.items.filter(item => [item.title, item.subtitle, item.agent, item.project ?? ''].some(value => value.toLowerCase().includes(query.value)))
    : section.items
  const collapsed = !query.value && collapsedFilSections.value.includes(section.key)
  const rows = filThread(collapsed ? items.filter(opened) : items)
  return {
    ...section,
    items,
    count: items.length,
    collapsed,
    rows,
  }
}).filter(section => !query.value || section.rows.length))
const flat = computed(() => sections.value.flatMap(section => section.rows.map(row => row.item)))

// Previewing a result leaves its read mark untouched.
const peeked = ref<{ item: FilItem, placement: NonNullable<ReturnType<typeof filPreviewPlacement>> } | null>(null)
const peekCard = ref<HTMLElement>()
let peekTarget: HTMLElement | undefined
const anchorKey = computed(() => filScrollAnchor.value?.key)
const { rendered, viewport, measure: vMeasure } = useFilWindow(sections, filId, () => {
  const focus = filFocusedControl.value
  return [cursor.value, props.returnKey, props.selected && `chat:${props.selected}`, focus && 'key' in focus ? focus.key : null, anchorKey.value]
})

let peekTimer: ReturnType<typeof setTimeout> | undefined
let hidePeekTimer: ReturnType<typeof setTimeout> | undefined
let peekPointer: { x: number, y: number } | undefined
const hoverable = typeof matchMedia === 'function' && matchMedia('(hover: hover)').matches
onBeforeUnmount(unpeek)

function positionPreview(item: FilItem) {
  const target = peekTarget
  const row = target?.closest('[data-fil-key]')
  const focusedBounds = target && filPreviewFocusBounds(target, innerWidth, innerHeight)
  const placement = row && filPreviewPlacement(row.getBoundingClientRect(), innerWidth, innerHeight, focusedBounds)
  if (placement)
    peeked.value = { item, placement }
  else
    unpeek()
}

function peek(item: FilItem, event: MouseEvent | FocusEvent) {
  const target = event.currentTarget as HTMLElement
  // Keyboard focus owns its preview until it moves or Escape dismisses it.
  if (event instanceof MouseEvent && peekTarget !== target
    && (peekTarget?.matches(':focus') || filPreviewContainsPoint(peekCard.value?.getBoundingClientRect(), event.clientX, event.clientY))) {
    return
  }

  if (event instanceof MouseEvent)
    peekPointer = { x: event.clientX, y: event.clientY }
  if (event.type === 'focus' && peekTarget && !filPreviewOwnsFocus(peekTarget, target))
    unpeek()
  if (!item.preview || !hoverable) {
    if (!peekTarget?.matches(':hover, :focus'))
      unpeek()
    return
  }

  clearTimeout(peekTimer)
  keepPeek()
  if (peekTarget !== target)
    peeked.value = null
  peekTarget = target
  window.addEventListener('scroll', onExternalScroll, { capture: true, passive: true })
  peekTimer = setTimeout(() => {
    peekTimer = undefined
    positionPreview(item)
  }, 350)
}

function unpeek() {
  window.removeEventListener('scroll', onExternalScroll, true)
  clearTimeout(peekTimer)
  clearTimeout(hidePeekTimer)
  peekTimer = undefined
  hidePeekTimer = undefined
  peekTarget = undefined
  peekPointer = undefined
  peeked.value = null
}

function onExternalScroll(event: Event) {
  // The Fil handles its own scroll ownership. A pending card measures focus when it opens.
  if (!props.active || event.target === activeScroller() || !peekTarget || !peeked.value || !peekCard.value)
    return

  if (filPreviewCoversFocus(peekCard.value.getBoundingClientRect(), peekTarget, innerWidth, innerHeight))
    positionPreview(peeked.value.item)
}

function keepPeek() {
  clearTimeout(hidePeekTimer)
  hidePeekTimer = undefined
}

function leavePeek() {
  // Preserve focus/hover ownership and allow the pointer to cross the gap to the card.
  if (peekTarget?.matches(':hover, :focus') || hidePeekTimer !== undefined)
    return
  clearTimeout(peekTimer)
  peekTimer = undefined
  keepPeek()
  hidePeekTimer = setTimeout(unpeek, 150)
}

function movePeekPointer(event: MouseEvent) {
  if (!peekTarget)
    return
  peekPointer = { x: event.clientX, y: event.clientY }
  if (!peeked.value)
    return
  // Keep the text hoverable by position without taking pointer hits from the Fil.
  if (filPreviewContainsPoint(peekCard.value?.getBoundingClientRect(), event.clientX, event.clientY))
    keepPeek()
  else
    leavePeek()
}

function dismissPeekOnFocus(event: FocusEvent) {
  if (peekTarget && !filPreviewOwnsFocus(peekTarget, event.target))
    unpeek()
}

// The agents at work, once each, for the header's stack of avatars.
const working = computed(() => [...new Map(views.value.all
  .filter(item => item.kind === 'running')
  .map(item => [item.agentKey || item.agent, item])).values()])
// The filter opens on demand and stays open while it holds a query.
const searchOpen = filSearchOpen
const searching = computed(() => searchOpen.value || !!filter.value)

let menuReturnTarget: HTMLElement | null | undefined
let menuReturnTimer: ReturnType<typeof setTimeout> | undefined

function visibleControlOrFilter() {
  return visibleFilMenuControl(listScroller.value) ?? (searching.value ? filterInput.value : filterToggle.value)
}

function settleMenuReturnFocus(target: HTMLElement) {
  clearTimeout(menuReturnTimer)
  // The wheel can keep moving the scrollport after the trigger first leaves it.
  menuReturnTimer = setTimeout(() => {
    menuReturnTimer = undefined
    menuReturnTarget = undefined
    if (props.active && document.activeElement === target && focusIsClipped(target)) {
      const visible = visibleFilMenuControl(listScroller.value)
      if (visible) {
        visible.focus({ preventScroll: true })
        menuReturnTarget = visible
        settleMenuReturnFocus(visible)
      }
      else {
        focusFilElement(searching.value ? filterInput.value : filterToggle.value)
      }
    }
  }, 150)
}

function filMenuReturnFocus() {
  menuReturnTarget = visibleControlOrFilter()
  if (menuReturnTarget)
    settleMenuReturnFocus(menuReturnTarget)
  return menuReturnTarget
}

async function openSearch() {
  searchOpen.value = true
  await nextTick()
  filterInput.value?.focus()
}

async function closeSearch(restoreFocus = true) {
  filter.value = ''
  searchOpen.value = false
  filSearchFocused.value = false
  filSearchSelection.value = null
  if (restoreFocus) {
    await nextTick()
    focusFilElement(filterToggle.value)
  }
}

watch(() => props.selected, () => {
  cursor.value = views.value.all.find(opened)?.key ?? null
}, { immediate: true })

function tone(item: FilItem) {
  if (item.kind === 'question')
    return 'text-answer'
  if (item.kind === 'failed' || item.kind === 'reconnect')
    return 'text-danger'
  if (item.kind === 'review')
    return 'text-warning'
  if (['running', 'queued', 'waiting', 'snoozed', 'suspended'].includes(item.kind))
    return 'text-accent'
  return 'text-[light-dark(#5c5968,var(--dark-muted))]'
}

// The corner of the agent's avatar: what the row asks for, while finished work stays quiet.
function mark(item: FilItem) {
  if (item.kind === 'question' || item.kind === 'reconnect')
    return CircleAlert
  if (item.kind === 'failed')
    return CircleX
  if (item.kind === 'review' || item.kind === 'paused')
    return CirclePause
  if (['queued', 'waiting', 'snoozed', 'suspended'].includes(item.kind))
    return Clock
  return Circle
}

function label(item: FilItem) {
  if (item.kind === 'question')
    return 'Answer'
  if (item.kind === 'review')
    return 'Blocked'
  return item.subtitle
}

// Conversations about to open are read ahead: see `filReadAhead`.
const readsAhead = filReadAhead({
  warm: path => void warmHistory(path).catch(() => {}),
  ahead: (path, chatId) => void readAhead(path, chatId).catch(() => {}),
  opened: key => sections.value.some(section => section.items.some(item => item.key === key && opened(item))),
})

function aheadRow(item: FilItem): ReadAheadRow {
  const chat = !!item.chatId && item.to.startsWith('/chats/')
  return chat ? { key: item.key, path: `${decodeURIComponent(item.to)}/stream`, chatId: item.chatId } : { key: item.key }
}

onBeforeUnmount(() => readsAhead.dispose())

function open(item: FilItem, keyboard: boolean) {
  unpeek()
  cursor.value = item.key
  // Only the synced detail acknowledges the work once it has actually been displayed.
  if (!props.embedded && item.to.startsWith('/chats/') && workspaceActions) {
    const section = sections.value.find(section => section.items.some(entry => entry.key === item.key))
    void workspaceActions.openPhoneFilConversation(item.to, { key: item.key, section: section?.key }, keyboard)
  }
  else {
    void router.push(item.to)
  }
}

function read(item: FilItem) {
  if (item.readAt) {
    void markRead([{
      key: item.key,
      at: item.readAt,
      snoozedUntil: item.kind === 'snoozed' ? item.wakeAt : undefined,
    }])
  }
}

async function showSection(key: 'running') {
  if (filter.value)
    void closeSearch(false)
  setFilSectionCollapsed(key, false)
  await nextTick()

  const section = listScroller.value?.querySelector<HTMLElement>(`[data-fil-section="${key}"]`)
  const toggle = section?.querySelector<HTMLButtonElement>('button[aria-expanded]:not(:disabled)')
  if (focusFilElement(toggle))
    return
  section?.scrollIntoView({ block: 'nearest' })
}

function readAll(items = views.value.unread) {
  void markRead(items.filter(item => isUnread(item) && item.readAt).map(item => ({ key: item.key, at: item.readAt! })))
}

async function move(delta: number) {
  const items = flat.value
  if (!items.length)
    return
  const index = items.findIndex(item => item.key === cursor.value)
  const next = items[Math.min(items.length - 1, Math.max(0, index < 0 ? 0 : index + delta))]
  cursor.value = next.key
  await nextTick()
  if (cursor.value !== next.key)
    return
  const row = listScroller.value?.querySelector(`[data-fil-key="${CSS.escape(next.key)}"]`)
  row?.scrollIntoView({ block: 'nearest' })
  row?.querySelector<HTMLButtonElement>('button')?.focus({ preventScroll: true })
}

function readShortcut(event: KeyboardEvent) {
  const target = event.target
  if (!(target instanceof HTMLElement) || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || typingTarget(target) || document.querySelector('dialog[open]'))
    return

  const row = props.active && listScroller.value?.contains(target)
    ? target.closest<HTMLElement>('[data-fil-key]')
    : undefined
  if (!row && !canReadOpenConversation(target, props.pointerOutsideConversation))
    return

  const openMenu = document.querySelector('[popover]:popover-open')
  if (openMenu && !(row?.contains(openMenu) && openMenu.contains(target)))
    return

  const item = filReadShortcutItem(views.value.all, row?.dataset.filKey, props.selected)
  if (item) {
    event.preventDefault()
    read(item)
  }
}

function readShortcutInMenu(event: KeyboardEvent) {
  // MenuButton stops keydown bubbling, so handle its E before it reaches the popup.
  if (event.target instanceof HTMLElement && event.target.closest('[popover]:popover-open'))
    readShortcut(event)
}

function key(event: KeyboardEvent) {
  if (event.key === 'e') {
    readShortcut(event)
    return
  }

  if (!props.active)
    return
  if (!event.defaultPrevented && event.key === 'Escape' && (peeked.value || peekTimer)) {
    event.preventDefault()
    unpeek()
    return
  }

  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || typingTarget(event.target) || document.querySelector('dialog[open], [popover]:popover-open'))
    return
  if (event.key === '/') {
    event.preventDefault()
    void openSearch()
    return
  }

  const target = event.target
  const root = filRoot.value
  if (!root || !(target instanceof HTMLElement))
    return

  const shortcut = filRowShortcut(event.key, root, target, router.currentRoute.value.path)
  if (shortcut === 'j' || shortcut === 'k') {
    event.preventDefault()
    void move(shortcut === 'j' ? 1 : -1)
  }
  else if (shortcut === 'Enter' && cursor.value) {
    const item = flat.value.find(item => item.key === cursor.value)
    if (item) {
      event.preventDefault()
      open(item, true)
    }
  }
}

let hostScroller: HTMLElement | null = null
let shortViewport: MediaQueryList | null = null
let scrollportObserver: ResizeObserver | undefined
let shortViewportFrame = 0

function activeScroller() {
  const list = listScroller.value
  if (!list)
    return null
  const overflow = getComputedStyle(list).overflowY
  if (overflow === 'auto' || overflow === 'scroll')
    return list
  return list.closest<HTMLElement>('[data-fil-scroller]') ?? list
}

let rowMenuScroll: { key: string, scroller: HTMLElement, top: number } | undefined

function rememberRowMenuScroll(key: string) {
  const scroller = activeScroller()
  rowMenuScroll = scroller ? { key, scroller, top: scroller.scrollTop } : undefined
}

function clearRowMenuScroll(key: string) {
  if (rowMenuScroll?.key === key)
    rowMenuScroll = undefined
}

function restoreScroll() {
  if (!props.active)
    return
  const scroller = activeScroller()
  const list = listScroller.value
  if (!scroller || !list)
    return
  if (filScrollAnchor.value) {
    const row = list.querySelector<HTMLElement>(`[data-fil-key="${CSS.escape(filScrollAnchor.value.key)}"]`)
    if (row) {
      const delta = row.getBoundingClientRect().top - scroller.getBoundingClientRect().top
      scroller.scrollTop = Math.max(0, scroller.scrollTop + delta + filScrollAnchor.value.offset)
      return
    }
  }

  const listOffset = scroller !== list ? list.getBoundingClientRect().top - scroller.getBoundingClientRect().top : undefined
  const scrollTop = restoredFilScrollTop(filScrollOffset.value, scroller.scrollTop, listOffset)
  if (scrollTop !== undefined)
    scroller.scrollTop = scrollTop
}

// A row can stay mounted for keyboard focus after the reader scrolls away.
// Reveal it on live updates only when it was visible before the change.
function rowInView(row: HTMLElement, scroller: HTMLElement, height = scroller.clientHeight) {
  const bounds = row.getBoundingClientRect()
  const top = scroller.getBoundingClientRect().top + scroller.clientTop
  return bounds.bottom > top && bounds.top < top + height
}

function revealCurrentFilFocus() {
  const list = listScroller.value
  const fil = filRoot.value
  const scroller = activeScroller()
  if (props.active && fil && list && scroller)
    revealFocusedFilControl(fil, list, scroller, hostScroller)
}

function onShortViewportChange() {
  cancelAnimationFrame(shortViewportFrame)
  shortViewportFrame = requestAnimationFrame(() => {
    restoreScroll()
    revealCurrentFilFocus()
  })
}

function observeFilScrollport() {
  const list = listScroller.value
  if (!list)
    return

  let scroller = activeScroller()
  let height = scroller?.clientHeight ?? 0
  scrollportObserver = new ResizeObserver(() => {
    const currentScroller = activeScroller()
    const currentHeight = currentScroller?.clientHeight ?? 0
    if (currentScroller)
      viewport(currentScroller, list)
    if (currentScroller && currentScroller === scroller && currentHeight > 0 && currentHeight < height) {
      const row = document.activeElement?.closest<HTMLElement>('[data-fil-key]')
      if (!row || rowInView(row, currentScroller, height))
        revealCurrentFilFocus()
    }

    scroller = currentScroller
    height = currentHeight
  })
  scrollportObserver.observe(list)
  if (hostScroller)
    scrollportObserver.observe(hostScroller)
}

async function onScroll(event: Event) {
  if (!props.active)
    return
  const scroller = activeScroller()
  const list = listScroller.value
  if (!scroller || !list || event.currentTarget !== scroller)
    return
  viewport(scroller, list)

  if (menuReturnTarget)
    settleMenuReturnFocus(menuReturnTarget)

  if (peekTarget) {
    if (!keepFilPreviewOnScroll(peekTarget, scroller, peekPointer, peekCard.value?.getBoundingClientRect())) {
      unpeek()
    }
    else {
      keepPeek()
      if (peeked.value)
        positionPreview(peeked.value.item)
    }
  }

  const top = scroller.getBoundingClientRect().top
  const listOffset = scroller !== list ? list.getBoundingClientRect().top - top : undefined
  filScrollOffset.value = captureFilScrollOffset(scroller.scrollTop, listOffset)
  if (listOffset === undefined ? scroller.scrollTop <= 0 : listOffset >= 0) {
    filScrollAnchor.value = null
    return
  }

  // A scrollbar jump can put every previously mounted row outside the window.
  await nextTick()
  if (!props.active || list !== listScroller.value || scroller !== activeScroller())
    return
  const rows = list.querySelectorAll<HTMLElement>('[data-fil-key]')
  for (const row of rows) {
    const anchor = captureFilScrollAnchor(row.dataset.filKey!, top, row.getBoundingClientRect())
    if (anchor) {
      filScrollAnchor.value = anchor
      return
    }
  }

  filScrollAnchor.value = null
}

watch(() => props.active, async (active) => {
  if (!active)
    return
  await nextTick()
  restoreScroll()
})

function focusFilElement(target: HTMLElement | null | undefined, reveal = true) {
  if (!target)
    return false
  target.focus({ preventScroll: true })
  if (reveal)
    target.scrollIntoView({ block: 'nearest' })
  return true
}

// Live updates can move a focused conversation or section action; preserve visible keyboard focus inside the Fil.
watch(sections, async () => {
  const list = listScroller.value
  const fil = filRoot.value
  const active = document.activeElement
  if (!list || !fil || !(active instanceof HTMLElement) || !fil.contains(active))
    return

  const row = active.closest<HTMLElement>('[data-fil-key]')
  const scroller = row && activeScroller()
  const visibleBeforeUpdate = !row || !scroller || rowInView(row, scroller)
  const previousIndex = row ? [...list.querySelectorAll<HTMLElement>('[data-fil-key]')].indexOf(row) : -1
  const sectionEl = active.closest<HTMLElement>('[data-fil-section]')
  const sectionKey = sectionEl?.dataset.filSection
  const previousSectionIndex = sectionEl ? [...list.querySelectorAll<HTMLElement>('[data-fil-section]')].indexOf(sectionEl) : -1
  const control = active.dataset.filControl
    ?? (active.getAttribute('aria-haspopup') === 'menu' || active.closest('[role="menu"]') ? 'more' : undefined)
  const headerAction = active === markAllButton.value || active === atWorkButton.value
  const trackedMenu = rowMenuScroll
  const menuScroll = trackedMenu
    && active.closest('[popover]:popover-open')
    && row?.dataset.filKey === trackedMenu.key
    && activeScroller() === trackedMenu.scroller
    ? trackedMenu
    : undefined
  const menuScrolled = menuScroll && menuScroll.scroller.scrollTop !== menuScroll.top

  await nextTick()
  const current = document.activeElement
  if (menuScrolled) {
    // Keep the new scroll position. The menu handles anchor exit unless regrouping unmounted it.
    if (current !== active && focusIsUnclaimed(document))
      filMenuReturnFocus()?.focus({ preventScroll: true })
    return
  }

  if (current === active) {
    if (menuReturnTarget !== active && visibleBeforeUpdate) {
      revealCurrentFilFocus()
      // The DOM update can move scrollTop through browser scroll anchoring.
      if (menuScroll && rowMenuScroll === menuScroll)
        menuScroll.top = menuScroll.scroller.scrollTop
    }

    return
  }

  if (!focusIsUnclaimed(document))
    return

  if (headerAction) {
    focusFilElement(filterToggle.value)
    return
  }

  if (row) {
    const key = row.dataset.filKey
    if (!key || !control)
      return

    const nextRow = list.querySelector<HTMLElement>(`[data-fil-key="${CSS.escape(key)}"]`)
    if (nextRow) {
      const selector = control === 'more'
        ? 'button[aria-haspopup="menu"]'
        : `button[data-fil-control="${control}"]`
      const target = nextRow.querySelector<HTMLButtonElement>(selector)
        ?? nextRow.querySelector<HTMLButtonElement>('button[data-fil-control="open"]')
      focusFilElement(target, visibleBeforeUpdate)
      return
    }

    const destination = sections.value.find(section => section.items.some(entry => entry.key === key))
    if (destination) {
      const toggle = list.querySelector<HTMLButtonElement>(`[data-fil-section="${destination.key}"] button[aria-expanded]:not(:disabled)`)
      if (focusFilElement(toggle, visibleBeforeUpdate))
        return
    }

    const remaining = [...list.querySelectorAll<HTMLElement>('[data-fil-key]')]
    const fallbackRow = remaining[Math.min(Math.max(0, previousIndex), remaining.length - 1)]
    if (focusFilElement(fallbackRow?.querySelector<HTMLButtonElement>('button[data-fil-control="open"]')))
      return
    const fallbackToggle = list.querySelector<HTMLButtonElement>('[data-fil-section] button[aria-expanded]:not(:disabled)')
    focusFilElement(fallbackToggle ?? (searching.value ? filterInput.value : filterToggle.value))
    return
  }

  if (!sectionKey)
    return
  const sameToggle = list.querySelector<HTMLButtonElement>(`[data-fil-section="${CSS.escape(sectionKey)}"] button[aria-expanded]:not(:disabled)`)
  if (focusFilElement(sameToggle))
    return
  const toggles = [...list.querySelectorAll<HTMLButtonElement>('[data-fil-section] button[aria-expanded]:not(:disabled)')]
  const fallbackToggle = toggles[Math.min(Math.max(0, previousSectionIndex), toggles.length - 1)]
  if (focusFilElement(fallbackToggle))
    return
  const fallbackRow = list.querySelector<HTMLButtonElement>('[data-fil-key] button[data-fil-control="open"]')
  focusFilElement(fallbackRow ?? (searching.value ? filterInput.value : filterToggle.value))
}, { flush: 'pre' })

// A live update can move the trigger without scrolling. Keep the card clear of its new bounds.
watch(sections, () => {
  if ((peekTimer || peeked.value) && !peekTarget?.isConnected) {
    unpeek()
  }
  else if (peeked.value) {
    const item = flat.value.find(item => item.key === peeked.value?.item.key)
    if (item?.preview)
      positionPreview(item)
    else
      unpeek()
  }
}, { flush: 'post' })

let unmounting = false

function captureFilterSelection() {
  const input = filterInput.value
  if (!input || input.selectionStart == null || input.selectionEnd == null)
    return
  filSearchSelection.value = {
    start: input.selectionStart,
    end: input.selectionEnd,
    direction: input.selectionDirection ?? 'none',
  }
}

function onFilterFocus() {
  filSearchFocused.value = true
  captureFilterSelection()
}

function onFilterBlur() {
  if (unmounting || !filterInput.value?.getClientRects().length) {
    captureFilterSelection()
    return
  }

  filSearchFocused.value = false
  filSearchSelection.value = null
}

function onSearchFocusOut(event: FocusEvent) {
  const group = event.currentTarget as HTMLElement
  if (!unmounting && group.getClientRects().length)
    searchOpen.value = keepFilFilterOpen(filter.value, group, event.relatedTarget)
}

function onListFocusIn(event: FocusEvent) {
  const target = event.target
  if (!(target instanceof HTMLElement))
    return
  const row = target.closest<HTMLElement>('[data-fil-key]')
  if (row?.dataset.filKey) {
    const control = target.dataset.filControl === 'open' || target.dataset.filControl === 'read'
      ? target.dataset.filControl
      : target.getAttribute('aria-haspopup') === 'menu' || target.closest('[role="menu"]')
        ? 'more'
        : undefined
    filFocusedControl.value = control ? { key: row.dataset.filKey, control } : null
    return
  }

  const section = target.closest<HTMLElement>('[data-fil-section]')
  const sectionControl = target.dataset.filSectionControl
  if (section?.dataset.filSection && (sectionControl === 'toggle' || sectionControl === 'read-section')) {
    filFocusedControl.value = { section: section.dataset.filSection, control: sectionControl }
    return
  }

  filFocusedControl.value = null
}

function onListFocusOut(event: FocusEvent) {
  if (unmounting || !listScroller.value?.getClientRects().length)
    return
  if (event.relatedTarget instanceof Node && listScroller.value.contains(event.relatedTarget))
    return
  filFocusedControl.value = null
}

onMounted(async () => {
  hostScroller = listScroller.value?.closest<HTMLElement>('[data-fil-scroller]') ?? null
  hostScroller?.addEventListener('scroll', onScroll, { passive: true })
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    shortViewport = window.matchMedia('(max-height: 650px)')
    shortViewport.addEventListener('change', onShortViewportChange)
  }

  restoreScroll()
  observeFilScrollport()
  document.addEventListener('keydown', key)
  document.addEventListener('focusin', dismissPeekOnFocus)
  document.addEventListener('mousemove', movePeekPointer)
  window.addEventListener('resize', unpeek)
  if (!props.active) {
    filSearchFocused.value = false
    filSearchSelection.value = null
    filFocusedControl.value = null
    return
  }

  if (filSearchFocused.value && searching.value) {
    await nextTick()
    const input = filterInput.value
    const currentFocus = document.activeElement
    const otherControlFocused = currentFocus instanceof HTMLElement
      && currentFocus !== document.body
      && currentFocus !== document.documentElement
      && currentFocus !== input
    if (otherControlFocused) {
      filSearchFocused.value = false
      filSearchSelection.value = null
    }
    else if (input) {
      const selection = filSearchSelection.value
      const length = filter.value.length
      const start = selection ? Math.min(selection.start, length) : length
      const end = selection ? Math.min(selection.end, length) : length
      input.focus()
      input.setSelectionRange(start, end, selection?.direction ?? 'none')
      captureFilterSelection()
    }

    return
  }

  const savedFocus = filFocusedControl.value
  if (savedFocus) {
    await nextTick()
    const list = listScroller.value
    const currentFocus = document.activeElement
    const otherControlFocused = currentFocus instanceof HTMLElement
      && currentFocus !== document.body
      && currentFocus !== document.documentElement
      && !(list?.contains(currentFocus))
    if (otherControlFocused) {
      filFocusedControl.value = null
      return
    }

    if (list && 'key' in savedFocus) {
      const nextRow = list.querySelector<HTMLElement>(`[data-fil-key="${CSS.escape(savedFocus.key)}"]`)
      const selector = savedFocus.control === 'more'
        ? 'button[aria-haspopup="menu"]'
        : `button[data-fil-control="${savedFocus.control}"]`
      const target = nextRow?.querySelector<HTMLButtonElement>(selector)
        ?? nextRow?.querySelector<HTMLButtonElement>('button[data-fil-control="open"]')
      if (focusFilElement(target))
        return
    }
    else if (list && 'section' in savedFocus) {
      const section = list.querySelector<HTMLElement>(`[data-fil-section="${CSS.escape(savedFocus.section)}"]`)
      const control = section?.querySelector<HTMLButtonElement>(`button[data-fil-section-control="${savedFocus.control}"]:not(:disabled)`)
      const toggle = section?.querySelector<HTMLButtonElement>('button[aria-expanded]:not(:disabled)')
      if (focusFilElement(control ?? toggle))
        return
    }

    filFocusedControl.value = null
  }
})
onBeforeUnmount(() => {
  unmounting = true
  clearTimeout(menuReturnTimer)
  menuReturnTimer = undefined
  menuReturnTarget = undefined
  hostScroller?.removeEventListener('scroll', onScroll)
  hostScroller = null
  shortViewport?.removeEventListener('change', onShortViewportChange)
  shortViewport = null
  cancelAnimationFrame(shortViewportFrame)
  scrollportObserver?.disconnect()
  if (filterInput.value && document.activeElement === filterInput.value)
    captureFilterSelection()
  document.removeEventListener('keydown', key)
  document.removeEventListener('focusin', dismissPeekOnFocus)
  document.removeEventListener('mousemove', movePeekPointer)
  window.removeEventListener('resize', unpeek)
})
</script>

<template>
  <div ref="filRoot" class="fil flex h-full min-h-0 flex-col [--fil-bg:var(--color-inset)] tablet:[--fil-bg:var(--color-canvas)]">
    <header class="shrink-0 pb-1" :class="embedded ? 'px-3 pt-1' : 'px-5 pt-6 phone:px-4 phone:pt-[max(10px,env(safe-area-inset-top))]'">
      <InstallationHeader v-if="!embedded" class="mb-4" />
      <div class="flex items-center gap-2" :class="embedded ? 'h-8 pl-2' : 'h-9'">
        <h2 v-if="embedded" class="text-[11px]! font-bold! uppercase tracking-[0.06em]">
          <RouterLink
            to="/"
            class="text-muted hover:text-ink"
            data-responsive-nav="/"
            :aria-current="$route.path === '/' ? 'page' : undefined"
          >
            Fil
          </RouterLink>
        </h2>
        <h1 v-else class="font-heading text-xl! font-bold! tracking-tight text-ink">
          Fil
        </h1>
        <button
          v-if="working.length"
          ref="atWorkButton"
          type="button"
          class="ml-1 flex items-center gap-1.5 rounded-full bg-soft py-0.5 pl-0.5 pr-2.5 text-[11px] font-medium text-accent transition-colors hover:bg-soft/70"
          data-testid="fil-at-work"
          data-responsive-nav="fil-at-work"
          @click="showSection('running')"
        >
          <span class="flex -space-x-1">
            <span v-for="item in working.slice(0, 3)" :key="item.key" class="rounded-[7px] ring-2 ring-soft">
              <AgentAvatar :name="item.agent" :identity="item.agentKey" :size="18" />
            </span>
          </span>
          {{ working.length }} at work
        </button>
        <div class="ml-auto flex items-center gap-0.5">
          <button
            ref="filterToggle"
            type="button"
            class="grid size-8 place-items-center rounded-lg transition-colors hover:bg-hover hover:text-ink"
            :class="searching ? 'bg-hover text-ink' : 'text-muted'"
            aria-label="Filter the Fil"
            data-responsive-nav="fil-filter"
            title="Filter the Fil (/)"
            :aria-expanded="searching"
            aria-controls="fil-search"
            @mousedown.prevent
            @click="searching ? closeSearch() : openSearch()"
          >
            <Icon :name="Search" :size="16" />
          </button>
          <button
            v-if="views.unread.length"
            ref="markAllButton"
            type="button"
            class="grid size-8 place-items-center rounded-lg text-muted transition-colors hover:bg-hover hover:text-ink"
            aria-label="Mark all as read"
            data-responsive-nav="fil-mark-all"
            title="Mark all as read"
            @click="readAll()"
          >
            <Icon :name="CheckCheck" :size="16" />
          </button>
        </div>
      </div>
      <div
        id="fil-search"
        class="fil-search grid transition-[grid-template-rows,opacity,margin] duration-200 ease-out motion-reduce:transition-none"
        :class="searching ? 'mt-3 grid-rows-[1fr] opacity-100' : 'mt-0 grid-rows-[0fr] opacity-0'"
        :inert="!searching"
        @focusout="onSearchFocusOut"
        @keydown.esc.stop.prevent="closeSearch()"
      >
        <div class="min-h-0 overflow-hidden">
          <label
            class="fil-filter flex h-9 flex-row! items-center gap-2 rounded-full border border-line bg-surface px-3.5 text-muted transition-transform duration-200 ease-out focus-within:border-accent motion-reduce:transition-none"
            :class="searching ? 'translate-y-0 scale-100' : '-translate-y-2 scale-[0.97]'"
          >
            <Icon :name="ListFilter" :size="15" />
            <input
              ref="filterInput"
              v-model="filter"
              class="min-h-0! min-w-0 flex-1 border-0! bg-transparent! p-0! text-[12px] text-ink shadow-none! outline-none"
              placeholder="Title, agent or project"
              aria-label="Filter conversations"
              :data-responsive-nav="searching ? 'fil-filter-input' : undefined"
              @focus="onFilterFocus"
              @blur="onFilterBlur"
              @input="captureFilterSelection"
              @select="captureFilterSelection"
              @keyup="captureFilterSelection"
              @mouseup="captureFilterSelection"
            >
            <button
              type="button"
              class="grid size-6 place-items-center rounded-full hover:bg-hover"
              aria-label="Close the filter"
              data-responsive-nav="fil-close-filter"
              @mousedown.prevent
              @click="closeSearch()"
            ><Icon :name="X" :size="14" /></button>
          </label>
        </div>
      </div>
    </header>
    <div
      ref="listScroller"
      class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-3 pb-10 [scrollbar-width:thin] phone:pb-32 phone:[scroll-padding-bottom:calc(6.5rem+env(safe-area-inset-bottom))]"
      :class="{ 'short:flex-none short:overflow-visible': embedded }"
      role="region"
      aria-label="Conversations"
      @scroll.passive="onScroll"
      @focusin="onListFocusIn"
      @focusout="onListFocusOut"
      @keydown.e.capture="readShortcutInMenu"
    >
      <p v-if="!sections.length" class="px-3 py-10 text-center text-[13px] text-muted">
        {{ filter ? `Nothing matches “${filter}”.` : 'No conversations yet.' }}
      </p>
      <section
        v-for="section in rendered"
        :key="section.key"
        :aria-label="section.label"
        :data-fil-section="section.key"
      >
        <div v-measure :data-fil-heading="section.key" class="flex items-center gap-2 pl-1.5 pr-2 pt-3 pb-1">
          <button
            type="button"
            data-fil-section-control="toggle"
            :data-responsive-nav="`fil-section:${section.key}:toggle`"
            class="flex items-center gap-1.5 rounded-md text-[12px] font-semibold transition-colors disabled:cursor-default"
            :class="section.key === 'needs' ? 'text-danger' : section.key === 'running' ? 'text-accent' : 'text-muted hover:text-ink'"
            :aria-label="`${section.label} ${section.count}`"
            :aria-expanded="!section.collapsed"
            :disabled="!!query"
            @click="toggleFilSection(section.key)"
          >
            <Icon :name="section.collapsed ? ChevronRight : ChevronDown" :size="13" class="text-subtle" />{{ section.label }}<span
              class="min-w-4 rounded-full px-1.5 text-center text-[10.5px] font-bold leading-4 tabular-nums"
              :class="section.key === 'needs' ? 'bg-coral-soft text-danger' : section.key === 'running' ? 'bg-soft text-accent' : 'bg-hover text-[light-dark(#5c5968,var(--dark-muted))]'"
            >{{ section.count }}</span>
          </button>
          <button
            v-if="section.key === 'unread' && !section.collapsed"
            type="button"
            data-fil-section-control="read-section"
            :data-responsive-nav="`fil-section:${section.key}:read`"
            class="ml-auto rounded-md px-1 text-[11px] font-medium text-muted hover:text-ink"
            @click="readAll(section.items)"
          >
            Mark read
          </button>
        </div>
        <template v-for="{ item, nested, rowId, gap } in section.windowRows" :key="item.key">
          <div v-if="gap" aria-hidden="true" :style="{ height: `${gap}px` }" />
          <article
            v-measure
            :data-fil-key="item.key"
            :data-responsive-nav-fallback="`fil-row:${item.key}:more`"
            :data-fil-kind="item.kind"
            :data-unread="isUnread(item) ? '' : undefined"
            :data-fil-nested="nested ? '' : undefined"
            class="group relative flex items-center rounded-lg"
            :class="[current(item) ? 'bg-hover' : 'hover:bg-hover/70', nested && 'ml-[33px] rounded-l-none border-l border-line']"
          >
            <button
              type="button"
              data-fil-control="open"
              :data-responsive-nav="`fil-row:${item.key}:open`"
              class="flex min-w-0 flex-1 items-start gap-2 py-2.5 pr-2 text-left"
              :class="nested ? 'pl-2.5' : 'pl-1.5'"
              :aria-label="`Open “${item.title}”`"
              :aria-current="opened(item) ? 'page' : undefined"
              :aria-describedby="filRowDescription(rowId, item, peeked?.item.key === item.key ? `${filId}-preview` : undefined)"
              @click="open(item, $event.detail === 0)"
              @mouseenter="peek(item, $event)"
              @mouseleave="leavePeek"
              @pointerenter="readsAhead.enter(aheadRow(item))"
              @pointerleave="readsAhead.leave(aheadRow(item))"
              @pointerdown="readsAhead.press(aheadRow(item))"
              @focus="cursor = item.key; peek(item, $event); readsAhead.focus(aheadRow(item))"
              @blur="leavePeek(); readsAhead.blur(aheadRow(item))"
            >
              <span class="mt-[11px] w-1.5 shrink-0"><span
                v-if="isUnread(item)"
                :id="`${rowId}-unread`"
                class="block size-1.5 rounded-full bg-accent"
                role="img"
                aria-label="Unread"
              /></span>
              <span class="relative mt-0.5 shrink-0">
                <AgentAvatar
                  :name="item.agent"
                  :identity="item.agentKey"
                  :size="nested ? 20 : 26"
                  :working="item.kind === 'running'"
                />
                <span
                  v-if="!item.finished && item.kind !== 'running'"
                  class="absolute -right-1.5 -bottom-1 grid size-4 place-items-center rounded-full bg-(--fil-bg)"
                  data-testid="fil-mark"
                ><Icon :name="mark(item)" :size="13" :class="tone(item)" /></span>
              </span>
              <span class="min-w-0 flex-1">
                <span class="flex items-baseline gap-2"><span class="truncate text-[13px] leading-snug" :class="[isUnread(item) ? 'font-semibold text-ink' : 'font-medium', !isUnread(item) && (nested ? 'text-[light-dark(#5c5968,var(--dark-muted))]' : 'text-ink/85')]">{{ item.title }}</span><span class="ml-auto shrink-0 text-[10px] tabular-nums text-[light-dark(#5c5968,var(--dark-muted))] phone:visible! group-hover:invisible group-has-[[aria-expanded=true]]:invisible">{{ shortAge(item.at, now) }}</span></span>
                <span class="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11px] text-[light-dark(#5c5968,var(--dark-muted))]" :class="{ 'sr-only': nested && item.finished }">
                  <span :id="`${rowId}-status`" :class="item.finished ? 'sr-only' : ['truncate font-medium', tone(item)]">{{ label(item) }}</span><span v-if="!item.finished && !nested">·</span><template v-if="!nested"><HarnessMark v-if="item.harness" :provider="item.harness" /><span class="truncate">{{ item.project || item.agent }}</span></template>
                </span>
                <span
                  v-if="item.requester"
                  :id="`${rowId}-requester`"
                  :class="nested ? 'sr-only' : 'mt-0.5 flex items-center gap-1 truncate text-[10px] text-[light-dark(#5c5968,var(--dark-muted))]'"
                  data-testid="fil-requester"
                ><Icon :name="CornerDownRight" :size="10" />Delegated by {{ item.requester.title }}</span>
                <span v-if="item.originRule" :id="`${rowId}-origin`" class="mt-0.5 block truncate text-[10px] text-[light-dark(#5c5968,var(--dark-muted))]">{{ item.originRule.schedule ? 'Schedule' : 'Rule' }} · {{ item.originRule.ruleName }}</span>
                <span v-if="item.wakeAt !== undefined" :id="`${rowId}-wait`" class="mt-0.5 block text-[10px] text-accent">{{ waitLeft({ wakeAt: item.wakeAt, condition: item.condition, resolved: item.resolved }, now) }}</span>
              </span>
            </button>
            <button
              v-if="isUnread(item) && item.readAt"
              type="button"
              data-fil-control="read"
              :data-responsive-nav="`fil-row:${item.key}:read`"
              :aria-label="`Mark “${item.title}” as read`"
              title="Mark as read"
              class="absolute right-9 top-1.5 grid size-7 shrink-0 place-items-center rounded-md bg-hover text-muted opacity-0 group-hover:opacity-100 focus:opacity-100 hover:text-ink phone:static phone:bg-transparent phone:opacity-100"
              @click="read(item)"
            >
              <Icon :name="Check" :size="15" />
            </button>
            <MenuButton
              :label="`More actions for “${item.title}”`"
              :responsive-nav="`fil-row:${item.key}:more`"
              :clipped-trigger-focus="filMenuReturnFocus"
              trigger-class="absolute right-1 top-1.5 grid size-7 shrink-0 place-items-center rounded-md bg-hover text-muted opacity-0 group-hover:opacity-100 focus:opacity-100 hover:text-ink aria-expanded:opacity-100 phone:static phone:mr-1 phone:bg-transparent phone:opacity-100"
              :width="210"
              @open="rememberRowMenuScroll(item.key)"
              @close="clearRowMenuScroll(item.key)"
            >
              <template #trigger>
                <Icon :name="MoreHorizontal" :size="15" />
              </template>
              <template #default="{ select }">
                <button
                  v-if="(isUnread(item) || item.kind === 'snoozed') && item.readAt"
                  type="button"
                  role="menuitem"
                  tabindex="-1"
                  class="menu-item"
                  @click="select(() => read(item))"
                >
                  <Icon :name="Check" :size="16" />Mark as read
                </button>
                <button
                  v-if="item.kind === 'snoozed'"
                  type="button"
                  role="menuitem"
                  tabindex="-1"
                  class="menu-item"
                  @click="select(() => restoreConversation(item.chatId))"
                >
                  <Icon :name="Clock" :size="16" />Restore
                </button>
                <button
                  v-else
                  type="button"
                  role="menuitem"
                  tabindex="-1"
                  class="menu-item"
                  @click="select(() => openFilSnooze(item))"
                >
                  <Icon :name="Clock" :size="16" />Snooze until…
                </button>
              </template>
            </MenuButton>
          </article>
        </template>
        <div v-if="section.tail" aria-hidden="true" :style="{ height: `${section.tail}px` }" />
      </section>
    </div>
    <Teleport to="body">
      <Transition
        enter-active-class="transition duration-150 ease-out motion-reduce:transition-none"
        enter-from-class="opacity-0 -translate-x-1"
        leave-active-class="pointer-events-none transition duration-100 ease-in motion-reduce:transition-none"
        leave-to-class="opacity-0"
      >
        <div
          v-if="peeked"
          ref="peekCard"
          role="tooltip"
          class="pointer-events-none fixed z-40 overflow-hidden rounded-xl border border-line bg-raised p-3.5 shadow-[0_12px_32px_#0000002e]"
          :style="{
            left: `${peeked.placement.left}px`,
            width: `${peeked.placement.width}px`,
            maxHeight: `${peeked.placement.maxHeight}px`,
            top: peeked.placement.top === undefined ? undefined : `${peeked.placement.top}px`,
            bottom: peeked.placement.bottom === undefined ? undefined : `${peeked.placement.bottom}px`,
          }"
        >
          <div class="flex items-center gap-2">
            <AgentAvatar :name="peeked.item.agent" :identity="peeked.item.agentKey" :size="20" />
            <span class="truncate text-[12px] font-medium text-muted">{{ [peeked.item.agent, peeked.item.project].filter(Boolean).join(' · ') }}</span>
            <span class="ml-auto shrink-0 text-[10px] text-subtle tabular-nums">{{ shortAge(peeked.item.at, now) }}</span>
          </div>
          <p class="mt-2 line-clamp-2 text-[13px] font-semibold text-ink">
            {{ peeked.item.title }}
          </p>
          <p :id="`${filId}-preview`" class="mt-1.5 line-clamp-6 text-[12.5px] leading-relaxed whitespace-pre-line text-muted">
            {{ peeked.item.preview }}
          </p>
          <p class="mt-2.5 text-[10.5px] text-subtle">
            Open it to read it all. It stays unread until then.
          </p>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>
