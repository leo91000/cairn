import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { ref } from 'vue'
import { focusAndReveal, useEditorSectionReturn } from '../src/navigation-focus'

function focusTarget(visible = true, disabled = false) {
  const focus = vi.fn()
  const scrollIntoView = vi.fn()
  const element = {
    focus,
    scrollIntoView,
    getClientRects: () => visible ? [{}] : [],
    matches: (selector: string) => selector === ':disabled' && disabled,
  } as unknown as HTMLElement
  return { element, focus, scrollIntoView }
}

afterEach(() => vi.unstubAllGlobals())

it('reveals the focused workspace element with the nearest scroll alignment', () => {
  const target = focusTarget()
  expect(focusAndReveal(target.element)).toBe(true)
  expect(target.focus).toHaveBeenCalledWith({ preventScroll: true })
  expect(target.scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' })
  expect(target.focus).toHaveBeenCalledBefore(target.scrollIntoView)
})

it('waits for the compact section list before focusing the section that was closed', async () => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const section = ref<string | undefined>('network')
  const { sectionList, returnToSections } = useEditorSectionReturn(section)
  const target = focusTarget()
  const querySelector = vi.fn(() => target.element)
  const navigation = Promise.withResolvers()
  const returning = returnToSections({ detail: 0 } as MouseEvent, () => navigation.promise)

  expect(target.focus).not.toHaveBeenCalled()
  section.value = undefined
  sectionList.value = { querySelector } as unknown as HTMLElement
  navigation.resolve(undefined)
  await returning

  expect(querySelector).toHaveBeenCalledWith('[data-editor-section="network"]')
  expect(target.focus).toHaveBeenCalledOnce()
  expect(target.scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' })
})

it('uses the editor heading when the original control cannot be focused', async () => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const section = ref<string | undefined>('network')
  const { sectionList, editorHeading, returnToSections } = useEditorSectionReturn(section)
  const target = focusTarget(true, true)
  const heading = focusTarget()
  sectionList.value = { querySelector: () => target.element } as unknown as HTMLElement
  editorHeading.value = heading.element

  await returnToSections({ detail: 0 } as MouseEvent, async () => {
    section.value = undefined
  })

  expect(target.focus).not.toHaveBeenCalled()
  expect(heading.focus).toHaveBeenCalledOnce()
  expect(heading.scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' })
})

it('leaves focus alone for pointer activation and unsuccessful navigation', async () => {
  const section = ref<string | undefined>('network')
  const { editorHeading, returnToSections } = useEditorSectionReturn(section)
  const heading = focusTarget()
  editorHeading.value = heading.element

  await returnToSections({ detail: 0 } as MouseEvent, async () => new Error('Navigation cancelled'))
  await returnToSections({ detail: 1 } as MouseEvent, async () => {
    section.value = undefined
  })

  expect(heading.focus).not.toHaveBeenCalled()
  expect(heading.scrollIntoView).not.toHaveBeenCalled()
})
