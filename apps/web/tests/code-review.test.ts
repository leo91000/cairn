import type { TimelineEntry } from '../../../packages/contracts/live'
import type { Review, ReviewFile, Revision } from '../src/code-review'
import {
  afterEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import {
  comparisonAttempt,
  comparisonSummary,
  groupReviewFiles,
  reviewFileDetails,
  reviewProjects,
  reviewSession,
  reviewTitles,
  reviewTurns,
  reviewTurnTitle,
} from '../src/code-review'

const revision: Revision = {
  revision: 'one',
  projectId: 'frontend',
  projectName: 'Website',
  turnId: 'first',
  kind: 'turn',
  status: 'failed',
  head: 'a'.repeat(40),
  base: 'b'.repeat(40),
  createdAt: '2026-03-19T14:00:00Z',
  warnings: [],
  count: 2,
}

function file(path: string, extra?: Partial<ReviewFile>): ReviewFile {
  return {
    path,
    kind: 'modified',
    binary: false,
    truncated: false,
    added: 1,
    removed: 1,
    read: false,
    ...extra,
  }
}

const first = file('src/main.ts')
const second = file('src/components/Entry.vue', { kind: 'renamed', oldPath: 'src/Entry.vue' })
const review: Review = {
  revision,
  files: [first, second],
  drafts: [],
  version: 'a',
  latest: true,
}
const draft = {
  id: 'one',
  path: first.path,
  side: 'old',
  line: 42,
  comment: 'Why remove it?',
  excerpt: 'item',
  moved: false,
  stale: false,
} as const

describe('conversation code review', () => {
  it('distinguishes repositories with the same name and collapses their repeated turns', () => {
    const second = { ...revision, projectId: 'services' }
    expect([...reviewProjects([revision, second, revision]).values()]).toEqual(['Website · frontend', 'Website · services'])
    expect([...reviewProjects([revision, revision]).values()]).toEqual(['Website'])
  })

  it('lists one entry per turn, retaining a comparison at the history boundary', () => {
    const local = { ...revision, kind: 'local', revision: 'two' } as const
    const older = { ...local, turnId: 'earlier', revision: 'three' }
    expect(reviewTurns([local, revision, older])).toEqual([revision, older])
    expect(comparisonSummary({ ...revision, count: 0, head: null })).toBe('Unavailable')
    expect(comparisonSummary({ ...revision, count: 0 })).toBe('No changes detected')
    expect(comparisonSummary({ ...revision, count: 1 })).toBe('1 file')
  })

  it('distinguishes pending, interrupted and repeated captures', () => {
    const pending = {
      ...revision,
      base: null,
      head: null,
      count: 0,
      status: 'partial',
    }
    expect(comparisonSummary(pending)).toBe('Capture in progress')
    expect(comparisonSummary({ ...pending, status: 'interrupted' })).toBe('Unavailable')
    const retry = { ...revision, revision: 'retry' }
    const choices = [retry, { ...revision, kind: 'local' } as const, revision]
    expect(comparisonAttempt(retry, choices)).toBe(' · Attempt 2')
    expect(comparisonAttempt(revision, choices)).toBe(' · Attempt 1')
  })

  it('replaces the pending comparison when its first sample arrives', async () => {
    const pending = {
      ...revision,
      revision: 'pending',
      base: null,
      head: null,
      count: 0,
      status: 'partial',
    }
    const request = vi.fn()
      .mockResolvedValueOnce({ revisions: [pending] })
      .mockResolvedValueOnce({ ...review, revision: pending, files: [] })
      .mockResolvedValueOnce({ revisions: [revision] })
      .mockResolvedValueOnce(review)
      .mockResolvedValueOnce({ lines: [] })
    const session = reviewSession(request)
    await session.refresh()
    expect(session.provisional.value).toBe(true)
    await session.refresh()
    expect(session.provisional.value).toBe(false)
    expect(session.file.value).toEqual(first)
  })

  it('flags omitted files but keeps informational notices separate', () => {
    const warnings = ['Some sparse, unreadable or oversized paths were omitted.']
    expect(comparisonSummary({ ...revision, count: 0, warnings })).toBe('Check warnings')
    expect(comparisonSummary({ ...revision, warnings })).toBe('2 files · Check warnings')
    expect(comparisonSummary({ ...revision, warnings: ['Unchanged upstream imports excluded.'] })).toBe('2 files')
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('looks up delivered prompts by message identity in this conversation only', () => {
    const card: TimelineEntry = {
      id: 'card',
      chatId: 'current',
      position: 1,
      revision: 1,
      source: 1,
      turn: 1,
      attempt: 0,
      createdAt: 1,
      updatedAt: 1,
      content: {
        kind: 'userMessage',
        text: ' Review this patch ',
        messageId: 'turn',
        sentAt: 1,
        attachments: [],
      },
    }
    const titles = reviewTitles({ id: 'current', messages: [] }, [{ ...card, chatId: 'other' }])
    expect(titles.size).toBe(0)
    expect([...reviewTitles({ id: 'current', messages: [] }, [card])]).toEqual([['turn', 'Review this patch']])
  })

  it('keeps the original selection across transient focus failures and blocks writes until reverified', async () => {
    const selected = { ...review, drafts: [draft] }
    const newer = { ...revision, revision: 'newer' }
    const request = vi.fn()
      .mockResolvedValueOnce(selected)
      .mockResolvedValueOnce({ lines: [{ oldLine: 42, text: draft.excerpt }] })
      .mockRejectedValueOnce(new Error('Offline'))
      .mockResolvedValueOnce({ revisions: [newer, revision] })
      .mockRejectedValueOnce(Object.assign(new Error('Busy'), { status: 503 }))
      .mockResolvedValueOnce({ revisions: [newer, revision] })
      .mockResolvedValueOnce({ ...selected, latest: false })
      .mockResolvedValueOnce({ ...selected, latest: false })
    const session = reviewSession(request)
    await session.refresh('one')
    const add = () => session.write({ action: 'draft', ...draft })
    for (const reason of ['Offline', 'Busy']) {
      await session.refresh()
      expect(session.error.value).toBe(reason)
      expect(session.needsRefresh.value).toBe(true)
      expect(session.review.value).toBe(selected)
      expect(session.page.value?.lines[0]?.text).toBe(draft.excerpt)
      expect(await session.write({ action: 'send', version: selected.version })).toBe(false)
      expect(await add()).toBe(false)
      expect(await session.generateGuide()).toBe(false)
    }

    await session.refresh()
    expect(session.needsRefresh.value).toBe(false)
    expect(session.canSend.value).toBe(false)
    expect(await add()).toBe(true)
    expect(request.mock.lastCall![0]).toMatchObject({ action: 'draft', revision: 'one', id: draft.id })
  })

  it('forgets the editor selection on an explicit refusal during refresh', async () => {
    const request = vi.fn()
      .mockResolvedValueOnce({ ...review, files: [], drafts: [draft] })
      .mockRejectedValueOnce(Object.assign(new Error('Revoked'), { status: 403 }))
    const session = reviewSession(request)
    await session.refresh('one')
    await session.refresh()
    expect(session.review.value).toBeUndefined()
    expect(session.canWrite.value).toBe(false)
    expect(session.revisions.value).toEqual([])
  })

  it('shows changed modes and identifies each side missing a final newline', () => {
    const details = (extra: Partial<ReviewFile>) => reviewFileDetails(file('script', extra))
    expect(details({})).toBe('modified')
    expect(details({ oldMode: '100644', newMode: '100644' })).toBe('modified')
    expect(details({ oldMode: '100644', newMode: '100755' })).toBe('modified · Mode 100644 → 100755')
    expect(details({
      kind: 'added',
      oldMode: null,
      newMode: '100755',
      newNoNewline: true,
    }))
      .toBe('added · New mode 100755 · No final newline on the new side')
    expect(details({
      kind: 'deleted',
      oldMode: '100644',
      newMode: null,
      oldNoNewline: true,
    }))
      .toBe('deleted · Old mode 100644 · No final newline on the old side')
    expect(details({ oldNoNewline: true, newNoNewline: true })).toBe('modified · No final newline on either side')
  })

  it('groups files by directory and filters by old and new names', () => {
    const files = [first, second, file('README.md')]
    expect(groupReviewFiles(files, '').map(([folder]) => folder)).toEqual(['src/', 'src/components/', ''])
    expect(groupReviewFiles(files, ' src/entry ')).toEqual([['src/components/', [second]]])
    expect(groupReviewFiles(files, '/components')).toEqual([['src/components/', [second]]])
  })

  it('requests one diff at a time and ignores a late page even when another repository has the same path', async () => {
    const slow = Promise.withResolvers<unknown>()
    const other = { ...revision, projectId: 'tools', revision: 'two' }
    const request = vi.fn()
      .mockResolvedValueOnce({ revisions: [revision, other] })
      .mockResolvedValueOnce(review)
      .mockReturnValueOnce(slow.promise)
      .mockResolvedValueOnce({ ...review, revision: other })
      .mockResolvedValueOnce({ lines: [{ newLine: 30, text: 'first page' }], nextOffset: 1 })
      .mockResolvedValueOnce({ lines: [{ newLine: 31, text: 'second page' }] })
    const session = reviewSession(request)
    await session.refresh()
    expect(request.mock.calls.map(([body]) => body.action)).toEqual(['list', 'open', 'file'])
    expect(session.reading.value).toBe(true)
    await session.refresh('two')
    expect(request.mock.calls[2]![1].aborted).toBe(true)
    await session.showFile(first, [0, session.page.value!.nextOffset!])
    expect(request.mock.lastCall![0]).toEqual({
      action: 'file',
      revision: 'two',
      path: first.path,
      offset: 1,
    })
    slow.resolve({ lines: [{ newLine: 1, text: 'wrong project' }] })
    await slow.promise
    expect(session.page.value?.lines[0]?.text).toBe('second page')
    expect(session.offsets.value).toEqual([0, 1])

    await session.showFile(file('logo.png', { binary: true }))
    expect(session.page.value).toBeUndefined()
    expect(request).toHaveBeenCalledTimes(6)
  })

  it('keeps moved drafts, blocks stale ones, and retries the same batch version after a lost response', async () => {
    const withDrafts = { ...review, files: [], drafts: [{ ...draft, moved: true }, { ...draft, id: 'two', stale: true }] }
    const cleaned = { ...withDrafts, drafts: withDrafts.drafts.slice(0, 1), version: 'b' }
    const request = vi.fn()
      .mockResolvedValueOnce(withDrafts)
      .mockResolvedValueOnce(cleaned)
      .mockRejectedValueOnce(new Error('Lost connection'))
      .mockResolvedValueOnce({ ...cleaned, drafts: [], version: 'c' })
    const session = reviewSession(request)
    await session.refresh('one')
    expect(await session.write({ action: 'send', version: 'a' })).toBe(false)
    expect(await session.write({ action: 'remove', id: 'two' })).toBe(true)
    expect(session.review.value?.drafts).toEqual(cleaned.drafts)
    expect(session.canSend.value).toBe(true)
    const send = () => session.write({ action: 'send', version: session.review.value!.version })
    expect(await send()).toBe(false)
    expect(session.error.value).toBe('Lost connection')
    expect(await Promise.all([send(), send()])).toEqual([true, false])
    expect(request.mock.calls.slice(2).map(([body]) => body)).toEqual([
      { action: 'send', revision: 'one', version: 'b' },
      { action: 'send', revision: 'one', version: 'b' },
    ])
    expect(session.canSend.value).toBe(false)
  })

  it('invalidates an in-flight guide on a live update and preserves the earlier selected revision', async () => {
    const slow = Promise.withResolvers<unknown>()
    const selected = { ...review, files: [], drafts: [draft] }
    const request = vi.fn()
      .mockResolvedValueOnce(selected)
      .mockReturnValueOnce(slow.promise)
      .mockResolvedValueOnce({ revisions: [{ ...revision, revision: 'two' }, revision] })
      .mockResolvedValueOnce({ ...selected, latest: false })
    const session = reviewSession(request)
    await session.refresh('one')
    const guide = session.generateGuide()
    await session.refresh()
    slow.resolve({ guide: 'Superseded', revision })
    expect(await guide).toBe(false)
    expect(session.guide.value).toBe('')
    expect(session.review.value?.revision.revision).toBe('one')
    expect(session.canSend.value).toBe(false)
    expect(await session.generateGuide()).toBe(false)
    expect(request).toHaveBeenCalledTimes(4)
  })

  it('only displays a guide returned for the requested revision', async () => {
    const request = vi.fn()
      .mockResolvedValueOnce({ ...review, files: [] })
      .mockResolvedValueOnce({ revision: { ...revision, revision: 'different' }, guide: 'Invalid guide' })
      .mockResolvedValueOnce({ revision, guide: 'Look at tests' })
      .mockResolvedValueOnce({ revisions: [revision] })
    const session = reviewSession(request)
    await session.refresh('one')
    expect(await session.generateGuide()).toBe(false)
    expect(session.guide.value).toBe('')
    expect(await session.generateGuide()).toBe(true)
    expect(session.guide.value).toBe('Look at tests')
    session.dispose()
    expect(session.guide.value).toBe('')
  })

  it('checks for a newer provisional capture after generation before displaying a guide', async () => {
    const partial = { ...revision, revision: 'newer', status: 'partial' }
    const request = vi.fn()
      .mockResolvedValueOnce({ ...review, files: [] })
      .mockResolvedValueOnce({ revision, guide: 'Superseded' })
      .mockResolvedValueOnce({ revisions: [partial, revision] })
    const session = reviewSession(request)
    await session.refresh('one')
    expect(await session.generateGuide()).toBe(false)
    expect(session.guide.value).toBe('')
    expect(session.current.value).toBe(false)
    expect(session.revisions.value[0]).toEqual(partial)
  })

  it('aborts a pending guide when a silent provisional capture supersedes it', async () => {
    vi.useFakeTimers()
    const pending = Promise.withResolvers<unknown>()
    const request = vi.fn()
      .mockResolvedValueOnce({ ...review, files: [] })
      .mockReturnValueOnce(pending.promise)
      .mockResolvedValueOnce({ revisions: [{ ...revision, revision: 'newer', status: 'partial' }, revision] })
    const session = reviewSession(request)
    await session.refresh('one')
    const result = session.generateGuide()
    await vi.advanceTimersByTimeAsync(5000)
    expect(session.guiding.value).toBe(false)
    expect(request.mock.calls[1]![1].aborted).toBe(true)
    pending.resolve({ revision, guide: 'Too late' })
    expect(await result).toBe(false)
    expect(session.guide.value).toBe('')
  })

  it('polls only the catalogue for an open guide and stops after a failed verification', async () => {
    vi.useFakeTimers()
    const request = vi.fn()
      .mockResolvedValueOnce({ ...review, files: [] })
      .mockResolvedValueOnce({ revision, guide: 'Walkthrough' })
      .mockResolvedValueOnce({ revisions: [revision] })
      .mockResolvedValueOnce({
        revisions: [
          { ...revision, revision: 'other', projectId: 'other' },
          { ...revision, revision: 'local', kind: 'local' },
          revision,
        ],
      })
      .mockRejectedValueOnce(new Error('Verification unavailable'))
    const session = reviewSession(request)
    await session.refresh('one')
    expect(await session.generateGuide()).toBe(true)
    await vi.advanceTimersByTimeAsync(5000)
    expect(session.guide.value).toBe('Walkthrough')
    await vi.advanceTimersByTimeAsync(20000)
    expect(session.guide.value).toBe('')
    expect(session.error.value).toBe('Verification unavailable')
    expect(request.mock.calls.map(([body]) => body.action)).toEqual(['open', 'guide', 'list', 'list', 'list'])
  })

  it('withdraws a visible guide when another revision appears without a chat update', async () => {
    vi.useFakeTimers()
    const request = vi.fn()
      .mockResolvedValueOnce({ ...review, files: [] })
      .mockResolvedValueOnce({ revision, guide: 'Walkthrough' })
      .mockResolvedValueOnce({ revisions: [revision] })
      .mockResolvedValueOnce({ revisions: [{ ...revision, revision: 'newer', status: 'partial' }, revision] })
    const session = reviewSession(request)
    await session.refresh('one')
    expect(await session.generateGuide()).toBe(true)
    await vi.advanceTimersByTimeAsync(5000)
    expect(session.guide.value).toBe('')
    expect(session.current.value).toBe(false)
    expect(session.review.value?.revision.revision).toBe('one')
  })

  it('allows reading a provisional comparison but only accepts comments on a stable patch', async () => {
    const preview = { ...review, latest: false, revision: { ...revision, revision: 'partial', status: 'partial' } }
    const request = vi.fn()
      .mockResolvedValueOnce(preview)
      .mockResolvedValueOnce({ lines: [{ oldLine: 42, text: 'item' }] })
      .mockResolvedValueOnce(review)
      .mockResolvedValueOnce({ lines: [{ oldLine: 42, text: 'item' }] })
      .mockResolvedValueOnce({ ...review, drafts: [draft] })
    const session = reviewSession(request)
    const add = () => session.write({ action: 'draft', ...draft })
    await session.refresh('partial')
    expect(session.provisional.value).toBe(true)
    expect(session.page.value?.lines[0]?.text).toBe('item')
    expect(await add()).toBe(false)
    expect(request).toHaveBeenCalledTimes(2)
    await session.refresh('one')
    expect(session.provisional.value).toBe(false)
    expect(await add()).toBe(true)
    expect(request.mock.lastCall![0]).toMatchObject({ action: 'draft', revision: 'one' })
  })

  it('distinguishes turns without loaded prompts and opens their latest attempt even if empty', async () => {
    expect(reviewTurnTitle('12345678-9', new Map())).toBe('Turn 12345678')
    expect(reviewTurnTitle('abcdefgh-i', new Map())).toBe('Turn abcdefgh')
    const retry = { ...revision, revision: 'retry', count: 0 }
    const request = vi.fn()
      .mockResolvedValueOnce({ revisions: [retry, revision] })
      .mockResolvedValueOnce({ ...review, revision: retry, files: [] })
    const session = reviewSession(request)
    await session.refresh()
    expect(request.mock.lastCall![0]).toEqual({ action: 'open', revision: 'retry' })
  })

  it('chooses a changed project from the latest turn and refuses unverified comparisons', async () => {
    const changed = {
      ...revision,
      projectId: 'services',
      revision: 'partial',
      status: 'partial',
    }
    const empty = { ...revision, count: 0 }
    const request = vi.fn()
      .mockResolvedValueOnce({ revisions: [empty, changed, { ...revision, turnId: 'earlier' }] })
      .mockResolvedValueOnce({
        ...review,
        revision: changed,
        files: [],
        drafts: [draft],
      })
      .mockResolvedValueOnce({
        ...review,
        revision: { ...empty, base: null },
        files: [],
        drafts: [draft],
      })
    const session = reviewSession(request)
    await session.refresh()
    expect(request.mock.lastCall![0]).toEqual({ action: 'open', revision: 'partial' })
    expect(session.canSend.value).toBe(false)
    expect(await session.generateGuide()).toBe(false)
    await session.refresh('one')
    expect(session.canSend.value).toBe(false)
    expect(await session.generateGuide()).toBe(false)
  })

  it('discards all personal state on revocation and rejects subsequent writes', async () => {
    const request = vi.fn()
      .mockResolvedValueOnce({ revisions: [revision] })
      .mockResolvedValueOnce({ ...review, files: [], drafts: [draft] })
      .mockRejectedValueOnce(Object.assign(new Error('Revoked'), { status: 403 }))
    const session = reviewSession(request)
    await session.refresh()
    expect(await session.write({ action: 'remove', id: draft.id })).toBe(false)
    expect(session.revisions.value).toEqual([])
    expect(session.review.value).toBeUndefined()
    expect(await session.write({ action: 'send', version: 'a' })).toBe(false)
    expect(request).toHaveBeenCalledTimes(3)
  })
})
