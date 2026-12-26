import type { FilSection } from '../src/signal'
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
import {
  conversationFilOrigin,
  focusAfterAsyncAction,
  focusAndReveal,
  focusIsClipped,
  focusNavigationDestination,
  focusPhoneFilOrigin,
  focusResponsiveControl,
  focusResponsiveNav,
  focusWorkspaceReturn,
  menuTrigger,
  plainLinkActivation,
  responsiveNavKey,
  restoreDialogOpener,
  restoreUnclaimedFocus,
  revealClippedFocus,
  trackLayoutFocus,
  useEditorSectionReturn,
  workspaceShortcutDestination,
} from '../src/navigation-focus'
import { settingsKeyboardDestination } from '../src/settings-paths'
import { activateNewConversation } from '../src/workspace-actions'

function focusTarget(visible = true, disabled = false) {
  const focus = vi.fn()
  const scrollIntoView = vi.fn()
  const getClientRects = vi.fn(() => visible ? [{}] : [])
  const element = markRaw({
    focus,
    scrollIntoView,
    getClientRects,
    matches: (selector: string) => selector === ':disabled' && disabled,
    getAttribute: vi.fn(),
    closest: vi.fn(),
    setAttribute: vi.fn(),
  } as unknown as HTMLElement)
  return {
    element,
    focus,
    scrollIntoView,
    getClientRects,
  }
}

afterEach(() => vi.unstubAllGlobals())

it('gives an async installation claim command focus unless the user has moved on', () => {
  const command = focusTarget()
  const picker = focusTarget()
  const otherControl = focusTarget()
  const body = focusTarget()
  const document = { body: body.element, activeElement: picker.element } as unknown as Document

  expect(focusAfterAsyncAction(document, picker.element, command.element)).toBe(true)
  expect(command.focus).toHaveBeenCalledOnce()

  Object.assign(document, { activeElement: otherControl.element })
  expect(focusAfterAsyncAction(document, picker.element, command.element)).toBe(false)
  expect(command.focus).toHaveBeenCalledOnce()

  Object.assign(document, { activeElement: body.element })
  expect(focusAfterAsyncAction(document, picker.element, undefined)).toBe(true)
  expect(picker.focus).toHaveBeenCalledOnce()
})

it.each([0, 1])('requests composer focus only for keyboard activation of a New conversation control (detail %d)', (detail) => {
  const opener = focusTarget().element
  const open = vi.fn()
  const preventDefault = vi.fn()
  const event = {
    button: 0,
    detail,
    currentTarget: opener,
    preventDefault,
  } as unknown as MouseEvent

  activateNewConversation(event, false, open)
  expect(preventDefault).toHaveBeenCalledOnce()
  expect(open).toHaveBeenCalledWith(detail === 0, opener)
})

it('takes the keyboard back from a disabled control the browser has not let go of yet', () => {
  const save = focusTarget(true, true)
  const title = focusTarget()
  const document = { activeElement: save.element } as unknown as Document

  expect(restoreUnclaimedFocus(document, title.element)).toBe(true)
  expect(title.focus).toHaveBeenCalledOnce()
})

it('leaves modified New conversation link activation to the browser and blocks disabled navigation', () => {
  const open = vi.fn()
  const preventDefault = vi.fn()
  const event = { button: 0, metaKey: true, preventDefault } as unknown as MouseEvent

  activateNewConversation(event, false, open)
  expect(preventDefault).not.toHaveBeenCalled()
  activateNewConversation(event, true, open)
  expect(preventDefault).toHaveBeenCalledOnce()
  expect(open).not.toHaveBeenCalled()
})

it('derives a phone Fil return target and section from the departing conversation', () => {
  const sections = [{ key: 'running', items: [{ key: 'chat:working', chatId: 'working' }] }] as FilSection[]

  expect(conversationFilOrigin('working', sections)).toEqual({ key: 'chat:working', section: 'running' })
  expect(conversationFilOrigin('missing', sections)).toEqual({ key: 'chat:missing', section: undefined })
  expect(conversationFilOrigin(undefined, sections)).toBeUndefined()
})

it('prefers the live section when a conversation moves while open on a phone', () => {
  const previous = { key: 'chat:working', section: 'running' }
  const recent = [{ key: 'recent', items: [{ key: 'chat:working', chatId: 'working' }] }] as FilSection[]

  expect(conversationFilOrigin('working', recent, previous)).toEqual({ key: 'chat:working', section: 'recent' })
  expect(conversationFilOrigin(undefined, recent, previous)).toEqual({ key: 'chat:working', section: 'recent' })
  expect(conversationFilOrigin('working', [], previous)).toEqual(previous)
  expect(conversationFilOrigin(undefined, [], previous)).toEqual(previous)
})

it('reveals the focused workspace element with the nearest scroll alignment', () => {
  const target = focusTarget()
  expect(focusAndReveal(target.element)).toBe(true)
  expect(target.focus).toHaveBeenCalledWith({ preventScroll: true })
  expect(target.scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' })
  expect(target.focus).toHaveBeenCalledBefore(target.scrollIntoView)
})

it('restores focus to a link while Settings temporarily marks it aria-disabled', () => {
  const target = focusTarget()
  vi.spyOn(target.element, 'matches').mockImplementation(selector => selector.includes('aria-disabled'))

  expect(focusAndReveal(target.element)).toBe(true)
  expect(target.focus).toHaveBeenCalledOnce()
})

it.each(['workspace-search', 'fil-row:chat:1:open', 'fil-section:unread:toggle', 'fil-filter-input'])('restores a captured %s opener to its visible counterpart', (openerKey) => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const desktop = focusTarget(false)
  const phone = focusTarget()
  vi.mocked(desktop.element.getAttribute).mockReturnValue(openerKey)
  const key = responsiveNavKey(desktop.element)
  vi.mocked(desktop.element.getAttribute).mockReturnValue(null)
  const querySelectorAll = vi.fn(() => [desktop.element, phone.element])
  const document = { querySelectorAll } as unknown as Document

  expect(focusResponsiveControl(document, key!)).toBe(true)
  expect(querySelectorAll).toHaveBeenCalledWith(`[data-responsive-nav="${openerKey}"]`)
  expect(desktop.focus).not.toHaveBeenCalled()
  expect(phone.focus).toHaveBeenCalledOnce()
})

it.each([
  ['Account menu', 'account-menu'],
  ['installation picker', 'installation-connection'],
])('keeps the owning %s trigger key when the popup closes during resize', (label, responsiveKey) => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const menuItem = focusTarget()
  const desktop = focusTarget()
  const phone = focusTarget()
  const body = focusTarget()
  const popup = focusTarget()
  vi.mocked(menuItem.element.closest).mockReturnValue(popup.element)
  vi.mocked(popup.element.getAttribute).mockReturnValue('desktop-trigger')
  vi.mocked(desktop.element.getAttribute).mockReturnValue(responsiveKey)
  const document = Object.assign(new EventTarget(), {
    body: body.element,
    activeElement: menuItem.element,
    getElementById: vi.fn(() => desktop.element),
    querySelectorAll: vi.fn(() => [desktop.element, phone.element]),
  })
  Object.assign(menuItem.element, { ownerDocument: document })

  const focus = trackLayoutFocus(document as unknown as Document)
  try {
    expect(menuTrigger(menuItem.element)).toBe(desktop.element)
    const key = responsiveNavKey(focus.current())
    expect(key).toBe(responsiveKey)
    desktop.getClientRects.mockReturnValue([])
    const blur = new Event('focusout')
    Object.defineProperty(blur, 'target', { value: menuItem.element })
    document.activeElement = body.element
    document.dispatchEvent(blur)
    expect(focus.current()).toBe(menuItem.element)

    if (label === 'Account menu')
      vi.mocked(menuItem.element.closest).mockReturnValue(null)
    menuItem.getClientRects.mockReturnValue([])
    const fallback = vi.fn()
    focusResponsiveNav(document as unknown as Document, menuItem.element, fallback, key)
    expect(phone.focus).toHaveBeenCalledOnce()
    expect(fallback).not.toHaveBeenCalled()
  }
  finally {
    focus.stop()
  }
})

it('scrolls retained editor focus into the visible scrollport and viewport', () => {
  const target = focusTarget()
  const documentElement = { clientWidth: 641, clientHeight: 720 }
  const scrollport = {
    parentElement: documentElement,
    clientTop: 1,
    clientLeft: 1,
    clientWidth: 380,
    clientHeight: 630,
    getBoundingClientRect: () => ({ top: 20, left: 260 }),
  }
  const bounds = {
    top: 50,
    bottom: 100,
    left: 270,
    right: 620,
  }
  Object.assign(target.element, {
    ownerDocument: {
      documentElement,
      defaultView: { getComputedStyle: () => ({ overflowX: 'auto', overflowY: 'auto' }) },
    },
    parentElement: scrollport,
    getBoundingClientRect: () => bounds,
  })

  revealClippedFocus(target.element)
  expect(target.scrollIntoView).not.toHaveBeenCalled()
  Object.assign(bounds, { top: 625, bottom: 670 })
  revealClippedFocus(target.element)
  expect(target.scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest' })
  Object.assign(bounds, { top: 976, bottom: 1026 })
  revealClippedFocus(target.element)
  expect(target.scrollIntoView).toHaveBeenCalledTimes(2)
  expect(target.focus).not.toHaveBeenCalled()
})

it('restores the opener after a cancelled navigation only if focus was lost', () => {
  const opener = focusTarget()
  const { element: body } = focusTarget()
  const { element: otherControl } = focusTarget()
  const document = { body, activeElement: otherControl }
  expect(restoreUnclaimedFocus(document as unknown as Document, opener.element)).toBe(false)
  expect(opener.focus).not.toHaveBeenCalled()

  document.activeElement = body
  expect(restoreUnclaimedFocus(document as unknown as Document, opener.element)).toBe(true)
  expect(opener.focus).toHaveBeenCalledOnce()

  opener.getClientRects.mockReturnValue([])
  expect(restoreUnclaimedFocus(document as unknown as Document, opener.element)).toBe(false)
  expect(opener.focus).toHaveBeenCalledOnce()
})

it('lets a navigating dialog hand off focus while retaining ordinary opener restoration', () => {
  const previous = focusTarget()
  const opener = focusTarget()

  restoreDialogOpener(previous.element, () => false)
  expect(previous.focus).not.toHaveBeenCalled()
  expect(opener.focus).not.toHaveBeenCalled()

  restoreDialogOpener(previous.element, () => opener.element)
  restoreDialogOpener(previous.element, () => undefined)
  expect(opener.focus).toHaveBeenCalledOnce()
  expect(previous.focus).toHaveBeenCalledOnce()
})

it('reveals the phone Fil origin, then falls back to its section and filter controls', () => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const row = focusTarget()
  const section = focusTarget()
  const filter = focusTarget()
  const origin = { key: 'chat:1', section: 'running' }
  const targets = new Map([
    ['[data-fil-key="chat:1"] [data-fil-control="open"]', row.element],
    ['[data-fil-section="running"] [data-fil-section-control="toggle"]', section.element],
    ['[data-responsive-nav="fil-filter"]', filter.element],
  ])
  const fil = { querySelector: (selector: string) => targets.get(selector) } as unknown as HTMLElement

  expect(focusPhoneFilOrigin(fil, origin)).toBe(true)
  expect(row.focus).toHaveBeenCalledOnce()
  expect(row.scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' })
  expect(section.focus).not.toHaveBeenCalled()
  expect(filter.focus).not.toHaveBeenCalled()

  targets.delete('[data-fil-key="chat:1"] [data-fil-control="open"]')
  expect(focusPhoneFilOrigin(fil, origin)).toBe(true)
  expect(section.focus).toHaveBeenCalledOnce()
  expect(filter.focus).not.toHaveBeenCalled()

  targets.delete('[data-fil-section="running"] [data-fil-section-control="toggle"]')
  expect(focusPhoneFilOrigin(fil, origin)).toBe(true)
  expect(filter.focus).toHaveBeenCalledOnce()
})

it('focuses the Installation panel heading when handing off navigation from Connection', () => {
  const settings = focusTarget()
  const installation = focusTarget()
  const main = {
    querySelectorAll: (selector: string) => selector === '[data-installation-panel] h2' ? [installation.element] : [settings.element],
  } as unknown as HTMLElement

  focusNavigationDestination(main, '/settings/installation')
  expect(installation.element.setAttribute).toHaveBeenCalledWith('tabindex', '-1')
  expect(installation.focus).toHaveBeenCalledOnce()
  expect(settings.focus).not.toHaveBeenCalled()
})

it.each(['field', 'body', 'other control', 'missing section control'] as const)('handles compact section return with %s', async (scenario) => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const section = ref<string | undefined>('network')
  const control = focusTarget(scenario !== 'missing section control')
  const heading = focusTarget()
  const back = focusTarget()
  const field = focusTarget()
  const { element: body } = focusTarget()
  const other = focusTarget()
  const document = {
    body,
    activeElement: scenario === 'body' ? body : scenario === 'other control' ? other.element : field.element,
  }
  Object.assign(back.element, { ownerDocument: document })
  const scope = effectScope()
  const {
    sectionList,
    editorHeading,
    compactReturn,
    sectionPanel,
  } = scope.run(() => useEditorSectionReturn(section))!
  const querySelector = vi.fn(() => control.element)
  try {
    compactReturn.value = back.element as HTMLAnchorElement
    sectionPanel.value = { contains: element => element === field.element } as HTMLElement
    editorHeading.value = heading.element
    section.value = undefined
    await nextTick()
    sectionList.value = { querySelector } as unknown as HTMLElement
    await nextTick()

    if (scenario === 'other control') {
      expect(querySelector).not.toHaveBeenCalled()
    }
    else {
      expect(querySelector).toHaveBeenCalledWith('[data-editor-section="network"]')
    }

    expect(control.focus).toHaveBeenCalledTimes(scenario === 'field' || scenario === 'body' ? 1 : 0)
    expect(heading.focus).toHaveBeenCalledTimes(scenario === 'missing section control' ? 1 : 0)
  }
  finally {
    scope.stop()
  }
})

it('hands focus from Back to the Fil to the open desktop row or New conversation', () => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const phoneBack = focusTarget(false)
  const row = focusTarget()
  const create = focusTarget()
  const { element: body } = focusTarget()
  vi.mocked(phoneBack.element.getAttribute).mockReturnValue('fil-conversation-back')
  const document = {
    body,
    activeElement: body,
    querySelector: (selector: string) => selector.includes('aria-current') ? row.element : create.element,
  } as unknown as Document
  const fallback = vi.fn()

  focusResponsiveNav(document, phoneBack.element, fallback)
  expect(row.focus).toHaveBeenCalledOnce()
  expect(create.focus).not.toHaveBeenCalled()
  row.getClientRects.mockReturnValue([])
  focusResponsiveNav(document, phoneBack.element, fallback)
  expect(create.focus).toHaveBeenCalledOnce()
  expect(fallback).not.toHaveBeenCalled()
})

it('restores a keyboard return to the visible existing conversation entry', () => {
  const phoneBack = focusTarget()
  const heading = focusTarget()
  const row = focusTarget(false)
  const main = { querySelector: () => phoneBack.element, querySelectorAll: () => [heading.element] } as unknown as HTMLElement
  const { element: body } = focusTarget()
  const document = { body, activeElement: body, querySelector: () => row.element } as unknown as Document

  focusWorkspaceReturn(document, main, true)
  expect(phoneBack.focus).toHaveBeenCalledOnce()
  expect(heading.focus).not.toHaveBeenCalled()

  phoneBack.getClientRects.mockReturnValue([])
  row.getClientRects.mockReturnValue([{}])
  focusWorkspaceReturn(document, main, true)
  expect(row.focus).toHaveBeenCalledOnce()
  expect(heading.focus).not.toHaveBeenCalled()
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

it('focuses the visible Settings entry, integration tab, page heading or composer for the destination', () => {
  const back = focusTarget()
  const hiddenHeading = focusTarget(false)
  const heading = focusTarget()
  const tab = focusTarget()
  const composer = focusTarget()
  const targets = new Map<string, HTMLElement>()
  const main = {
    querySelector: (selector: string) => targets.get(selector),
    querySelectorAll: () => [hiddenHeading.element, heading.element],
  } as unknown as HTMLElement

  focusNavigationDestination(main, '/settings', back.element as HTMLAnchorElement)
  expect(back.focus).toHaveBeenCalledOnce()
  expect(heading.focus).not.toHaveBeenCalled()

  back.getClientRects.mockReturnValue([])
  focusNavigationDestination(main, '/settings', back.element as HTMLAnchorElement)
  expect(heading.focus).toHaveBeenCalledOnce()
  expect(heading.element.setAttribute).toHaveBeenCalledWith('tabindex', '-1')
  expect(hiddenHeading.focus).not.toHaveBeenCalled()

  targets.set('.integration-tabs [aria-current="page"]', tab.element)
  focusNavigationDestination(main, '/plugins')
  expect(tab.focus).toHaveBeenCalledOnce()

  targets.clear()
  targets.set('.chat-composer textarea', composer.element)
  focusNavigationDestination(main, '/chats')
  expect(composer.focus).toHaveBeenCalledOnce()
})

it('moves responsive navigation focus to the visible matching control and leaves unrelated focus alone', () => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const desktop = focusTarget()
  const phone = focusTarget(false)
  const body = focusTarget()
  const other = focusTarget()
  vi.mocked(desktop.element.getAttribute).mockReturnValue('/agents')
  vi.mocked(phone.element.getAttribute).mockReturnValue('/agents')
  const querySelectorAll = vi.fn(() => [desktop.element, phone.element])
  const document = { body: body.element, activeElement: desktop.element, querySelectorAll }
  const fallback = vi.fn()

  focusResponsiveNav(document as unknown as Document, desktop.element, fallback)
  expect(querySelectorAll).not.toHaveBeenCalled()

  desktop.getClientRects.mockReturnValue([])
  phone.getClientRects.mockReturnValue([{}])
  document.activeElement = body.element
  focusResponsiveNav(document as unknown as Document, desktop.element, fallback)
  expect(querySelectorAll).toHaveBeenCalledWith('[data-responsive-nav="/agents"]')
  expect(phone.focus).toHaveBeenCalledOnce()

  phone.getClientRects.mockReturnValue([])
  desktop.getClientRects.mockReturnValue([{}])
  focusResponsiveNav(document as unknown as Document, phone.element, fallback)
  expect(desktop.focus).toHaveBeenCalledOnce()

  desktop.getClientRects.mockReturnValue([])
  document.activeElement = other.element
  focusResponsiveNav(document as unknown as Document, phone.element, fallback)
  expect(fallback).not.toHaveBeenCalled()
  document.activeElement = body.element
  focusResponsiveNav(document as unknown as Document, phone.element, fallback)
  expect(fallback).toHaveBeenCalledOnce()
})

it.each(['/projects', 'workspace-search', 'fil-filter'])('transfers %s focus after its old control unmounts', (key) => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const old = focusTarget(false)
  const counterpart = focusTarget()
  const { element: body } = focusTarget()
  vi.mocked(old.element.getAttribute).mockReturnValue(key)
  const querySelectorAll = vi.fn(() => [counterpart.element])
  const document = { body, activeElement: body, querySelectorAll } as unknown as Document
  const fallback = vi.fn()

  focusResponsiveNav(document, old.element, fallback)
  expect(querySelectorAll).toHaveBeenCalledWith(`[data-responsive-nav="${key}"]`)
  expect(counterpart.focus).toHaveBeenCalledOnce()
  expect(fallback).not.toHaveBeenCalled()
})

it('moves focus from any hidden Settings panel control to its section link or the fallback', () => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const control = focusTarget(false)
  const panel = focusTarget(false)
  const link = focusTarget()
  const { element: body } = focusTarget()
  vi.mocked(control.element.closest).mockImplementation(selector => selector === '[data-responsive-nav-fallback]' ? panel.element : null)
  vi.mocked(panel.element.getAttribute).mockReturnValue('/settings/account')
  const querySelectorAll = vi.fn(() => [link.element])
  const document = { body, activeElement: body, querySelectorAll } as unknown as Document
  const fallback = vi.fn()

  focusResponsiveNav(document, control.element, fallback)
  expect(control.element.closest).toHaveBeenCalledWith('[data-responsive-nav-fallback]')
  expect(querySelectorAll).toHaveBeenCalledWith('[data-responsive-nav="/settings/account"]')
  expect(link.focus).toHaveBeenCalledOnce()

  link.getClientRects.mockReturnValue([])
  focusResponsiveNav(document, control.element, fallback)
  expect(fallback).toHaveBeenCalledOnce()
})

it('focuses the matching section when an editor Overview card hides and the matching card when a compact-only control hides', async () => {
  const card = focusTarget()
  const compact = focusTarget(false)
  const projects = focusTarget()
  const changed = Promise.withResolvers<ResizeObserverCallback>()
  vi.mocked(card.element.getAttribute).mockReturnValue('projects')
  vi.mocked(compact.element.getAttribute).mockReturnValue('projects')
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: ResizeObserverCallback) {
      changed.resolve(callback)
    }

    observe = vi.fn()
    disconnect = vi.fn()
  })

  const document = Object.assign(new EventTarget(), { activeElement: card.element })
  const scope = effectScope()
  const { sectionList, overviewPanel } = scope.run(() => useEditorSectionReturn(ref()))!
  try {
    sectionList.value = {
      ownerDocument: document,
      contains: (element: HTMLElement) => element === compact.element,
      querySelector: (selector: string) => selector === '[data-editor-section="projects"]' ? projects.element : null,
    } as unknown as HTMLElement
    overviewPanel.value = {
      contains: (element: HTMLElement) => element === card.element,
      querySelector: (selector: string) => selector === '[data-editor-overview-section="projects"]' ? card.element : null,
    } as unknown as HTMLElement
    await nextTick()
    const resize = await changed.promise

    card.getClientRects.mockReturnValue([])
    resize([], {} as ResizeObserver)
    expect(projects.focus).toHaveBeenCalledOnce()

    const event = new Event('focusin')
    Object.defineProperty(event, 'target', { value: compact.element })
    document.activeElement = compact.element
    document.dispatchEvent(event)
    card.getClientRects.mockReturnValue([{}])
    resize([], {} as ResizeObserver)
    expect(card.focus).toHaveBeenCalledOnce()
  }
  finally {
    scope.stop()
  }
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
    const ownerDocument = Object.assign(new EventTarget(), { activeElement: control.element, defaultView: null })
    Object.assign(control.element, { ownerDocument })
    sectionList.value = {
      contains: (element: HTMLElement) => element === control.element,
      ownerDocument,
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
  const documentEvents = Object.assign(new EventTarget(), { activeElement: activeSection.element as HTMLElement | null })
  const scope = effectScope()
  const { sectionList, compactReturn } = scope.run(() => useEditorSectionReturn(ref('server')))!
  try {
    sectionList.value = {
      contains: (element: HTMLElement) => element === activeSection.element,
      querySelector: () => activeSection.element,
      ownerDocument: documentEvents,
    } as unknown as HTMLElement
    compactReturn.value = back.element as HTMLAnchorElement
    await nextTick()
    const resize = await layoutChanged.promise
    const focus = (type: string, target: HTMLElement) => {
      const event = new Event(type)
      Object.defineProperty(event, 'target', { value: target })
      documentEvents.activeElement = type === 'focusin' ? target : null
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

it('routes workspace chords to each section and the visible Fil control', () => {
  expect(['r', 'u', 's', 'a', 'p', 'f'].map(workspaceShortcutDestination)).toEqual(['/rules', undefined, '/settings', '/agents', '/projects', '/'])
  expect(workspaceShortcutDestination('x')).toBeUndefined()
  const hidden = focusTarget(false)
  const filter = focusTarget()
  const main = {
    ownerDocument: { querySelectorAll: () => [hidden.element, filter.element] },
  } as unknown as HTMLElement

  focusNavigationDestination(main, workspaceShortcutDestination('f')!)
  expect(filter.focus).toHaveBeenCalledOnce()
  expect(hidden.focus).not.toHaveBeenCalled()
})

it('reveals the focused editor control when content grows around it until the person scrolls', async () => {
  const observers: { callback: ResizeObserverCallback, targets: Element[] }[] = []
  vi.stubGlobal('ResizeObserver', class {
    targets: Element[] = []
    constructor(callback: ResizeObserverCallback) {
      observers.push({ callback, targets: this.targets })
    }

    observe = vi.fn((target: Element) => this.targets.push(target))
    disconnect = vi.fn()
  })

  const view = new EventTarget()
  const document = Object.assign(new EventTarget(), {
    activeElement: null as Element | null,
    body: {},
    documentElement: { clientWidth: 640, clientHeight: 700 },
    defaultView: view,
  })
  const control = focusTarget()
  const button = { matches: (selector: string) => selector.startsWith('button'), closest: () => null }
  const text = { matches: () => false, closest: () => null }
  const sidebar = { matches: () => false, closest: () => null }
  const inPage = new Set<unknown>([control.element, button, text])
  const page = { parentElement: document.body, contains: (node: unknown) => inPage.has(node) } as unknown as HTMLElement
  Object.assign(control.element, {
    ownerDocument: { ...document, defaultView: { getComputedStyle: () => ({ overflowX: 'visible', overflowY: 'visible' }) } },
    parentElement: null,
    getBoundingClientRect: vi.fn(() => ({
      left: 20,
      right: 600,
      top: 654,
      bottom: 711,
    })),
  })
  const editor = markRaw({
    contains: (element: Element) => element === control.element,
    closest: (selector: string) => selector === '.page' ? page : null,
    parentElement: page,
  } as unknown as HTMLElement)
  const scope = effectScope()
  const { sectionList, editorRoot } = scope.run(() => useEditorSectionReturn(ref()))!
  try {
    sectionList.value = { ownerDocument: document, contains: () => false, querySelector: () => null } as unknown as HTMLElement
    editorRoot.value = editor
    await nextTick()
    const content = observers.find(observer => observer.targets.includes(editor))!
    expect(content.targets).toEqual([editor, page])
    const grow = () => content.callback([], {} as ResizeObserver)
    const dispatch = (type: string, target: unknown, init: object = {}) => {
      const event = Object.assign(new Event(type), init)
      Object.defineProperty(event, 'target', { value: target })
      document.dispatchEvent(event)
    }

    document.activeElement = control.element
    dispatch('focusin', control.element)
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(1)

    // Scrolling the sidebar leaves the page where it was.
    dispatch('wheel', sidebar)
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(2)

    dispatch('wheel', control.element)
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(2)

    // Coming back to the window refocuses the same control.
    view.dispatchEvent(new Event('blur'))
    dispatch('focusin', control.element)
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(2)

    // Pressing it after coming back to the window follows it again.
    view.dispatchEvent(new Event('blur'))
    dispatch('pointerdown', text)
    dispatch('focusin', control.element)
    dispatch('keydown', control.element, { key: 'Tab' })
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(3)

    dispatch('keydown', button, { key: ' ' })
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(4)

    const checkbox = { matches: (selector: string) => selector.includes('input[type="checkbox"]'), closest: () => null }
    const range = { matches: (selector: string) => selector.startsWith('input[type="range"]'), closest: () => null }
    inPage.add(checkbox)
    inPage.add(range)
    dispatch('keydown', checkbox, { key: ' ' })
    dispatch('keydown', range, { key: 'ArrowUp' })
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(5)

    dispatch('keydown', control.element, { key: 'Home' })
    grow()
    expect(control.scrollIntoView).toHaveBeenCalledTimes(5)

    const field = focusTarget()
    Object.assign(field.element, { matches: (selector: string) => selector.startsWith('textarea') })
    editor.contains = () => true
    document.activeElement = field.element
    dispatch('focusin', field.element)
    grow()
    expect(field.scrollIntoView).not.toHaveBeenCalled()
  }
  finally {
    scope.stop()
  }
})

it('can treat the scroll padding of a scroll container as hidden', () => {
  const scroller = {
    parentElement: null,
    clientLeft: 0,
    clientTop: 0,
    clientWidth: 640,
    clientHeight: 700,
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
  }
  const style = {
    overflowX: 'auto',
    overflowY: 'auto',
    scrollPaddingTop: '0px',
    scrollPaddingBottom: '80px',
    scrollPaddingLeft: 'auto',
    scrollPaddingRight: 'auto',
  }
  const target = {
    parentElement: scroller,
    ownerDocument: { defaultView: { getComputedStyle: () => style }, documentElement: { clientWidth: 640, clientHeight: 700 } },
    getBoundingClientRect: () => ({
      left: 20,
      right: 600,
      top: 600,
      bottom: 650,
    }),
  } as unknown as Element

  expect(focusIsClipped(target)).toBe(false)
  expect(focusIsClipped(target, { scrollPadding: true })).toBe(true)
})
