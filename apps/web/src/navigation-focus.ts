import type { Ref } from 'vue'
import { nextTick, ref } from 'vue'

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

  async function returnToSections(event: MouseEvent, navigate: (event: MouseEvent) => Promise<unknown>) {
    const previous = section.value
    const failure = await navigate(event)
    if (failure || event.detail !== 0 || !previous || section.value)
      return

    await nextTick()
    const control = sectionList.value?.querySelector<HTMLElement>(`[data-editor-section="${CSS.escape(previous)}"]`)
    if (!focusAndReveal(control))
      focusAndReveal(editorHeading.value)
  }

  return { sectionList, editorHeading, returnToSections }
}
