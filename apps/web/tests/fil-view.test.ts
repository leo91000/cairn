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

    vi.stubGlobal('Node', TestNode)
    const { keepFilFilterOpen } = await import('../src/fil-view')
    const close = new TestNode() as Node
    const outside = new TestNode() as Node
    const group = { contains: (element: Node) => element === close } as HTMLElement

    expect(keepFilFilterOpen('', group, close)).toBe(true)
    expect(keepFilFilterOpen('', group, outside)).toBe(false)
    expect(keepFilFilterOpen('', group, null)).toBe(false)
    expect(keepFilFilterOpen('notes', group, outside)).toBe(true)
  })

  it('stores each section independently so concurrent tabs never overwrite each other and migrates legacy arrays', async () => {
    const browser = installBrowserStub({ 'cairn.fil.collapsed': JSON.stringify(['waiting']) })
    const mod = await import('../src/fil-view')
    expect(mod.collapsedFilSections.value).toEqual(['waiting'])
    expect(browser.store.has('cairn.fil.collapsed')).toBe(false)
    expect(browser.store.get('cairn.fil.collapsed.waiting')).toBe('1')
    expect(browser.store.get('cairn.fil.collapsed.recent')).toBe('0')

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

  it('resets shared filter, search toggle, focus/selection, scroll position and snooze draft', async () => {
    installBrowserStub()
    const mod = await import('../src/fil-view')
    mod.filFilter.value = 'sensitive query'
    mod.filSearchOpen.value = true
    mod.filSearchFocused.value = true
    mod.filSearchSelection.value = { start: 0, end: 4, direction: 'backward' }
    mod.filScrollTop.value = 240
    mod.filScrollAnchor.value = { key: 'chat:1', offset: 12 }
    mod.filFocusedControl.value = { key: 'chat:1', control: 'open' }
    mod.filSnoozeDate.value = '2099-05-01T10:30'
    mod.filSnoozing.value = { key: 'chat:1', chatId: '1' } as never

    mod.resetFilView()
    expect(mod.filFilter.value).toBe('')
    expect(mod.filSearchOpen.value).toBe(false)
    expect(mod.filSearchFocused.value).toBe(false)
    expect(mod.filSearchSelection.value).toBeNull()
    expect(mod.filScrollTop.value).toBe(0)
    expect(mod.filScrollAnchor.value).toBeNull()
    expect(mod.filFocusedControl.value).toBeNull()
    expect(mod.filSnoozing.value).toBeNull()
    expect(mod.filSnoozeDate.value).toBe('')
  })
})
