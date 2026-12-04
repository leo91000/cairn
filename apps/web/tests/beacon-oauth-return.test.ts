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
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => entries.set(key, value),
    removeItem: (key: string) => entries.delete(key),
  }
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it.each([false, true])('consumes an opaque OAuth return path once (session quota: %s)', (full) => {
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', storage())
  if (full)
    vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('Storage full', 'QuotaExceededError') })

  const path = '/installations/quiet-cedar/chats?cairn_legacy_draft_handoff=12345678-1234-1234-1234-123456789abc'
  saveBeaconOAuthReturn(path)
  expect(localStorage.length).toBe(Number(full))
  expect(takeBeaconOAuthReturn()).toBe(path)
  expect(localStorage.length + sessionStorage.length).toBe(0)
  expect(takeBeaconOAuthReturn()).toBeUndefined()
})

it('discards an expired OAuth fallback', () => {
  vi.useFakeTimers()
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', storage())
  vi.spyOn(sessionStorage, 'setItem').mockImplementation(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })
  saveBeaconOAuthReturn('/installations/quiet-cedar/chats')
  expect(localStorage.length).toBe(1)

  vi.advanceTimersByTime(5 * 60 * 1000)
  expect(takeBeaconOAuthReturn()).toBeUndefined()
  expect(localStorage.length).toBe(0)
})
