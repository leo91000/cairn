import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { captureLegacyDraft, takeLegacyDraft } from '../src/legacy-draft-location'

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
