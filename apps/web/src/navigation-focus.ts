import type { InjectionKey, Ref } from 'vue'
import type { FilSection } from './signal'
import {
  inject,
  nextTick,
  onBeforeUpdate,
  onUpdated,
  provide,
  ref,
  watch,
  watchPostEffect,
} from 'vue'

export const filConversationBack = '[data-responsive-nav="fil-conversation-back"]'
const workspaceSidebar = 'aside[aria-label="Sidebar"]'

export interface FilConversationOrigin {
  key: string
  section?: string
}

export function conversationFilOrigin(chatId: string | undefined, sections: FilSection[], previous?: FilConversationOrigin): FilConversationOrigin | undefined {
  const key = chatId ? `chat:${chatId}` : previous?.key
  if (!key)
    return undefined

  const section = sections.find(section => section.items.some(item => item.key === key))
  return { key, section: section?.key ?? (previous?.key === key ? previous.section : undefined) }
}

export type DialogReturnFocus = HTMLElement | (() => HTMLElement | undefined | false)

export function restoreDialogOpener(previous: HTMLElement | null, returnFocus?: DialogReturnFocus) {
  const target = typeof returnFocus === 'function' ? returnFocus() : returnFocus
  if (target !== false)
    (target ?? previous)?.focus()
}

export function plainLinkActivation(event: MouseEvent) {
  return !event.defaultPrevented && event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey
}

export function focusAndReveal(target: HTMLElement | null | undefined) {
  if (!target?.getClientRects().length || target.matches(':disabled'))
    return false

  target.focus({ preventScroll: true })
  target.scrollIntoView({ block: 'nearest' })
  return true
}

export function revealClippedFocus(target: Element, options?: FocusClipOptions) {
  if (focusIsClipped(target, options))
    target.scrollIntoView({ block: 'nearest' })
}

interface FocusClipOptions {
  /** Also treat a scroll container's scroll padding, which reserves room under a floating bar or dock, as hidden. */
  scrollPadding?: boolean
}

function scrollPaddingOf(style: CSSStyleDeclaration, side: 'Top' | 'Bottom' | 'Left' | 'Right') {
  // Computed lengths are pixels; `auto` and percentages are not used by the app's scrollers.
  const value = style[`scrollPadding${side}`]
  return value.endsWith('px') ? Number.parseFloat(value) : 0
}

export function focusIsClipped(target: Element, { scrollPadding = false }: FocusClipOptions = {}) {
  const { defaultView: view, documentElement } = target.ownerDocument
  if (!view)
    return false

  const bounds = target.getBoundingClientRect()
  let left = 0
  let top = 0
  let right = documentElement.clientWidth
  let bottom = documentElement.clientHeight
  for (let parent = target.parentElement; parent && parent !== documentElement; parent = parent.parentElement) {
    const style = view.getComputedStyle(parent)
    const { overflowX, overflowY } = style
    if (overflowX === 'visible' && overflowY === 'visible')
      continue

    const clip = parent.getBoundingClientRect()
    const padding = (side: 'Top' | 'Bottom' | 'Left' | 'Right') => scrollPadding ? scrollPaddingOf(style, side) : 0
    if (overflowX !== 'visible') {
      left = Math.max(left, clip.left + parent.clientLeft + padding('Left'))
      right = Math.min(right, clip.left + parent.clientLeft + parent.clientWidth - padding('Right'))
    }

    if (overflowY !== 'visible') {
      top = Math.max(top, clip.top + parent.clientTop + padding('Top'))
      bottom = Math.min(bottom, clip.top + parent.clientTop + parent.clientHeight - padding('Bottom'))
    }
  }

  return bounds.left < left || bounds.right > right || bounds.top < top || bounds.bottom > bottom
}

/** Browsers take the keyboard from a disabled control a little later: it no longer holds it. */
export function focusIsUnclaimed(document: Document) {
  const active = document.activeElement
  return !active || active === document.body || active === document.documentElement || active.matches(':disabled')
}

export function restoreUnclaimedFocus(document: Document, target: HTMLElement | null | undefined) {
  return focusIsUnclaimed(document) && focusAndReveal(target)
}

/**
 * After an update: the control that had the focus keeps it when it only moved, and leaves it to `fallback` when it is gone.
 * Neither brings the page back for someone who used the mouse: they may have scrolled elsewhere meanwhile.
 */
export function keepFocusOn(held: Element | null, fallback: HTMLElement | null | undefined) {
  if (!(held instanceof HTMLElement) || !focusIsUnclaimed(held.ownerDocument))
    return

  if (held.isConnected)
    held.focus({ preventScroll: true })

  if (!focusIsUnclaimed(held.ownerDocument) || !fallback?.getClientRects().length || fallback.matches(':disabled'))
    return

  fallback.focus({ preventScroll: true })
  if (fallback.matches(':focus-visible'))
    fallback.scrollIntoView({ block: 'nearest' })
}

/**
 * Controls disabled while a dialog acts lose the keyboard: the one just used gets it back,
 * or `fallback` when it stays disabled or left. With `part`, only for controls inside it:
 * one that loads on its own does not call the keyboard from elsewhere.
 */
export function useBusyFocus(busy: () => boolean, fallback: () => HTMLElement | null | undefined = () => undefined, part?: () => Element | null | undefined) {
  let held: Element | null = null
  // Read before the page updates and drops the focus.
  watch(busy, (acting) => {
    if (acting)
      held = !part || part()?.contains(document.activeElement) ? document.activeElement : null
  })
  watch(busy, (acting) => {
    if (!acting && held !== document.body)
      keepFocusOn(held, fallback())
  }, { flush: 'post' })
}

interface SteadyClaim {
  held: HTMLElement
  next: () => HTMLElement | null | undefined
  depth: number
}

const steadyDepth: InjectionKey<number> = Symbol('steady focus depth')
let steadyClaims: SteadyClaim[] = []

function settleSteadyClaims() {
  const claims = steadyClaims.toSorted((a, b) => b.depth - a.depth)
  steadyClaims = []
  for (const { held, next } of claims)
    keepFocusOn(held, held.isConnected ? null : next())
}

/**
 * What changes elsewhere moves, replaces or removes parts of the page, and the browser drops the focus they held.
 * A part that only moved keeps it. For one that left, `place` tells before the update where the keyboard goes after it,
 * or nothing when it does not know the part. A card and the page around it can update together: the card, which knows
 * the part better, answers first. Dialogs look after their own focus.
 */
export function useSteadyFocus(place: (held: HTMLElement) => (() => HTMLElement | null | undefined) | undefined) {
  const depth = inject(steadyDepth, 0) + 1
  provide(steadyDepth, depth)
  onBeforeUpdate(() => {
    // The page around this part may have moved it already, and the browser dropped its focus.
    const focused = document.activeElement
    const active = !focused || focused === document.body ? steadyClaims[0]?.held : focused
    if (!(active instanceof HTMLElement) || active.closest('dialog'))
      return

    const next = place(active)
    if (!next)
      return

    // An update that never finishes does not leave its claim to a later one.
    if (!steadyClaims.length)
      void nextTick(() => steadyClaims = [])
    steadyClaims.push({ held: active, next, depth })
  })
  onUpdated(settleSteadyClaims)
}

const sectionFocus: InjectionKey<{ before: () => void, after: () => void }> = Symbol('section focus')

/**
 * A section whose controls are disabled while it saves, or leave once used, keeps the keyboard:
 * on the control just used when it comes back, otherwise on the title of the section once it is gone.
 * One that stays there but disabled is for the part that saves: see `useBusyFocus`.
 */
export function useSectionFocus(section: Readonly<Ref<HTMLElement | null | undefined>>, title: () => HTMLElement | null | undefined) {
  let held: HTMLElement | undefined
  let updating = false
  // The section and its rows update one after the other: only the first of them still sees where the keyboard was.
  const before = () => {
    if (updating)
      return

    updating = true
    const active = document.activeElement
    if (active instanceof HTMLElement && section.value?.contains(active) && !active.closest('dialog'))
      held = active
    else if (!focusIsUnclaimed(document) || !held?.matches(':disabled'))
      held = undefined
  }

  const after = () => {
    updating = false
    if (!held || (held.isConnected && held.matches(':disabled')))
      return

    keepFocusOn(held, held.isConnected ? null : title())
    held = undefined
  }

  onBeforeUpdate(before)
  onUpdated(after)
  provide(sectionFocus, { before, after })
}

/** A row draws its own controls, so it updates without its section, which still looks after the keyboard. */
export function useSectionRowFocus() {
  const section = inject(sectionFocus, undefined)
  if (!section)
    return

  onBeforeUpdate(section.before)
  onUpdated(section.after)
}

/** A panel replaced by the confirmation of an identity, and back, leaves the keyboard on the title of what it shows. */
export function useSwappedFocus(swapped: () => unknown, root: Readonly<Ref<HTMLElement | null | undefined>>) {
  watch(swapped, async () => {
    // What was only hidden is shown again after the update.
    await nextTick()
    const shown = [...root.value?.querySelectorAll<HTMLElement>('[data-confirmation-title], [data-section-title]') ?? []]
    if (focusIsUnclaimed(document))
      shown.some(focusAndReveal)
  }, { flush: 'post' })
}

export function focusAfterAsyncAction(document: Document, opener: HTMLElement | null, destination: HTMLElement | undefined) {
  if (document.activeElement === opener || focusIsUnclaimed(document))
    return focusAndReveal(destination) || restoreUnclaimedFocus(document, opener)
  return false
}

export function focusPageHeading(container: HTMLElement | undefined) {
  return focusHeading(container, 'h1')
}

/** A failure message that goes away with the focused control inside it leaves the keyboard on the heading above it. */
export function useRecoveredFocus(message: Readonly<Ref<HTMLElement | null | undefined>>, failed: () => boolean) {
  watch(failed, async (failing) => {
    const shown = message.value
    const document = shown?.ownerDocument
    if (failing || !document || !shown.contains(document.activeElement))
      return

    const area = shown.closest<HTMLElement>('section, main')
    await nextTick()
    if (area && focusIsUnclaimed(document))
      focusHeading(area, 'h1, h2')
  })
}

function focusHeading(container: HTMLElement | undefined, selector: string) {
  const headings = container?.querySelectorAll<HTMLElement>(selector) ?? []
  for (const heading of headings) {
    if (!heading.getClientRects().length)
      continue
    heading.setAttribute('tabindex', '-1')
    return focusAndReveal(heading)
  }

  return false
}

export function focusPhoneFilOrigin(fil: HTMLElement | undefined, origin: FilConversationOrigin) {
  const row = fil?.querySelector<HTMLElement>(`[data-fil-key="${CSS.escape(origin.key)}"] [data-fil-control="open"]`)
  if (focusAndReveal(row))
    return true

  const section = origin.section && fil?.querySelector<HTMLElement>(`[data-fil-section="${CSS.escape(origin.section)}"] [data-fil-section-control="toggle"]`)
  return (section && focusAndReveal(section)) || focusAndReveal(fil?.querySelector<HTMLElement>('[data-responsive-nav="fil-filter"]'))
}

export function focusOpenFilRow(document: Document) {
  return focusAndReveal(document.querySelector<HTMLElement>(`${workspaceSidebar} [data-fil-control="open"][aria-current="page"]`))
}

function focusNewConversation(document: Document) {
  return focusAndReveal(document.querySelector<HTMLElement>(`${workspaceSidebar} [data-responsive-nav="/chats"]`))
}

export function focusWorkspaceReturn(document: Document, main: HTMLElement | undefined, existingConversation: boolean) {
  if (!focusIsUnclaimed(document))
    return

  if (existingConversation && focusAndReveal(main?.querySelector<HTMLElement>(filConversationBack)))
    return
  if (focusOpenFilRow(document))
    return

  focusPageHeading(main) || focusNewConversation(document)
  if (existingConversation)
    return document.activeElement
}

const workspaceShortcuts = new Map([
  ['f', '/'],
  ['a', '/agents'],
  ['r', '/rules'],
  ['p', '/projects'],
  ['s', '/settings'],
])

export function workspaceShortcutDestination(letter: string) {
  return workspaceShortcuts.get(letter)
}

/** A skill is read beside its list: its own title comes before the one of the page. */
export function focusSkillHeading(main: HTMLElement | undefined, path: string) {
  return path.startsWith('/skills/') && focusHeading(main, '[data-testid="skill-reader"] header :is(h1, h2)')
}

export function focusNavigationDestination(main: HTMLElement | undefined, path: string, sidebarBackLink?: HTMLAnchorElement) {
  if (path === '/' && main) {
    const controls = main.ownerDocument.querySelectorAll<HTMLElement>('.fil [data-responsive-nav="fil-filter"]')
    if ([...controls].some(focusAndReveal))
      return
  }

  // The account panel can temporarily disable navigation while loading.
  if (path === '/settings' && sidebarBackLink?.getClientRects().length) {
    sidebarBackLink.focus({ preventScroll: true })
    return
  }

  if (path === '/settings/account' && focusHeading(main, '[data-account-panel] h2'))
    return
  if (path === '/settings/installation' && focusHeading(main, '[data-installation-panel] h2'))
    return
  if (path === '/settings/sensitive' && focusHeading(main, '[data-sensitive-panel] h2'))
    return
  if (focusSkillHeading(main, path))
    return
  if (focusAndReveal(main?.querySelector<HTMLElement>('.integration-tabs [aria-current="page"]')))
    return
  if (path === '/chats' && focusAndReveal(main?.querySelector<HTMLTextAreaElement>('.chat-composer textarea')))
    return
  if (!focusPageHeading(main))
    main?.focus({ preventScroll: true })
}

// Keep the last focused element when layout hides it before the resize callback.
export function trackLayoutFocus(document: Document) {
  let focused = document.activeElement
  let trigger = menuTrigger(focused)
  const rememberFocus = (event: FocusEvent) => {
    focused = event.target as Element
    trigger = menuTrigger(focused)
  }

  const clearFocus = (event: FocusEvent) => {
    if (event.target === focused && focused?.getClientRects().length && (!trigger || trigger.getClientRects().length))
      focused = null
  }

  document.addEventListener('focusin', rememberFocus)
  document.addEventListener('focusout', clearFocus)
  return {
    current: () => focused,
    stop: () => {
      document.removeEventListener('focusin', rememberFocus)
      document.removeEventListener('focusout', clearFocus)
    },
  }
}

export function menuTrigger(source: Element | null) {
  const id = source?.closest('[data-menu-trigger]')?.getAttribute('data-menu-trigger')
  return id ? source?.ownerDocument.getElementById(id) : undefined
}

export function responsiveNavKey(source: Element | null) {
  return source?.getAttribute('data-responsive-nav')
    ?? menuTrigger(source)?.getAttribute('data-responsive-nav')
    ?? source?.closest('[data-responsive-nav-fallback]')?.getAttribute('data-responsive-nav-fallback')
}

export function focusResponsiveControl(document: Document, key: string) {
  const matches = document.querySelectorAll<HTMLElement>(`[data-responsive-nav="${CSS.escape(key)}"]`)
  return Array.from(matches).some(focusAndReveal)
}

export function focusResponsiveNav(document: Document, source: Element, fallback: () => void, key = responsiveNavKey(source)) {
  const trigger = menuTrigger(source)
  if (source.getClientRects().length && (!trigger || trigger.getClientRects().length))
    return

  if (document.activeElement !== source && !focusIsUnclaimed(document))
    return

  if (!key)
    return

  if (key === 'fil-conversation-back' && (focusOpenFilRow(document) || focusNewConversation(document)))
    return

  if (!focusResponsiveControl(document, key))
    fallback()
}

const scrollKeys = new Set(['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp', 'Home', 'End', ' '])
// Fields that take typing or arrow keys themselves.
const editable = 'textarea, select, input:not([type="checkbox"], [type="radio"], [type="button"], [type="submit"], [type="reset"], [type="range"], [type="color"], [type="file"])'
// Arrow keys change these instead of scrolling.
const arrowControlled = 'input[type="range"], input[type="radio"]'
// Space activates these instead of scrolling.
const spaceActivated = 'button, summary, input[type="checkbox"], input[type="radio"], input[type="button"], input[type="submit"], input[type="reset"], [role="button"], [role="switch"], [role="checkbox"], [role="radio"], [role="tab"], [role="menuitem"], [role="option"]'

function isEditable(target: Partial<HTMLElement> | null) {
  return !!(target?.isContentEditable || target?.matches?.(editable))
}

function scrollsPage(event: Event) {
  if (event.type !== 'keydown')
    return true

  const { key } = event as KeyboardEvent
  const target = event.target as Partial<HTMLElement> | null
  if (!scrollKeys.has(key) || isEditable(target))
    return false
  if (key === ' ')
    return !target?.matches?.(spaceActivated)
  return !(key.startsWith('Arrow') && target?.matches?.(arrowControlled))
}

export function useEditorSectionReturn(section: Readonly<Ref<string | undefined>>) {
  const editorRoot = ref<HTMLElement>()
  const sectionList = ref<HTMLElement>()
  const overviewPanel = ref<HTMLElement>()
  const editorHeading = ref<HTMLElement>()
  const sectionHeading = ref<HTMLElement>()
  const sectionPanel = ref<HTMLElement>()
  const compactReturn = ref<HTMLAnchorElement>()

  function sectionControl(list: HTMLElement | undefined, id: string) {
    return list?.querySelector<HTMLElement>(`[data-editor-section="${CSS.escape(id)}"]`)
  }

  watchPostEffect((onCleanup) => {
    const list = sectionList.value
    const document = list?.ownerDocument
    if (!list || !document)
      return

    const back = compactReturn.value
    const overview = overviewPanel.value
    const editor = editorRoot.value ?? list
    const id = section.value
    const focus = trackLayoutFocus(document)

    // A person who scrolls the page, or presses in it, leaves the focused control where they
    // put it until they focus a control again.
    let scrolledAway = false
    let focusedElement = document.activeElement
    let windowLeft = false
    const noticeWindowBlur = (event: Event) => {
      if (event.target === document.defaultView)
        windowLeft = true
    }

    // Returning to the window refocuses the same element: that keeps the person's scroll.
    const noticeFocus = (event: Event) => {
      const returning = windowLeft && event.target === focusedElement
      windowLeft = false
      focusedElement = event.target as Element
      if (!returning)
        scrolledAway = false
    }

    const noticeScrollIntent = (event: Event) => {
      // Input after a return to the window means the next refocus is the person's own.
      windowLeft = false
      const scroller = editor.closest('.page') ?? document.documentElement
      if (!scroller.contains(event.target as Node))
        return
      if (scrollsPage(event))
        scrolledAway = true
    }

    // Content that arrives later, such as the agents listed in the Overview or an alert above
    // the editor, can push the focused control out of view without resizing the list or the
    // window. Input events rather than scroll positions tell a person's scroll apart: the
    // scroll offset clamped by that same layout change arrives before the resize callback.
    // Fields keep their caret in view themselves, and a section that holds the keyboard as a whole
    // has no single place to come back to.
    const onContentResize = () => {
      const active = document.activeElement
      if (!scrolledAway && active && !active.matches('section[tabindex="-1"]') && editor.contains(active) && !isEditable(active as HTMLElement))
        revealClippedFocus(active, { scrollPadding: true })
    }

    const onResize = () => {
      const focused = focus.current()
      if (!focused)
        return
      if (document.activeElement !== focused && !focusIsUnclaimed(document))
        return

      if (focused.getClientRects().length) {
        if (document.activeElement === focused && editor.contains(focused))
          revealClippedFocus(focused, { scrollPadding: true })
        return
      }

      if (focused === back && id) {
        focusAndReveal(sectionControl(list, id)) || focusAndReveal(editorHeading.value)
      }
      else if (overview?.contains(focused)) {
        const destination = focused.getAttribute('data-editor-overview-section')
        focusAndReveal(destination ? sectionControl(list, destination) : undefined) || focusAndReveal(editorHeading.value)
      }
      else if (list.contains(focused)) {
        const destination = focused.getAttribute('data-editor-overview-section')
        const card = destination && overview?.querySelector<HTMLElement>(`[data-editor-overview-section="${CSS.escape(destination)}"]`)
        if (focusAndReveal(back) || (card && focusAndReveal(card)) || (!id && focusAndReveal(sectionControl(list, 'overview'))))
          return
        focusAndReveal(editorHeading.value)
      }
    }

    const observer = new ResizeObserver(onResize)
    observer.observe(list)
    if (overview)
      observer.observe(overview)
    if (back)
      observer.observe(back)
    // The editor and the page content around it, up to the scroll container's content.
    const contentObserver = new ResizeObserver(onContentResize)
    for (let content: HTMLElement | null | undefined = editor; content && content !== document.body; content = content.parentElement)
      contentObserver.observe(content)
    const intents = ['wheel', 'touchmove', 'pointerdown', 'keydown'] as const
    for (const intent of intents)
      document.addEventListener(intent, noticeScrollIntent, { capture: true, passive: true })
    document.addEventListener('focusin', noticeFocus)
    document.defaultView?.addEventListener('blur', noticeWindowBlur)
    document.defaultView?.addEventListener('resize', onResize)
    onCleanup(() => {
      document.defaultView?.removeEventListener('resize', onResize)
      document.defaultView?.removeEventListener('blur', noticeWindowBlur)
      document.removeEventListener('focusin', noticeFocus)
      for (const intent of intents)
        document.removeEventListener(intent, noticeScrollIntent, { capture: true })
      contentObserver.disconnect()
      observer.disconnect()
      focus.stop()
    })
  })

  watch(section, async (id, previous) => {
    // Capture focus while the compact section is still mounted.
    const back = compactReturn.value
    const document = back?.ownerDocument
    const active = document?.activeElement
    const returnToControl = !id && previous && document && back.getClientRects().length
      && (focusIsUnclaimed(document) || active === back || sectionPanel.value?.contains(active ?? null))

    await nextTick()
    if (section.value !== id)
      return
    if (id)
      sectionHeading.value?.focus()
    else if (returnToControl && (focusIsUnclaimed(document) || document.activeElement === active))
      focusAndReveal(sectionControl(sectionList.value, previous)) || focusAndReveal(editorHeading.value)
  })

  return {
    editorRoot,
    sectionList,
    overviewPanel,
    editorHeading,
    sectionHeading,
    sectionPanel,
    compactReturn,
  }
}
