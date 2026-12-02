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

  it('describes the reconnect status with or without a rendered preview', async () => {
    installBrowserStub()
    const { filRowDescription } = await import('../src/fil-view')
    const reconnect = { kind: 'reconnect', subtitle: 'Codex account needed' } as FilItem
    expect(filRowDescription('row-1', reconnect, false)).toBe('row-1-status')

    const finished = { kind: 'unread', finished: true, preview: 'The result' } as FilItem
    expect(filRowDescription('row-2', finished, true, 'fil-preview')).toBe('row-2-unread row-2-status fil-preview')
  })

  it('references only rendered row metadata and includes a nested row status once', async () => {
    installBrowserStub()
    const { filRowDescription } = await import('../src/fil-view')
    const waiting = {
      kind: 'waiting',
      requester: { title: 'Parent' },
      originRule: { ruleName: 'Check results' },
      wakeAt: 0,
    } as FilItem
    expect(filRowDescription('row', waiting, false)).toBe('row-status row-requester row-origin row-wait')
    expect(filRowDescription('row', waiting, true)).toBe('row-status row-origin row-wait')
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
