import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  effectScope,
  markRaw,
  nextTick,
  ref,
} from 'vue'
import { focusAndReveal, plainLinkActivation, useEditorSectionReturn } from '../src/navigation-focus'
import { settingsKeyboardDestination } from '../src/settings-paths'

function focusTarget(visible = true, disabled = false) {
  const focus = vi.fn()
  const scrollIntoView = vi.fn()
  const getClientRects = vi.fn(() => visible ? [{}] : [])
  const element = markRaw({
    focus,
    scrollIntoView,
    getClientRects,
    matches: (selector: string) => selector === ':disabled' && disabled,
  } as unknown as HTMLElement)
  return {
    element,
    focus,
    scrollIntoView,
    getClientRects,
  }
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

it('respects cancelled or modified link activations', () => {
  const event = { button: 0 } as MouseEvent
  expect(plainLinkActivation(event)).toBe(true)
  expect(plainLinkActivation({ ...event, button: 1 })).toBe(false)
  expect(plainLinkActivation({ ...event, defaultPrevented: true })).toBe(false)
  expect(plainLinkActivation({ ...event, metaKey: true })).toBe(false)
  expect(plainLinkActivation({ ...event, shiftKey: true })).toBe(false)
})

it('keeps the active Integrations tab when choosing a keyboard destination', () => {
  for (const path of ['/connections', '/plugins', '/mcps'])
    expect(settingsKeyboardDestination('/connections', path)).toBe(path)

  expect(settingsKeyboardDestination('/connections', '/settings')).toBe('/connections')
  expect(settingsKeyboardDestination('/connections', '/mcps/connection-id')).toBe('/connections')
  expect(settingsKeyboardDestination('/agents', '/agents')).toBe('/agents')
  expect(settingsKeyboardDestination('/nodes', '/plugins')).toBe('/nodes')
})

it('focuses the editor heading when a layout change hides an Overview navigation control', async () => {
  const control = focusTarget()
  const overview = focusTarget(false)
  const heading = focusTarget()
  const layoutChanged = Promise.withResolvers<ResizeObserverCallback>()
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: ResizeObserverCallback) {
      layoutChanged.resolve(callback)
    }

    observe = vi.fn()
    disconnect = vi.fn()
  })
  const scope = effectScope()
  const { sectionList, editorHeading } = scope.run(() => useEditorSectionReturn(ref()))!
  try {
    sectionList.value = {
      contains: (element: HTMLElement) => element === control.element,
      ownerDocument: Object.assign(new EventTarget(), { activeElement: control.element }),
      querySelector: (selector: string) => selector === '[data-editor-section="overview"]' ? overview.element : null,
    } as unknown as HTMLElement
    editorHeading.value = heading.element
    await nextTick()
    const resize = await layoutChanged.promise

    resize([], {} as ResizeObserver)
    expect(heading.focus).not.toHaveBeenCalled()
    control.getClientRects.mockReturnValue([])
    resize([], {} as ResizeObserver)
    expect(heading.focus).toHaveBeenCalledOnce()
  }
  finally {
    scope.stop()
  }
})

it('restores focus to a visible counterpart when the editor layout hides the original control', async () => {
  const activeSection = focusTarget()
  const back = focusTarget(false)
  const layoutChanged = Promise.withResolvers<ResizeObserverCallback>()
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: ResizeObserverCallback) {
      layoutChanged.resolve(callback)
    }

    observe = vi.fn()
    disconnect = vi.fn()
  })
  const documentEvents = new EventTarget()
  const scope = effectScope()
  const { sectionList, compactReturn } = scope.run(() => useEditorSectionReturn(ref('server')))!
  try {
    sectionList.value = {
      contains: (element: HTMLElement) => element === activeSection.element,
      querySelector: () => activeSection.element,
      ownerDocument: Object.assign(documentEvents, { activeElement: activeSection.element }),
    } as unknown as HTMLElement
    compactReturn.value = back.element as HTMLAnchorElement
    await nextTick()
    const resize = await layoutChanged.promise
    const focus = (type: string, target: HTMLElement) => {
      const event = new Event(type)
      Object.defineProperty(event, 'target', { value: target })
      documentEvents.dispatchEvent(event)
    }

    activeSection.getClientRects.mockReturnValue([])
    back.getClientRects.mockReturnValue([{}])
    focus('focusout', activeSection.element)
    resize([], {} as ResizeObserver)
    expect(back.focus).toHaveBeenCalledOnce()

    focus('focusin', back.element)
    back.getClientRects.mockReturnValue([])
    activeSection.getClientRects.mockReturnValue([{}])
    resize([], {} as ResizeObserver)
    expect(activeSection.focus).toHaveBeenCalledOnce()

    focus('focusin', focusTarget().element)
    activeSection.getClientRects.mockReturnValue([])
    back.getClientRects.mockReturnValue([{}])
    resize([], {} as ResizeObserver)
    expect(back.focus).toHaveBeenCalledOnce()
  }
  finally {
    scope.stop()
  }
})
