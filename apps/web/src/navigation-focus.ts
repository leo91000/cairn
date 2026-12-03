import type { Ref } from 'vue'
import { nextTick, ref, watchPostEffect } from 'vue'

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

export function focusIsUnclaimed(document: Document) {
  const active = document.activeElement
  return !active || active === document.body || active === document.documentElement
}

export function restoreUnclaimedFocus(document: Document, target: HTMLElement | null | undefined) {
  return focusIsUnclaimed(document) && focusAndReveal(target)
}

export function focusPageHeading(container: HTMLElement | undefined) {
  const headings = container?.querySelectorAll<HTMLElement>('h1') ?? []
  for (const heading of headings) {
    if (!heading.getClientRects().length)
      continue
    heading.setAttribute('tabindex', '-1')
    return focusAndReveal(heading)
  }

  return false
}

export function focusNavigationDestination(main: HTMLElement | undefined, path: string, sidebarBackLink?: HTMLAnchorElement) {
  // The account panel can temporarily disable navigation while loading.
  if (path === '/settings' && sidebarBackLink?.getClientRects().length) {
    sidebarBackLink.focus({ preventScroll: true })
    return
  }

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
  const rememberFocus = (event: FocusEvent) => {
    focused = event.target as Element
  }

  const clearFocus = (event: FocusEvent) => {
    if (event.target === focused && focused?.getClientRects().length)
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

export function responsiveNavKey(source: Element | null) {
  return source?.getAttribute('data-responsive-nav')
    ?? source?.closest('[data-responsive-nav-fallback]')?.getAttribute('data-responsive-nav-fallback')
}

export function focusResponsiveControl(document: Document, key: string) {
  const matches = document.querySelectorAll<HTMLElement>(`[data-responsive-nav="${CSS.escape(key)}"]`)
  return Array.from(matches).some(focusAndReveal)
}

export function focusResponsiveNav(document: Document, source: Element, fallback: () => void) {
  if (source.getClientRects().length)
    return

  if (document.activeElement !== source && !focusIsUnclaimed(document))
    return

  const key = responsiveNavKey(source)
  if (!key)
    return

  if (!focusResponsiveControl(document, key))
    fallback()
}

export function useEditorSectionReturn(section: Readonly<Ref<string | undefined>>) {
  const sectionList = ref<HTMLElement>()
  const overviewPanel = ref<HTMLElement>()
  const editorHeading = ref<HTMLElement>()
  const sectionHeading = ref<HTMLElement>()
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
    const id = section.value
    const focus = trackLayoutFocus(document)

    const observer = new ResizeObserver(() => {
      const focused = focus.current()
      if (!focused || focused.getClientRects().length)
        return
      if (document.activeElement !== focused && !focusIsUnclaimed(document))
        return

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
    })
    observer.observe(list)
    if (overview)
      observer.observe(overview)
    if (back)
      observer.observe(back)
    onCleanup(() => {
      observer.disconnect()
      focus.stop()
    })
  })

  async function returnToSections(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) {
    const previous = section.value
    const failure = await navigate(event)
    if (failure || event.detail !== 0 || !previous || section.value)
      return

    await nextTick()
    if (!focusAndReveal(sectionControl(sectionList.value, previous)))
      focusAndReveal(editorHeading.value)
  }

  return {
    sectionList,
    overviewPanel,
    editorHeading,
    sectionHeading,
    compactReturn,
    returnToSections,
  }
}
