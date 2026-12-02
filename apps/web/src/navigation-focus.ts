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

export function useEditorSectionReturn(section: Readonly<Ref<string | undefined>>) {
  const sectionList = ref<HTMLElement>()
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
    const id = section.value
    let focused = document.activeElement
    const rememberFocus = (event: FocusEvent) => {
      focused = event.target as Element
    }

    const clearFocus = (event: FocusEvent) => {
      // Hiding a control can blur it before ResizeObserver delivers the layout change.
      if (event.target === focused && focused?.getClientRects().length)
        focused = null
    }

    const observer = new ResizeObserver(() => {
      if (!focused || focused.getClientRects().length)
        return
      if (focused === back && id) {
        focusAndReveal(sectionControl(list, id)) || focusAndReveal(editorHeading.value)
      }
      else if (list.contains(focused)) {
        if (focusAndReveal(back) || (!id && focusAndReveal(sectionControl(list, 'overview'))))
          return
        focusAndReveal(editorHeading.value)
      }
    })
    observer.observe(list)
    if (back)
      observer.observe(back)
    document.addEventListener('focusin', rememberFocus)
    document.addEventListener('focusout', clearFocus)
    onCleanup(() => {
      observer.disconnect()
      document.removeEventListener('focusin', rememberFocus)
      document.removeEventListener('focusout', clearFocus)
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
    editorHeading,
    sectionHeading,
    compactReturn,
    returnToSections,
  }
}
