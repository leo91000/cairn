import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { saveBeaconOAuthReturn, takeBeaconOAuthReturn } from '../src/beacon-oauth-return'

function storage() {
  const entries = new Map<string, string>()
  return {
    get length() { return entries.size },
    key: (index: number) => [...entries.keys()][index] ?? null,
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => entries.set(key, value),
    removeItem: (key: string) => entries.delete(key),
  }
}

function tab(full: boolean) {
  const session = storage()
  if (full)
    vi.spyOn(session, 'setItem').mockImplementation(() => { throw new DOMException('Storage full', 'QuotaExceededError') })
  return session
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it.each([false, true])('consumes only the OAuth attempt that returned, even with concurrent tabs (session quota: %s)', (full) => {
  vi.stubGlobal('localStorage', storage())
  const tabs = [tab(full), tab(full)]
  const ids = [crypto.randomUUID(), crypto.randomUUID()]
  const paths = ['first', 'second'].map(chat =>
    `/installations/quiet-cedar/chats/${chat}?cairn_legacy_draft_handoff=${crypto.randomUUID()}`)

  for (const [index, session] of tabs.entries()) {
    vi.stubGlobal('sessionStorage', session)
    saveBeaconOAuthReturn(ids[index]!, paths[index]!)
  }

  expect(localStorage.length).toBe(full ? 2 : 0)
  expect(takeBeaconOAuthReturn(null)).toBeUndefined()
  expect(takeBeaconOAuthReturn(crypto.randomUUID())).toBeUndefined()
  for (const [index, session] of tabs.entries()) {
    vi.stubGlobal('sessionStorage', session)
    expect(takeBeaconOAuthReturn(ids[index]!)).toBe(paths[index])
    expect(takeBeaconOAuthReturn(ids[index]!)).toBeUndefined()
  }

  expect(localStorage.length + tabs[0]!.length + tabs[1]!.length).toBe(0)
})

it('discards an expired OAuth fallback', () => {
  vi.useFakeTimers()
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', tab(true))
  const id = crypto.randomUUID()
  saveBeaconOAuthReturn(id, '/installations/quiet-cedar/chats')
  expect(localStorage.length).toBe(1)

  vi.advanceTimersByTime(5 * 60 * 1000)
  expect(takeBeaconOAuthReturn(id)).toBeUndefined()
  expect(localStorage.length).toBe(0)
})
