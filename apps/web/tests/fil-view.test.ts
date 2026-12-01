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

  it('merges section toggles with changes written by another tab and syncs on storage events', async () => {
    const browser = installBrowserStub()
    const mod = await import('../src/fil-view')
    expect(mod.collapsedFilSections.value).toEqual(['recent'])

    // Tab A expands Recent in shared storage while Tab B still holds ['recent'].
    browser.store.set('cairn.fil.collapsed', JSON.stringify([]))

    // Tab B collapses Running: it must preserve Tab A's expansion of Recent.
    mod.toggleFilSection('running')
    expect(mod.collapsedFilSections.value).toEqual(['running'])
    expect(JSON.parse(browser.store.get('cairn.fil.collapsed') ?? 'null')).toEqual(['running'])

    // Another tab updates storage and fires a storage event.
    browser.store.set('cairn.fil.collapsed', JSON.stringify(['waiting', 'recent']))
    browser.emitStorage('cairn.fil.collapsed')
    expect(mod.collapsedFilSections.value).toEqual(['waiting', 'recent'])
  })

  it('resets shared filter, search toggle and scroll position', async () => {
    installBrowserStub()
    const mod = await import('../src/fil-view')
    mod.filFilter.value = 'sensitive query'
    mod.filSearchOpen.value = true
    mod.filScrollTop.value = 240

    mod.resetFilView()
    expect(mod.filFilter.value).toBe('')
    expect(mod.filSearchOpen.value).toBe(false)
    expect(mod.filScrollTop.value).toBe(0)
  })
})
