import type { SearchChatsInput } from '../../../packages/contracts/generated/typescript/SearchChatsInput'
import type { SearchHit } from '../../../packages/contracts/generated/typescript/SearchHit'
import type { FilItem } from '../src/signal'
import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope, nextTick, shallowRef } from 'vue'
import {
  conversationQueue,
  filteredConversations,
  matchingTitles,
  projectChoices,
  sameObservation,
} from '../src/conversation-organizer'
import { useConversationSearch } from '../src/conversation-search'

const mocks = vi.hoisted(() => ({ api: vi.fn(), apiOnce: vi.fn(), track: vi.fn() }))
vi.mock('../src/api', () => ({ api: mocks.api, apiOnce: mocks.apiOnce }))
vi.mock('../src/analytics', () => ({ analytics: { track: mocks.track } }))

function item(chatId: string, attrs: Partial<FilItem> = {}): FilItem {
  return {
    key: `chat:${chatId}`,
    title: chatId,
    subtitle: '',
    agent: 'Writer',
    agentKey: 'writer',
    kind: 'recent',
    project: null,
    chatId,
    at: 1,
    to: `/chats/${chatId}`,
    ...attrs,
  }
}

it('matches quoted phrases, folds whitespace and preserves accents in local titles', () => {
  const title = item('one', { title: 'Café: Migration\n sans   interruption' })
  const other = item('two', { title: 'Migration and Café' })
  expect(matchingTitles([title, other], '"migration SANS" CAFÉ')).toEqual([title])
  expect(matchingTitles([title, other], 'CAFE')).toEqual([])
  expect(matchingTitles([title, other], '"   "')).toEqual([])
  expect(matchingTitles([title, other], 'Café migration')).toEqual([title, other])
})

it('matches a prefix ending with Greek sigma and treats regex metacharacters literally', () => {
  const title = item('one', { title: 'ΣΥΣΤΗΜΑ [v1.0] C++' })
  expect(matchingTitles([title], 'ΣΥΣ')).toEqual([title])
  expect(matchingTitles([title], 'συς "[v1.0]" c++')).toEqual([title])
  expect(matchingTitles([title], 'v1.*')).toEqual([])
})

it('intersects group membership with project, agent and the visible list', () => {
  const a = item('a', { projectId: 'team' })
  const b = item('b', { projectId: 'team', agentKey: 'custom' })
  const c = item('c', { projectId: 'other' })
  const group = { id: 'release', name: 'Release', chatIds: ['a', 'c', 'deleted'] }
  expect(filteredConversations([a, b, c], '', '', group)).toEqual([a, c])
  expect(filteredConversations([a, b, c], 'team', 'writer', group)).toEqual([a])
  expect(filteredConversations([a, b, c], 'team', 'custom', group)).toEqual([])
})

it('offers retained chats from former projects without overriding current names', () => {
  const previous = item('one', { projectId: 'old', project: 'Deployment' })
  const current = item('two', { projectId: 'new', project: 'Old name' })
  const rows = [previous, current, item('other')]
  const choices = projectChoices([{ id: 'new', name: 'Current' }], rows)
  expect([...choices]).toEqual([['new', 'Current'], ['old', 'Deployment']])
  expect(filteredConversations(rows, 'old', '')).toEqual([previous])
})

it('keeps queue order stable until refreshed, while respecting eligibility and observed reads', () => {
  const older = item('old', { at: 3, unread: true, readAt: 3 })
  const newer = item('new', { at: 8, unread: true, readAt: 8 })
  const question = item('help', { kind: 'question' })
  const snooze = item('reminder', { kind: 'snoozed', wakeAt: 100 })
  const rows = [older, newer, question, snooze]
  expect(conversationQueue(rows, 'all', 'priority', [])).toEqual([question, newer, older, snooze])
  expect(conversationQueue(rows, 'unread', 'newest', ['old'])).toEqual([older, newer])
  expect(conversationQueue(rows, 'unread', 'newest', [])).toEqual([newer, older])
  expect(conversationQueue(rows, 'needs', 'oldest', [])).toEqual([question])
  expect(conversationQueue(rows, 'snoozed', 'title', [])).toEqual([snooze])
  expect(sameObservation(older, { ...older, readAt: 4 })).toBe(false)
  expect(sameObservation(snooze, { ...snooze, wakeAt: 101 })).toBe(false)
  expect(sameObservation(snooze, { ...snooze, snoozeTrigger: 'attention' })).toBe(false)
  expect(sameObservation({ ...snooze, snoozeTrigger: 'attention' }, { ...snooze, snoozeTrigger: 'quota' })).toBe(false)
  expect(sameObservation(older, undefined)).toBe(false)
})

function hit(occurrence: number): SearchHit {
  return {
    anchor: {
      chatId: 'chat',
      source: 'agent',
      entryId: 'entry',
      revision: 'v1',
      occurrence,
    },
    title: 'Private title',
    before: 'Before',
    matched: 'Sensitive phrase',
    after: 'After',
    updatedAt: 1,
  }
}

const page = (hits: SearchHit[], nextCursor: string | null = null) => ({ hits, nextCursor, stale: false })

function start(running = false, initial = [item('chat')], group?: string[]) {
  const scope = effectScope()
  const input = shallowRef<SearchChatsInput>({ query: 'Sensitive phrase', projectId: 'project', groupId: group ? 'release' : undefined })
  const items = shallowRef(initial)
  const members = shallowRef(group)
  const search = scope.run(() => useConversationSearch(input, items, shallowRef(running), members))!
  return {
    scope,
    search,
    input,
    items,
    members,
  }
}

beforeEach(() => {
  vi.resetAllMocks()
  vi.useFakeTimers()
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it('rejects oversized pasted terms before local title matching or server lookup', async () => {
  const {
    search,
    scope,
    input,
    items,
  } = start()
  input.value = { query: 'x'.repeat(32768) }
  await vi.advanceTimersByTimeAsync(300)
  expect(search.error.value).toBe('Use up to 200 characters.')
  expect(mocks.api).not.toHaveBeenCalled()
  expect(matchingTitles(items.value, input.value.query)).toEqual([])

  const title = item('one', { title: '𐐀'.repeat(201) })
  expect(matchingTitles([title], '𐐀'.repeat(200))).toEqual([title])
  expect(matchingTitles([title], title.title)).toEqual([])
  scope.stop()
})

it('continues past empty pages and revalidates the precise anchor without reporting private text', async () => {
  mocks.api.mockResolvedValueOnce(page([], 'cursor')).mockResolvedValueOnce(page([hit(0), hit(1)])).mockResolvedValueOnce(page([hit(1)]))
  const { search, scope } = start()
  await vi.advanceTimersByTimeAsync(300)
  expect(search.hits.value).toHaveLength(2)
  expect(JSON.parse(mocks.api.mock.calls[1][1].body).cursor).toBe('cursor')
  await search.load(hit(1).anchor)
  expect(search.passage.value).toEqual(hit(1))
  expect(search.index.value).toBe(1)
  expect(JSON.parse(mocks.api.mock.calls[2][1].body)).toEqual({ query: 'Sensitive phrase', projectId: 'project', open: hit(1).anchor })
  expect(mocks.track.mock.calls).toEqual([
    ['conversation_search_completed', { result_count: 2, filtered: true }],
    ['conversation_passage_opened', { source: 'agent' }],
  ])
  scope.stop()
})

it.each(['open', 'poll', 'continuation'])('retires all excerpts of a stale revision on %s and keeps the filters', async (step) => {
  vi.stubGlobal('document', { hidden: false })
  const stale = { ...page([]), stale: true }
  const replacement = hit(0)
  replacement.anchor.revision = 'v2'
  const results = Array.from({ length: 20 }, (_, i) => hit(i))
  mocks.api.mockResolvedValueOnce(page(results, 'old cursor'))
  if (step === 'poll') {
    mocks.api.mockResolvedValueOnce({ ...page([hit(0)]), latestRevision: '17' })
    mocks.apiOnce.mockResolvedValueOnce(stale)
  }
  else {
    mocks.api.mockResolvedValueOnce(stale)
  }

  mocks.api.mockResolvedValueOnce(page([replacement]))
  const { search, scope, input } = start(true, [item('chat')], ['chat'])
  await vi.advanceTimersByTimeAsync(300)

  if (step === 'continuation') {
    await search.load()
    expect(search.hits.value).toEqual([])
    expect(search.nextCursor.value).toBeNull()
    expect(search.error.value).toMatch(/changed/)
    search.refresh()
  }
  else {
    await search.load(hit(0).anchor)
    if (step === 'poll') {
      await vi.advanceTimersByTimeAsync(6000)
      expect(search.newer.value).toBe(true)
      expect(search.passage.value).toEqual(hit(0))
    }
    else {
      expect(search.error.value).toMatch(/changed/)
      expect(search.passage.value).toBeUndefined()
    }

    search.back()
  }

  expect(search.hits.value).toEqual([])
  await vi.advanceTimersByTimeAsync(1)
  expect(search.hits.value).toEqual([replacement])
  expect(JSON.parse(mocks.api.mock.calls.at(-1)![1].body)).toEqual(input.value)
  scope.stop()
})

it('preserves the reading position through unrelated group edits and restarts pagination on return', async () => {
  const original = hit(0)
  const other = hit(1)
  other.anchor.chatId = 'other'
  mocks.api.mockResolvedValueOnce(page(Array.from({ length: 20 }, (_, i) => hit(i)), 'old cursor'))
    .mockResolvedValueOnce(page([original]))
    .mockResolvedValueOnce(page([other, original]))
  const {
    search,
    scope,
    members,
    items,
  } = start(false, [item('chat'), item('removed')], ['chat', 'removed'])
  await vi.advanceTimersByTimeAsync(300)
  await search.load(original.anchor)

  members.value = ['chat', 'removed']
  await nextTick()
  expect(search.nextCursor.value).toBe('old cursor')
  members.value = ['chat', 'other']
  items.value = [item('chat'), item('other')]
  await vi.advanceTimersByTimeAsync(300)
  expect(search.selected.value).toBe(original.anchor)
  expect(search.passage.value).toBe(original)
  expect(search.nextCursor.value).toBeNull()
  expect(mocks.api).toHaveBeenCalledTimes(2)

  search.back()
  await vi.advanceTimersByTimeAsync(300)
  expect(search.hits.value).toEqual([other, original])
  expect(JSON.parse(mocks.api.mock.calls[2][1].body)).toEqual({ query: 'Sensitive phrase', projectId: 'project', groupId: 'release' })
  scope.stop()
})

it('keeps an explicit invalidation in the reader when the selected chat leaves a group', async () => {
  mocks.api.mockResolvedValueOnce(page([hit(0)])).mockResolvedValueOnce(page([hit(0)]))
  const {
    search,
    scope,
    members,
    items,
  } = start(false, [item('chat')], ['chat'])
  await vi.advanceTimersByTimeAsync(300)
  await search.load(hit(0).anchor)

  members.value = []
  items.value = []
  await nextTick()
  expect(search.selected.value).toEqual(hit(0).anchor)
  expect(search.error.value).toMatch(/no longer available/)
  expect(search.passage.value).toBeUndefined()
  expect(search.hits.value).toEqual([])

  members.value = undefined
  await nextTick()
  search.back()
  await vi.advanceTimersByTimeAsync(300)
  expect(mocks.api).toHaveBeenCalledTimes(2)
  scope.stop()
})

it('cannot restore a deleted passage or publish a stale response after a scope change', async () => {
  const pending = Promise.withResolvers<unknown>()
  mocks.api.mockResolvedValueOnce(page([hit(0)])).mockReturnValueOnce(pending.promise)
  const { search, scope, items } = start()
  await vi.advanceTimersByTimeAsync(300)
  const opening = search.load(hit(0).anchor)
  items.value = []
  await nextTick()
  pending.resolve(page([hit(0)]))
  await opening
  expect(search.passage.value).toBeUndefined()
  expect(search.hits.value).toEqual([])
  expect(search.error.value).toMatch(/no longer available/)
  scope.stop()

  const old = Promise.withResolvers<unknown>()
  mocks.api.mockReturnValueOnce(old.promise)
  const active = start()
  await vi.advanceTimersByTimeAsync(300)
  active.scope.stop()
  old.resolve(page([hit(0)]))
  await nextTick()
  expect(active.search.hits.value).toEqual([])
})

it('keeps content results separate from titles and supports a title-only search', async () => {
  const entry = hit(0)
  const title: SearchHit = { ...entry, anchor: { ...entry.anchor, source: 'title' } }
  mocks.api.mockResolvedValueOnce(page([title, entry])).mockResolvedValueOnce(page([title]))
  const { search, scope, input } = start()
  await vi.advanceTimersByTimeAsync(300)
  expect(search.hits.value).toEqual([entry])
  input.value = { ...input.value, source: 'title' }
  await nextTick()
  expect(search.hits.value).toEqual([])
  await vi.advanceTimersByTimeAsync(300)
  expect(search.hits.value).toEqual([title])
  scope.stop()
})

it('checks visible live passages without shifting text, acknowledging work or tracking background requests', async () => {
  const tab = { hidden: true }
  vi.stubGlobal('document', tab)
  mocks.api.mockResolvedValueOnce(page([hit(0)])).mockResolvedValueOnce({ ...page([hit(0)]), latestRevision: '17' })
  mocks.apiOnce.mockResolvedValueOnce({ ...page([hit(1)]), latestRevision: '18' })
  mocks.api.mockResolvedValueOnce(page([hit(1)]))
  const { search, scope } = start(true)
  await vi.advanceTimersByTimeAsync(300)
  await search.load(hit(0).anchor)
  await vi.advanceTimersByTimeAsync(6000)
  expect(mocks.apiOnce).not.toHaveBeenCalled()
  tab.hidden = false
  await vi.advanceTimersByTimeAsync(6000)
  expect(search.newer.value).toBe(true)
  expect(search.passage.value).toEqual(hit(0))
  expect(mocks.track).toHaveBeenCalledTimes(2)
  expect(mocks.apiOnce.mock.calls[0][0]).toBe('/chats/search')
  search.back()
  await vi.advanceTimersByTimeAsync(6000)
  expect(mocks.apiOnce).toHaveBeenCalledTimes(1)
  scope.stop()
})

it('reveals early results in server order as the Fil catches up, purging any subsequent removals', async () => {
  const other = hit(0)
  other.anchor.chatId = 'other'
  mocks.api.mockResolvedValueOnce(page([hit(0), other, hit(1)]))
  const { search, scope, items } = start(false, [])
  await vi.advanceTimersByTimeAsync(300)
  expect(search.hits.value).toEqual([])

  items.value = [item('other')]
  await nextTick()
  expect(search.hits.value).toEqual([other])
  items.value = [item('other'), item('chat')]
  await nextTick()
  expect(search.hits.value).toEqual([hit(0), other, hit(1)])

  items.value = [item('chat')]
  await nextTick()
  items.value = [item('other'), item('chat')]
  await nextTick()
  expect(search.hits.value).toEqual([hit(0), hit(1)])
  expect(mocks.api).toHaveBeenCalledTimes(1)
  scope.stop()
})

it('rejects a response arriving after a previously visible conversation disappeared', async () => {
  const late = Promise.withResolvers<unknown>()
  mocks.api.mockReturnValueOnce(late.promise)
  const { search, scope, items } = start()
  await vi.advanceTimersByTimeAsync(300)
  items.value = []
  await nextTick()
  late.resolve(page([hit(0)]))
  await nextTick()
  items.value = [item('chat')]
  await nextTick()
  expect(search.hits.value).toEqual([])
  scope.stop()
})
