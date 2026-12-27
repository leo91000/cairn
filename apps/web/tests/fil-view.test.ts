import type { FilItem } from '../src/signal'
import {
  afterEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'

function installBrowserStub(initial: Record<string, string> = {}) {
  const store = new Map(Object.entries(initial))
  const listeners = new Set<(event: { key: string | null }) => void>()
  const localStorage = {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => { store.set(key, value) },
    removeItem: (key: string) => { store.delete(key) },
    clear: () => { store.clear() },
  }
  const windowStub = {
    addEventListener: (type: string, listener: (event: { key: string | null }) => void) => {
      if (type === 'storage')
        listeners.add(listener)
    },
    removeEventListener: (type: string, listener: (event: { key: string | null }) => void) => {
      if (type === 'storage')
        listeners.delete(listener)
    },
  }
  vi.stubGlobal('localStorage', localStorage)
  vi.stubGlobal('window', windowStub)
  return {
    store,
    emitStorage: (key: string | null) => {
      for (const listener of listeners)
        listener({ key })
    },
  }
}

describe('fil-view', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.resetModules()
  })

  it('chooses a fully visible enabled row or toggle for a scrolled-away menu', async () => {
    const { visibleFilMenuControl } = await import('../src/fil-view')
    const documentElement = { clientWidth: 720, clientHeight: 320 }
    const scroller = {
      parentElement: documentElement,
      clientTop: 1,
      clientLeft: 1,
      clientHeight: 238,
      clientWidth: 258,
      getBoundingClientRect: () => ({ top: 40, left: 0 }),
    }
    const ownerDocument = {
      documentElement,
      defaultView: { getComputedStyle: () => ({ overflowX: 'auto', overflowY: 'auto' }) },
    }
    const control = (top: number, bottom: number, disabled = false) => ({
      disabled,
      ownerDocument,
      parentElement: scroller,
      getClientRects: () => [{}],
      getBoundingClientRect: () => ({
        top,
        bottom,
        left: 8,
        right: 250,
      }),
    })
    const disabled = control(44, 60, true)
    const above = control(20, 33)
    const clipped = control(30, 65)
    const visible = control(65, 110)
    const below = control(280, 300)
    const querySelectorAll = vi.fn(() => [above, clipped, disabled, visible, below])
    const list = { querySelectorAll } as unknown as HTMLElement

    expect(visibleFilMenuControl(list)).toBe(visible)
    querySelectorAll.mockReturnValue([above, clipped, disabled, below])
    expect(visibleFilMenuControl(list)).toBeUndefined()
  })

  it('retains the gap above the first visible Fil row when a section heading is clipped', async () => {
    const { captureFilScrollAnchor } = await import('../src/fil-view')

    expect(captureFilScrollAnchor('above', 100, { top: 55, bottom: 100 })).toBeUndefined()
    expect(captureFilScrollAnchor('below-heading', 100, { top: 119, bottom: 171 })).toEqual({ key: 'below-heading', offset: -19 })
    expect(captureFilScrollAnchor('clipped-row', 100, { top: 89, bottom: 141 })).toEqual({ key: 'clipped-row', offset: 11 })
  })

  it('scopes the open-conversation shortcut to the main pane or document focus', async () => {
    const { canReadOpenConversation } = await import('../src/fil-view')
    const target = (inMain = false, inDialog = false) => ({
      closest: (selector: string) => selector === 'main' ? inMain : inDialog,
      ownerDocument: document,
    }) as unknown as HTMLElement
    vi.stubGlobal('document', {})
    Object.assign(document, { body: target(), documentElement: target() })

    expect(canReadOpenConversation(document.body, false)).toBe(true)
    expect(canReadOpenConversation(document.documentElement, false)).toBe(true)
    expect(canReadOpenConversation(document.body, true)).toBe(false)
    expect(canReadOpenConversation(document.documentElement, true)).toBe(false)
    expect(canReadOpenConversation(target(true), true)).toBe(true)
    expect(canReadOpenConversation(target(true, true), false)).toBe(false)
    expect(canReadOpenConversation(target(), false)).toBe(false)
  })

  it('places a Fil preview on the side with more room and clamps it to the viewport', async () => {
    const { filPreviewPlacement } = await import('../src/fil-view')

    expect(filPreviewPlacement({ top: 393, bottom: 446, right: 308 }, 320, 600)).toEqual({
      bottom: 211,
      left: 8,
      maxHeight: 381,
      width: 304,
    })
    expect(filPreviewPlacement({ top: 72, bottom: 128, right: 252 }, 1024, 600)).toEqual({
      top: 132,
      left: 264,
      maxHeight: 460,
      width: 320,
    })
    expect(filPreviewPlacement({ top: 96, bottom: 166, right: 308 }, 320, 240)).toBeUndefined()
  })

  it('keeps a hovered preview clear of the row above it that has keyboard focus', async () => {
    const { filPreviewPlacement } = await import('../src/fil-view')
    const row = { top: 393, bottom: 446, right: 308 }
    const focused = {
      top: 340,
      bottom: 393,
      left: 12,
      right: 308,
    }
    expect(filPreviewPlacement(row, 320, 600, focused)).toEqual({
      bottom: 264,
      left: 8,
      maxHeight: 328,
      width: 304,
    })
    expect(filPreviewPlacement(row, 320, 500, { ...focused, top: 100 })).toBeUndefined()
    expect(filPreviewPlacement(row, 1024, 600, focused)).toEqual(filPreviewPlacement(row, 1024, 600))
  })

  it('scopes letter navigation to the Fil or unclaimed focus on its home page', async () => {
    const { canNavigateFilRows } = await import('../src/fil-view')
    const row = {} as HTMLElement
    const schedule = {} as HTMLElement
    const body = {} as HTMLElement
    const root = {} as HTMLElement
    const document = { body, documentElement: root } as Document
    const fil = { contains: (element: HTMLElement) => element === row, ownerDocument: document } as HTMLElement

    expect(canNavigateFilRows(fil, row, '/rules')).toBe(true)
    expect(canNavigateFilRows(fil, schedule, '/rules')).toBe(false)
    expect(canNavigateFilRows(fil, schedule, '/')).toBe(false)
    expect(canNavigateFilRows(fil, body, '/rules')).toBe(false)
    expect(canNavigateFilRows(fil, body, '/')).toBe(true)
    expect(canNavigateFilRows(fil, root, '/')).toBe(true)
  })

  it.each(['j', 'k', 'Enter'])('applies the same Fil and route scope to %s', async (key) => {
    const { filRowShortcut } = await import('../src/fil-view')
    const body = { closest: () => null } as unknown as HTMLElement
    const blankFil = { closest: () => null } as unknown as HTMLElement
    const button = { closest: () => button } as unknown as HTMLElement
    const fil = {
      contains: (target: HTMLElement) => target === blankFil || target === button,
      ownerDocument: { body },
    } as unknown as HTMLElement

    for (const route of ['/rules', '/runs', '/settings'])
      expect(filRowShortcut(key, fil, body, route)).toBeUndefined()
    expect(filRowShortcut(key, fil, body, '/')).toBe(key)
    expect(filRowShortcut(key, fil, blankFil, '/rules')).toBe(key)
    expect(filRowShortcut(key, fil, button, '/rules')).toBe(key === 'Enter' ? undefined : key)
  })

  it('uses the focused main control as an obstacle for a narrow desktop preview', async () => {
    const { filPreviewFocusBounds, filPreviewPlacement } = await import('../src/fil-view')
    const filterBounds = {
      left: 290,
      right: 365,
      top: 100,
      bottom: 136,
      width: 75,
      height: 36,
    }
    const filter = { getBoundingClientRect: () => filterBounds }
    const ownerDocument = { activeElement: filter, body: {} }
    const trigger = { ownerDocument } as unknown as HTMLElement
    const row = { right: 250, top: 220, bottom: 273 }

    const focused = filPreviewFocusBounds(trigger, 720, 320)
    expect(focused).toBe(filterBounds)
    expect(filPreviewPlacement(row, 720, 320, focused)).toEqual({
      left: 369,
      width: 320,
      maxHeight: 208,
      bottom: 104,
    })
    expect(filPreviewPlacement(row, 640, 320, focused)).toBeUndefined()
    expect(filPreviewFocusBounds(trigger, 720, 100)).toBeUndefined()
    Object.assign(ownerDocument, { activeElement: trigger })
    expect(filPreviewFocusBounds(trigger, 720, 320)).toBeUndefined()
  })

  it('keeps a pending preview on scroll while its focused button remains fully visible', async () => {
    const { keepFilPreviewOnScroll } = await import('../src/fil-view')
    const bounds = {
      top: 120,
      bottom: 174,
      left: 10,
      right: 250,
    }
    const target = { getBoundingClientRect: () => bounds } as HTMLElement
    const ownerDocument = { activeElement: target }
    const scroller = {
      getBoundingClientRect: () => ({
        top: 90,
        bottom: 491,
        left: 0,
        right: 270,
      }),
      clientTop: 1,
      clientHeight: 400,
      ownerDocument,
    } as unknown as HTMLElement

    expect(keepFilPreviewOnScroll(target, scroller)).toBe(true)
    bounds.top = 89
    expect(keepFilPreviewOnScroll(target, scroller, { x: 100, y: 120 })).toBe(false)
    bounds.top = 120
    expect(keepFilPreviewOnScroll({ ...target }, scroller)).toBe(false)
    const hovered = { ...target }
    expect(keepFilPreviewOnScroll(hovered, scroller, { x: 100, y: 140 })).toBe(true)
    expect(keepFilPreviewOnScroll(hovered, scroller, { x: 100, y: 190 })).toBe(false)
    const card = {
      top: 180,
      bottom: 300,
      left: 260,
      right: 580,
    } as DOMRect
    expect(keepFilPreviewOnScroll(hovered, scroller, { x: 300, y: 190 }, card)).toBe(true)
  })

  it('detects a focused Run history link scrolling underneath an open preview', async () => {
    const { filPreviewCoversFocus } = await import('../src/fil-view')
    const link = {
      left: 310,
      right: 475,
      top: 278,
      bottom: 298,
      width: 165,
      height: 20,
    }
    const trigger = {
      ownerDocument: { activeElement: { getBoundingClientRect: () => link } },
    } as HTMLElement
    const card = {
      left: 275,
      right: 595,
      top: 310,
      bottom: 485,
    }

    expect(filPreviewCoversFocus(card, trigger, 1100, 844)).toBe(false)
    link.top += 40
    link.bottom += 40
    expect(filPreviewCoversFocus(card, trigger, 1100, 844)).toBe(true)
    expect(filPreviewCoversFocus({ ...card, top: 350 }, trigger, 1100, 844)).toBe(false)
  })

  it('keeps a preview for actions in its own row or pointer coordinates on the card', async () => {
    class TestNode {}

    vi.stubGlobal('Node', TestNode)
    const { filPreviewOwnsFocus, filPreviewContainsPoint } = await import('../src/fil-view')
    const action = new TestNode()
    const nextRow = new TestNode()
    const row = { contains: (node: TestNode) => node === action }
    const trigger = { closest: () => row } as unknown as HTMLElement
    const card = {
      left: 8,
      right: 312,
      top: 200,
      bottom: 348,
    } as DOMRect

    expect(filPreviewOwnsFocus(trigger, action as Node)).toBe(true)
    expect(filPreviewOwnsFocus(trigger, nextRow as Node)).toBe(false)
    expect(filPreviewOwnsFocus(trigger, null)).toBe(false)
    expect(filPreviewContainsPoint(card, 150, 280)).toBe(true)
    expect(filPreviewContainsPoint(card, 150, 350)).toBe(false)
    expect(filPreviewContainsPoint(undefined, 150, 280)).toBe(false)
  })

  it.each([
    { control: 'row', viewport: 'shared' },
    { control: 'section toggle', viewport: 'list' },
    { control: 'filter', viewport: 'host' },
  ])('reveals the focused $control when the $viewport Fil viewport shrinks', async ({ control, viewport }) => {
    const { revealFocusedFilControl } = await import('../src/fil-view')

    class Target {
      getClientRects = () => [{}]
      getBoundingClientRect = () => ({ top: 330, bottom: 367 })
      closest = () => null
      scrollIntoView = vi.fn()
    }

    vi.stubGlobal('HTMLElement', Target)
    vi.stubGlobal('getComputedStyle', () => ({ scrollPaddingTop: '0px', scrollPaddingBottom: '0px' }))
    const active = new Target()
    const fil = { ownerDocument: { activeElement: active }, contains: () => true } as unknown as HTMLElement
    const list = { contains: () => control !== 'filter' } as unknown as HTMLElement
    const scroller = {
      contains: () => true,
      getBoundingClientRect: () => ({ top: 0 }),
      clientTop: 0,
      clientHeight: 463,
    } as unknown as HTMLElement

    const host = viewport === 'shared' ? scroller : { ...scroller, clientHeight: 520 }

    revealFocusedFilControl(fil, list, scroller, host)
    expect(active.scrollIntoView).not.toHaveBeenCalled()
    Object.assign(viewport === 'host' ? host : scroller, { clientHeight: 263 })
    revealFocusedFilControl(fil, list, scroller, host)
    expect(active.scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest' })
  })

  it('reveals retained Fil focus only when it crosses the padded scroll viewport', async () => {
    const { revealFilFocus } = await import('../src/fil-view')
    const scroller = {
      clientTop: 1,
      clientHeight: 200,
      getBoundingClientRect: () => ({ top: 100 }),
    } as HTMLElement
    const scrollIntoView = vi.fn()
    const getBoundingClientRect = vi.fn(() => ({ top: 120, bottom: 220 }))
    const target = { getBoundingClientRect, scrollIntoView } as unknown as HTMLElement
    vi.stubGlobal('getComputedStyle', () => ({ scrollPaddingTop: '16px', scrollPaddingBottom: '48px' }))

    revealFilFocus(target, scroller)
    expect(scrollIntoView).not.toHaveBeenCalled()

    getBoundingClientRect.mockReturnValue({ top: 112, bottom: 150 })
    revealFilFocus(target, scroller)
    getBoundingClientRect.mockReturnValue({ top: 240, bottom: 290 })
    revealFilFocus(target, scroller)
    getBoundingClientRect.mockReturnValue({ top: 652, bottom: 700 })
    revealFilFocus(target, scroller)
    expect(scrollIntoView.mock.calls).toEqual(Array.from({ length: 3 }, () => [{ block: 'nearest' }]))
  })

  it.each([
    ['row action', 276, 300],
    ['collapsed Recent toggle', 686, 710],
    ['filter toggle', -36, -4],
  ])('reveals a retained %s when a live update leaves it outside the short sidebar', async (_, top, bottom) => {
    const { revealFilFocus } = await import('../src/fil-view')
    const scroller = {
      clientTop: 0,
      clientHeight: 263,
      getBoundingClientRect: () => ({ top: 0 }),
    } as HTMLElement
    const scrollIntoView = vi.fn()
    const target = { getBoundingClientRect: () => ({ top, bottom }), scrollIntoView } as unknown as HTMLElement
    vi.stubGlobal('getComputedStyle', () => ({ scrollPaddingTop: '0px', scrollPaddingBottom: '0px' }))

    revealFilFocus(target, scroller)

    expect(scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest' })
  })

  it('describes the reconnect status with or without a rendered preview', async () => {
    installBrowserStub()
    const { filRowDescription } = await import('../src/fil-view')
    const reconnect = { kind: 'reconnect', subtitle: 'Codex account needed' } as FilItem
    expect(filRowDescription('row-1', reconnect)).toBe('row-1-status')

    const finished = { kind: 'unread', finished: true, preview: 'The result' } as FilItem
    expect(filRowDescription('row-2', finished, 'fil-preview')).toBe('row-2-unread row-2-status fil-preview')
  })

  it('includes the requester in the descriptions of nested and separate delegated rows', async () => {
    installBrowserStub()
    const { filRowDescription } = await import('../src/fil-view')
    const { filThread } = await import('../src/signal')
    const parent = { chatId: 'parent', kind: 'running' } as FilItem
    const child = {
      chatId: 'child',
      kind: 'running',
      requester: { chatId: 'parent', title: 'Parent' },
      originRule: { ruleName: 'Check results' },
      wakeAt: 0,
    } as FilItem
    const nested = filThread([parent, child]).find(row => row.item === child)!
    const [separate] = filThread([child])
    expect(nested.nested).toBe(true)
    expect(separate?.nested).toBe(false)
    expect(filRowDescription('child', nested.item)).toBe('child-status child-requester child-origin child-wait')
    expect(filRowDescription('child', separate!.item)).toBe('child-status child-requester child-origin child-wait')
  })

  it('keeps an empty filter open while focus moves to its close button', async () => {
    class TestNode {}

    class TestElement extends TestNode {
      constructor(private inPalette: boolean) {
        super()
      }

      closest(selector: string) {
        return selector === '[data-command-palette]' && this.inPalette
      }
    }

    vi.stubGlobal('Node', TestNode)
    vi.stubGlobal('HTMLElement', TestElement)
    const { keepFilFilterOpen } = await import('../src/fil-view')
    const close = new TestNode() as Node
    const outside = new TestNode() as Node
    const group = { contains: (element: Node) => element === close } as HTMLElement

    expect(keepFilFilterOpen('', group, close)).toBe(true)
    expect(keepFilFilterOpen('', group, outside)).toBe(false)
    expect(keepFilFilterOpen('', group, null)).toBe(false)
    expect(keepFilFilterOpen('', group, new TestElement(true) as unknown as Node)).toBe(true)
    expect(keepFilFilterOpen('', group, new TestElement(false) as unknown as Node)).toBe(false)
    expect(keepFilFilterOpen('notes', group, outside)).toBe(true)
  })

  it('stores each section independently so concurrent tabs never overwrite each other', async () => {
    const browser = installBrowserStub({ 'cairn.fil.collapsed.waiting': '1', 'cairn.fil.collapsed.recent': '0' })
    const mod = await import('../src/fil-view')
    expect(mod.collapsedFilSections.value).toEqual(['waiting'])

    // Simulate concurrent tab A collapsing Unread while tab B collapses Running without overwriting each other.
    browser.store.set('cairn.fil.collapsed.unread', '1')
    mod.setFilSectionCollapsed('running', true)
    expect(mod.collapsedFilSections.value).toEqual(['unread', 'running', 'waiting'])
    expect(browser.store.get('cairn.fil.collapsed.unread')).toBe('1')
    expect(browser.store.get('cairn.fil.collapsed.running')).toBe('1')

    // Storage event for another tab's per-section key synchronizes immediately.
    browser.store.set('cairn.fil.collapsed.recent', '1')
    browser.emitStorage('cairn.fil.collapsed.recent')
    expect(mod.collapsedFilSections.value).toEqual(['unread', 'running', 'waiting', 'recent'])

    // Expanding via setFilSectionCollapsed persists so a subsequent toggle cannot re-fold it.
    mod.setFilSectionCollapsed('running', false)
    expect(mod.collapsedFilSections.value).not.toContain('running')
    expect(browser.store.get('cairn.fil.collapsed.running')).toBe('0')
    mod.toggleFilSection('waiting')
    expect(mod.collapsedFilSections.value).not.toContain('running')
  })

  it('keeps subsequent in-memory toggles when storage writes are blocked', async () => {
    const browser = installBrowserStub()
    localStorage.setItem = () => {
      throw new Error('QuotaExceededError')
    }

    const mod = await import('../src/fil-view')
    expect(mod.collapsedFilSections.value).toEqual(['recent'])

    mod.toggleFilSection('recent')
    expect(mod.collapsedFilSections.value).toEqual([])
    mod.toggleFilSection('waiting')
    expect(mod.collapsedFilSections.value).toEqual(['waiting'])
    expect(browser.store.size).toBe(0)
  })

  it('retains a failed section override after a separate section write succeeds', async () => {
    const browser = installBrowserStub({ 'cairn.fil.collapsed.recent': '1' })
    const originalSetItem = localStorage.setItem
    localStorage.setItem = (key: string, value: string) => {
      if (!browser.store.has(key))
        throw new Error('QuotaExceededError')
      originalSetItem(key, value)
    }

    const mod = await import('../src/fil-view')
    expect(mod.collapsedFilSections.value).toEqual(['recent'])

    // Creating a new key for Unread fails, so it stays collapsed in memory.
    mod.setFilSectionCollapsed('unread', true)
    expect(mod.collapsedFilSections.value).toEqual(['unread', 'recent'])

    // Updating the existing Recent key succeeds and must not discard Unread's in-memory override.
    mod.setFilSectionCollapsed('recent', false)
    expect(mod.collapsedFilSections.value).toEqual(['unread'])
    expect(browser.store.get('cairn.fil.collapsed.recent')).toBe('0')
  })

  it('restores a partial short-sidebar scroll before the Fil list without shifting the list on another layout', async () => {
    installBrowserStub()
    const { captureFilScrollOffset, restoredFilScrollTop } = await import('../src/fil-view')

    const partial = captureFilScrollOffset(120, 78)
    expect(partial).toEqual({ sidebarTop: 120 })
    expect(restoredFilScrollTop(partial, 0, 198)).toBe(120)
    expect(restoredFilScrollTop(partial, 0)).toBeUndefined()
    expect(captureFilScrollOffset(0, 198)).toBeNull()

    const intoList = captureFilScrollOffset(240, -42)
    expect(restoredFilScrollTop(intoList, 0, 198)).toBe(240)
    expect(restoredFilScrollTop(intoList, 0)).toBe(42)
    expect(restoredFilScrollTop(captureFilScrollOffset(42), 0, 198)).toBe(240)
  })

  it('resets shared filter, search toggle, focus/selection, scroll position and snooze draft', async () => {
    installBrowserStub()
    const mod = await import('../src/fil-view')
    mod.filFilter.value = 'sensitive query'
    mod.filProject.value = 'website'
    mod.filSearchOpen.value = true
    mod.filSearchFocused.value = true
    mod.filSearchSelection.value = { start: 0, end: 4, direction: 'backward' }
    mod.filScrollOffset.value = { sidebarTop: 120 }
    mod.filScrollAnchor.value = { key: 'chat:1', offset: 12 }
    mod.filFocusedControl.value = { key: 'chat:1', control: 'open' }
    mod.filSnoozeDate.value = '2099-05-01T10:30'
    mod.filSnoozing.value = { key: 'chat:1', chatId: '1' } as never

    mod.resetFilView()
    expect(mod.filFilter.value).toBe('')
    expect(mod.filProject.value).toBe('')
    expect(mod.filSearchOpen.value).toBe(false)
    expect(mod.filSearchFocused.value).toBe(false)
    expect(mod.filSearchSelection.value).toBeNull()
    expect(mod.filScrollOffset.value).toBeNull()
    expect(mod.filScrollAnchor.value).toBeNull()
    expect(mod.filFocusedControl.value).toBeNull()
    expect(mod.filSnoozing.value).toBeNull()
    expect(mod.filSnoozeDate.value).toBe('')
  })
})
