import type { EffectScope } from 'vue'
import type { GithubLinks } from '../../../packages/contracts/generated/typescript/GithubLinks'
import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope } from 'vue'
import { analytics } from '../src/analytics'
import { api } from '../src/api'
import {
  githubChoices,
  githubEventNames,
  githubItemUrl,
  githubKey,
  githubLookup,
  githubTarget,
} from '../src/github-follow'
import { useGithubLinks } from '../src/use-github-links'

vi.mock('../src/api', () => ({ api: vi.fn() }))
vi.mock('../src/analytics', () => ({ analytics: { track: vi.fn() } }))

let scope: EffectScope
beforeEach(() => {
  scope = effectScope()
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }))
  vi.useFakeTimers()
})
afterEach(() => {
  scope.stop()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.resetAllMocks()
})

const target = {
  chatId: 'chat',
  projectId: 'project',
  repository: 'acme/repo',
  number: 42,
  kind: 'pull',
}
const link = {
  ...target,
  status: 'open',
  observedAt: 1,
  unavailable: false,
  blocking: [],
  alerts: [],
  events: [],
}
const data: GithubLinks = { projects: [], links: [link] }

it('accepts repository-qualified PR and issue lookups and only opens GitHub item URLs', () => {
  for (const raw of ['acme/repo#42', 'https://github.com/acme/repo/pull/42', ' https://github.com/acme/repo/issues/42/ '])
    expect(githubLookup(raw)).toEqual({ repository: 'acme/repo', number: 42 })
  for (const value of ['#42', 'repo#42', '../repo#4', 'org/..#7', 'x/r#0', 'x/r#2147483648', 'x/r#1.2', 'https://other.invalid/a/b/pull/1', 'https://github.com/a/b/issues/1?x=y'])
    expect(githubLookup(value)).toBeUndefined()
  expect(githubItemUrl('org/repo', 'pull', 42)).toBe('https://github.com/org/repo/pull/42')
  expect(githubItemUrl('org/repo', 'issue', 42)).toBe('https://github.com/org/repo/issues/42')
  expect(githubItemUrl('org/repo', 'issue', '42')).toBeUndefined()
  expect(githubItemUrl('org/repo', '../compare', 42)).toBeUndefined()
  expect(githubKey({ ...target, projectId: 'other' })).not.toBe(githubKey(target))
})

it('tracks observations separately when the same project changes repository', async () => {
  const previous = { ...link, repository: 'acme/previous', unavailable: true }
  const both = { ...data, links: [previous, link] }
  vi.mocked(api).mockResolvedValueOnce(both).mockResolvedValueOnce(both)
  const panel = scope.run(() => useGithubLinks({ chatId: target.chatId }))!
  await vi.advanceTimersByTimeAsync(0)

  expect(githubTarget(link)).toEqual(target)
  expect(await panel.change({ ...githubTarget(link), action: 'refresh' })).toBe(true)
  expect(panel.refreshing.value.has(githubKey(previous))).toBe(false)
  expect(panel.refreshing.value.has(githubKey({ ...target, repository: 'ACME/Repo' }))).toBe(true)
})

it('offers only meaningful events for each kind', () => {
  expect(githubChoices('issue').map(([key]) => key)).toEqual(['comments', 'closed', 'reopened'])
  expect(githubChoices('pull').map(([key]) => key)).toEqual(['comments', 'reviews', 'failures', 'success', 'conflicts', 'approval_required', 'queue', 'merged', 'closed'])
  expect(githubEventNames(['failures', 'closed', 'unknown_state'])).toBe('Required checks failed or cancelled · Closed · unknown state')
})

it('keeps stale reads from restoring removed links and sends only counts and enums to analytics', async () => {
  const request = Promise.withResolvers<GithubLinks>()
  vi.mocked(api).mockReturnValueOnce(request.promise).mockResolvedValueOnce({ projects: [], links: [] })
  const panel = scope.run(() => useGithubLinks({ chatId: target.chatId }))!
  expect(await panel.change({ ...target, action: 'unlink' })).toBe(true)
  request.resolve(data)
  await request.promise
  expect(panel.result.value?.links).toEqual([])
  expect(analytics.track).toHaveBeenCalledWith('github_link_updated', {
    action: 'unlink',
    kind: 'pull',
    success: true,
    event_count: 0,
  })
})

it('checks pending observations again, stops on unavailability and suspends in the background', async () => {
  vi.mocked(api).mockResolvedValueOnce(data).mockResolvedValueOnce(data).mockResolvedValueOnce({ ...data, links: [{ ...link, unavailable: true }] }).mockResolvedValueOnce(data)
  const panel = scope.run(() => useGithubLinks({ chatId: target.chatId }))!
  await vi.advanceTimersByTimeAsync(0)
  expect(await panel.change({ ...target, action: 'refresh' })).toBe(true)
  expect(panel.refreshing.value.has(githubKey(target))).toBe(true)
  await vi.advanceTimersByTimeAsync(3000)
  expect(panel.refreshing.value.size).toBe(0)
  expect(panel.result.value?.links[0].unavailable).toBe(true)
  Object.assign(document, { hidden: true })
  await vi.advanceTimersByTimeAsync(60000)
  expect(api).toHaveBeenCalledTimes(3)
  Object.assign(document, { hidden: false })
  document.dispatchEvent(new Event('visibilitychange'))
  await vi.advanceTimersByTimeAsync(0)
  expect(panel.result.value?.links[0].unavailable).toBe(false)
  scope.stop()
  await vi.advanceTimersByTimeAsync(60000)
  expect(api).toHaveBeenCalledTimes(4)
})

it('refreshes only the personal inbox on dismissal without changing read marks', async () => {
  vi.mocked(api).mockResolvedValueOnce({ ...data, links: [{ ...link, alerts: ['conflicts'] }] }).mockResolvedValueOnce(data).mockResolvedValueOnce({ ...data, links: [] })
  const inbox = scope.run(() => useGithubLinks({ alertsOnly: true }))!
  await vi.advanceTimersByTimeAsync(0)
  expect(inbox.result.value?.links[0].alerts).toEqual(['conflicts'])
  expect(await inbox.change({ ...target, action: 'ack' })).toBe(true)
  await vi.advanceTimersByTimeAsync(0)
  expect(inbox.result.value?.links).toEqual([])
  expect(vi.mocked(api).mock.calls.map(([url]) => url)).toEqual(['/github-links?alertsOnly=true', '/chats/chat/github-links', '/github-links?alertsOnly=true'])
})

it('keeps a retry pending after an outage until the next successful read', async () => {
  const unknown = { ...link, observedAt: undefined, status: 'unknown' }
  const pending = { ...data, links: [unknown] }
  vi.mocked(api)
    .mockResolvedValueOnce({ ...data, links: [{ ...unknown, unavailable: true }] })
    .mockResolvedValueOnce(pending)
    .mockResolvedValueOnce(pending)
    .mockResolvedValueOnce(data)
  const panel = scope.run(() => useGithubLinks({ chatId: target.chatId }))!
  await vi.advanceTimersByTimeAsync(0)
  expect(panel.result.value?.links[0].unavailable).toBe(true)
  expect(await panel.change({ ...target, action: 'refresh' })).toBe(true)
  await vi.advanceTimersByTimeAsync(3000)
  expect(panel.refreshing.value.has(githubKey(target))).toBe(true)
  await vi.advanceTimersByTimeAsync(3000)
  expect(panel.refreshing.value.size).toBe(0)
  expect(panel.result.value?.links[0].observedAt).toBe(1)
})
