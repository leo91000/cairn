import type { FilItem, FilSectionKey } from './signal'
import { ref } from 'vue'
import { rememberWorkspacePath } from './beacon-location'
import { localDateTime } from './schedule-time'
import { isUnread, tomorrowMorning } from './signal'

export function filRowDescription(rowId: string, item: FilItem, previewId?: string) {
  return [
    isUnread(item) && `${rowId}-unread`,
    `${rowId}-status`,
    item.requester && `${rowId}-requester`,
    item.originRule && `${rowId}-origin`,
    item.wakeAt !== undefined && `${rowId}-wait`,
    previewId,
  ].filter(Boolean).join(' ')
}

export function keepFilFilterOpen(query: string, group: HTMLElement, next: EventTarget | null) {
  return Boolean(query) || (next instanceof Node && group.contains(next))
    || (next instanceof HTMLElement && !!next.closest('[data-command-palette]'))
}

export function canReadOpenConversation(target: HTMLElement, pointerOutsideConversation: boolean) {
  const { body, documentElement } = target.ownerDocument
  if (target === body || target === documentElement)
    return !pointerOutsideConversation

  return Boolean(target.closest('main') && !target.closest('dialog, [role="dialog"]'))
}

export function canNavigateFilRows(fil: HTMLElement, target: HTMLElement, path: string) {
  const { body, documentElement } = fil.ownerDocument
  return fil.contains(target) || (path === '/' && (target === body || target === documentElement))
}

type VerticalBounds = Pick<DOMRect, 'top' | 'bottom'>

function previewSpace(top: number, bottom: number, anchor: 'top' | 'bottom', obstacle?: VerticalBounds) {
  if (!obstacle || obstacle.bottom <= top || obstacle.top >= bottom)
    return { top, bottom }

  const before = Math.max(top, obstacle.top)
  const after = Math.min(bottom, obstacle.bottom)
  if (before - top === bottom - after)
    return anchor === 'top' ? { top, bottom: before } : { top: after, bottom }
  return before - top > bottom - after ? { top, bottom: before } : { top: after, bottom }
}

export function filPreviewPlacement(
  row: VerticalBounds & Pick<DOMRect, 'right'>,
  width: number,
  height: number,
  focused?: VerticalBounds & Pick<DOMRect, 'left' | 'right'>,
) {
  const margin = 8
  const gap = 4
  if (row.bottom <= 0 || row.top >= height)
    return undefined

  const cardWidth = Math.min(320, width - 2 * margin)
  const beside = row.right + 12 + cardWidth <= width - margin
  const left = beside ? row.right + 12 : Math.max(margin, Math.min(row.right, width - margin) - cardWidth)
  const obstacle = focused && focused.left < left + cardWidth && focused.right > left
    ? { top: focused.top - gap, bottom: focused.bottom + gap }
    : undefined
  const above = previewSpace(margin, row.top - gap, 'bottom', obstacle)
  const below = previewSpace(row.bottom + gap, height - margin, 'top', obstacle)
  const aboveHeight = above.bottom - above.top
  const belowHeight = below.bottom - below.top
  const maxHeight = Math.max(aboveHeight, belowHeight)
  if (maxHeight < 120)
    return undefined

  const vertical = aboveHeight > belowHeight ? { bottom: height - above.bottom } : { top: below.top }
  return {
    left,
    width: cardWidth,
    maxHeight,
    ...vertical,
  }
}

export function filPreviewFocusVisible(target: HTMLElement, scroller: HTMLElement) {
  if (scroller.ownerDocument.activeElement !== target)
    return false

  const bounds = target.getBoundingClientRect()
  const top = scroller.getBoundingClientRect().top + scroller.clientTop
  return bounds.top >= top && bounds.bottom <= top + scroller.clientHeight
}

export function filPreviewOwnsFocus(trigger: HTMLElement, target: EventTarget | null) {
  return target instanceof Node && Boolean(trigger.closest('[data-fil-key]')?.contains(target))
}

export function filPreviewContainsPoint(bounds: DOMRect | undefined, x: number, y: number) {
  return !!bounds && x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom
}

export function revealFocusedFilControl(fil: HTMLElement, list: HTMLElement, scroller: HTMLElement, host: HTMLElement | null) {
  const active = fil.ownerDocument.activeElement
  if (!(active instanceof HTMLElement) || !fil.contains(active) || !active.getClientRects().length)
    return

  const viewport = list.contains(active) ? scroller : host
  if (!viewport?.contains(active))
    return

  // An open popover is outside the scrolling layout; reveal its row instead.
  const row = active.closest<HTMLElement>('[data-fil-key]')
  revealFilFocus(row && active.closest('[popover]:popover-open') ? row : active, viewport)
}

export function revealFilFocus(target: HTMLElement, scroller: HTMLElement) {
  const row = target.getBoundingClientRect()
  const { scrollPaddingTop, scrollPaddingBottom } = getComputedStyle(scroller)
  const top = scroller.getBoundingClientRect().top + scroller.clientTop
  const visibleTop = top + (Number.parseFloat(scrollPaddingTop) || 0)
  const visibleBottom = top + scroller.clientHeight - (Number.parseFloat(scrollPaddingBottom) || 0)

  if (row.top < visibleTop || row.bottom > visibleBottom)
    target.scrollIntoView({ block: 'nearest' })
}

const legacyStorageKey = 'cairn.fil.collapsed'
const sectionKeyPrefix = 'cairn.fil.collapsed.'
const sectionKeys: FilSectionKey[] = ['needs', 'unread', 'running', 'waiting', 'recent']
const sectionKeySet = new Set<unknown>(sectionKeys)
const defaultCollapsed = new Set<FilSectionKey>(['recent'])

function legacyCollapsed(): Set<FilSectionKey> | null {
  try {
    const raw = localStorage.getItem(legacyStorageKey)
    if (raw === null)
      return null
    const value = JSON.parse(raw)
    return Array.isArray(value)
      ? new Set(value.filter((item): item is FilSectionKey => sectionKeySet.has(item)))
      : null
  }
  catch {
    return null
  }
}

function migrateLegacyIfNeeded() {
  const legacy = legacyCollapsed()
  if (!legacy)
    return
  try {
    for (const key of sectionKeys) {
      if (localStorage.getItem(`${sectionKeyPrefix}${key}`) === null)
        localStorage.setItem(`${sectionKeyPrefix}${key}`, legacy.has(key) ? '1' : '0')
    }

    localStorage.removeItem(legacyStorageKey)
  }
  catch {}
}

function readSectionCollapsed(key: FilSectionKey, fallback: Set<FilSectionKey>): boolean {
  try {
    const value = localStorage.getItem(`${sectionKeyPrefix}${key}`)
    if (value === '1')
      return true
    if (value === '0')
      return false
  }
  catch {}

  return fallback.has(key)
}

const unsavedOverrides = new Map<FilSectionKey, boolean>()

function stored(): FilSectionKey[] {
  migrateLegacyIfNeeded()
  const fallback = legacyCollapsed() ?? defaultCollapsed
  return sectionKeys.filter(key => unsavedOverrides.get(key) ?? readSectionCollapsed(key, fallback))
}

/** The Fil sections folded on this device; Recent starts folded so what needs action stays in view. */
export const collapsedFilSections = ref<FilSectionKey[]>(stored())

if (typeof window !== 'undefined') {
  window.addEventListener('storage', (event) => {
    if (event.key === null) {
      unsavedOverrides.clear()
      collapsedFilSections.value = stored()
    }
    else if (event.key === legacyStorageKey) {
      collapsedFilSections.value = stored()
    }
    else if (event.key.startsWith(sectionKeyPrefix)) {
      const section = event.key.slice(sectionKeyPrefix.length) as FilSectionKey
      if (sectionKeySet.has(section))
        unsavedOverrides.delete(section)
      collapsedFilSections.value = stored()
    }
  })
}

export interface FilFilterSelection {
  start: number
  end: number
  direction: 'forward' | 'backward' | 'none'
}

export interface FilScrollAnchor {
  key: string
  offset: number
}

export type FilFocusedControl
  = | { key: string, control: 'open' | 'read' | 'more' }
    | { section: string, control: 'toggle' | 'read-section' }

/** Shared Fil filter, scroll, row focus and snooze draft state so crossing the 640 px layout switch preserves them. */
export const filFilter = ref('')
export const filSearchOpen = ref(false)
export const filSearchFocused = ref(false)
export const filSearchSelection = ref<FilFilterSelection | null>(null)
export const filScrollTop = ref(0)
export const filScrollAnchor = ref<FilScrollAnchor | null>(null)
export const filFocusedControl = ref<FilFocusedControl | null>(null)
export const filSnoozing = ref<FilItem | null>(null)
export const filSnoozeDate = ref('')

export function openFilSnooze(item: FilItem) {
  filSnoozeDate.value = localDateTime(tomorrowMorning())
  filSnoozing.value = item
}

export function resetFilView() {
  filFilter.value = ''
  filSearchOpen.value = false
  filSearchFocused.value = false
  filSearchSelection.value = null
  filScrollTop.value = 0
  filScrollAnchor.value = null
  filFocusedControl.value = null
  filSnoozing.value = null
  filSnoozeDate.value = ''
  rememberWorkspacePath('/')
}

export function setFilSectionCollapsed(key: FilSectionKey, collapse: boolean) {
  migrateLegacyIfNeeded()
  try {
    localStorage.setItem(`${sectionKeyPrefix}${key}`, collapse ? '1' : '0')
    unsavedOverrides.delete(key)
  }
  catch {
    unsavedOverrides.set(key, collapse)
  }

  collapsedFilSections.value = stored()
}

export function toggleFilSection(key: FilSectionKey) {
  setFilSectionCollapsed(key, !collapsedFilSections.value.includes(key))
}
