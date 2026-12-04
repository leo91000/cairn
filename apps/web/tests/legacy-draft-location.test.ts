import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { captureLegacyDraft, forwardLegacyDraft, takeLegacyDraft } from '../src/legacy-draft-location'

afterEach(() => vi.unstubAllGlobals())

it('strips legacy draft text before the app starts and delivers it once to the original composer', () => {
  const path = '/installations/quiet-cedar/chats/bright-otter'
  const state = { position: 2 }
  const replaceState = vi.fn()
  vi.stubGlobal('window', {
    location: new URL(`https://cairn.test${path}?agent=research&draft=private%20draft&draft=duplicate#reply`),
    history: { state, replaceState },
  })

  captureLegacyDraft()
  expect(replaceState).toHaveBeenCalledWith(state, '', `https://cairn.test${path}?agent=research#reply`)
  expect(takeLegacyDraft(path)).toBe('private draft')
  expect(takeLegacyDraft(path)).toBeUndefined()
})

it('only sends the origin as the referrer for Beacon account requests', async () => {
  const { beaconAccountFetch } = await import('../src/beacon-account-fetch')
  const fetch = vi.fn().mockResolvedValue(new Response())
  vi.stubGlobal('fetch', fetch)

  await beaconAccountFetch('/api/account/session', { credentials: 'same-origin' })

  expect(fetch).toHaveBeenCalledWith('/api/account/session', {
    credentials: 'same-origin',
    referrerPolicy: 'origin',
  })
})

it.each([false, true])('hands a stripped legacy draft to a canonical URL across origins: %j', (crossOrigin) => {
  const source = new URL('https://cairn.test/installations/uuid/chats?draft=Example#reply')
  const target = new URL(crossOrigin ? 'https://quiet-cedar.cairn.test/chats#reply' : 'https://cairn.test/installations/quiet-cedar/chats#reply')
  const entries = new Map<string, string>()
  const replaceState = vi.fn()
  vi.stubGlobal('sessionStorage', {
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => entries.set(key, value),
    removeItem: (key: string) => entries.delete(key),
  })
  vi.stubGlobal('window', { location: source, history: { state: null, replaceState } })
  captureLegacyDraft()
  forwardLegacyDraft(target)
  expect(target.search).toBe('')
  expect(target.hash).toBe(crossOrigin ? '#cairn_legacy_draft=Example&hash=%23reply' : '#reply')
  expect(entries.size).toBe(crossOrigin ? 0 : 1)

  vi.stubGlobal('window', { location: target, history: { state: null, replaceState } })
  captureLegacyDraft()
  expect(takeLegacyDraft(target.pathname)).toBe('Example')
  expect(takeLegacyDraft(target.pathname)).toBeUndefined()
  expect(entries.size).toBe(0)
  if (crossOrigin)
    expect(replaceState).toHaveBeenLastCalledWith(null, '', 'https://quiet-cedar.cairn.test/chats#reply')
})
