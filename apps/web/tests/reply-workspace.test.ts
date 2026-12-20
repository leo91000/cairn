import type { Preview } from '../src/interactive-reply'
import type {
  WorkspaceBlock,
  WorkspaceDeps,
  WorkspaceHost,
  WorkspacePartition,
} from '../src/reply-workspace'
import {
  beforeEach,
  describe,
  expect,
  it,
} from 'vitest'
import fixtures from '../../../packages/interactive/cases.json'
import interactive from '../../../packages/interactive/reply.js'
// @ts-expect-error packages/interactive/workspace.js has no declaration file yet.
import workspace from '../../../packages/interactive/workspace.js'
import { ApiError } from '../src/api'
import { evaluateReply } from '../src/interactive-reply'
import {
  blockLink,
  claimBlockLink,
  clearReplyWorkspaces,
  forgetChatWorkspaces,
  readWorkspaceCache,
  releaseBlockLink,
  replyWorkspace,
  workspaceAnnouncement,
  workspaceCacheKey,
  workspaceFailure,
  WorkspaceSession,
  writeWorkspaceCache,
} from '../src/reply-workspace'

class MemoryStorage implements Storage {
  private items = new Map<string, string>()
  get length() { return this.items.size }
  clear() { this.items.clear() }
  getItem(key: string) { return this.items.get(key) ?? null }
  key(index: number) { return [...this.items.keys()][index] ?? null }
  removeItem(key: string) { this.items.delete(key) }
  setItem(key: string, value: string) { this.items.set(key, String(value)) }
}

interface Pending {
  manage: boolean
  chatId: string
  args: Record<string, unknown>
  resolve: (data: unknown) => void
  reject: (error: unknown) => void
}

const source = fixtures[0]!.source
const preview = evaluateReply(source, {}) as Preview
const now = 1_700_000_000_000
const book = { actor: 'account:me', private: [], shared: [] }

function harness(options: {
  owner?: boolean
  partition?: Partial<WorkspacePartition>
  storage?: Storage
  signal?: () => AbortSignal
} = {}) {
  const storage = options.storage ?? new MemoryStorage()
  const requests: Pending[] = []
  const timers = new Map<number, { run: () => void, milliseconds: number }>()
  let serial = 0
  const restored: unknown[] = []
  const links: string[] = []
  const block: WorkspaceBlock = {
    id: preview.id,
    revision: preview.revision,
    source,
    values: {},
    scenarios: [],
    anchor: '',
    draft: preview.draft,
    valid: true,
  }
  const deps: WorkspaceDeps = {
    program: workspace,
    interactive,
    request: (manage, chatId, args) => new Promise((resolve, reject) => {
      requests.push({
        manage,
        chatId,
        args,
        resolve,
        reject,
      })
    }),
    storage: () => storage,
    setTimer: (run, milliseconds) => {
      timers.set(++serial, { run, milliseconds })
      return serial
    },
    clearTimer: timer => timers.delete(timer as number),
    now: () => now,
    uuid: () => `00000000-0000-4000-8000-${String(++serial).padStart(12, '0')}`,
    ...(options.signal ? { signal: options.signal } : {}),
  }
  const partition: WorkspacePartition = {
    installationId: 'installation',
    accountId: 'account',
    role: 'owner',
    chatId: '11111111-1111-4111-8111-111111111111',
    messageId: 'message-1',
    blockId: preview.id,
    revision: preview.revision,
    ...options.partition,
  }
  const session = new WorkspaceSession(partition, deps)
  const host: WorkspaceHost = {
    owner: options.owner ?? true,
    fr: false,
    block: () => block,
    restore: restore => restored.push(restore),
    copyLink: id => links.push(id),
    changed: () => {},
  }
  const detach = session.attach(host)
  session.setVisibility({ onScreen: true, pageVisible: true })

  async function settle() {
    for (let i = 0; i < 5; i++)
      await Promise.resolve()
  }

  async function respond(data: unknown) {
    requests.at(-1)!.resolve(data)
    await settle()
  }

  async function fail(error: unknown) {
    requests.at(-1)!.reject(error)
    await settle()
  }

  function fire() {
    const [[id, timer]] = [...timers]
    timers.delete(id!)
    timer!.run()
  }

  const texts = () => session.view.map(item => item.text)
  return {
    session,
    storage,
    requests,
    timers,
    restored,
    links,
    block,
    partition,
    detach,
    respond,
    fail,
    fire,
    texts,
  }
}

async function opened(options?: Parameters<typeof harness>[0]) {
  const h = harness(options)
  h.session.show()
  await h.respond(book)
  return h
}

beforeEach(() => clearReplyWorkspaces(new MemoryStorage()))

describe('reply workspace host', () => {
  it('reads with the read route and changes with the manage route using the program arguments', async () => {
    const h = harness()
    h.session.show()
    expect(h.requests).toHaveLength(1)
    expect(h.requests[0]).toMatchObject({ manage: false, chatId: h.partition.chatId, args: { op: 'list' } })
    await h.respond(book)
    expect(h.session.busy).toBe(false)
    expect(h.texts()).toContain('Save privately')

    h.session.setField('note', 'Check the cache')
    h.session.dispatch('save')
    expect(h.requests).toHaveLength(2)
    expect(h.requests[1]!.manage).toBe(true)
    expect(h.requests[1]!.args).toEqual({
      op: 'save',
      blockId: preview.id,
      expectedRevision: 0,
      requestId: expect.stringMatching(/^00000000-0000-4000-8000-/),
      source,
      values: {},
      note: 'Check the cache',
      anchor: '',
      pinned: false,
      days: 30,
      scenarios: [],
    })
  })

  it('reports an HTTP status, and an unknown outcome without one', async () => {
    expect(workspaceFailure(new ApiError('Changed elsewhere', 409))).toEqual({ status: 409, message: 'Changed elsewhere' })
    expect(workspaceFailure(new ApiError('', 500))).toEqual({ status: 500, message: 'Request failed. Please try again.' })
    expect(workspaceFailure(new ApiError('', 0))).toEqual({ message: 'Connection unavailable. The outcome is unknown.' })
    expect(workspaceFailure(new DOMException('Aborted', 'AbortError'))).not.toHaveProperty('status')
    expect(workspaceFailure(new TypeError('fetch failed'), true).message).toContain('inconnu')

    const conflict = await opened()
    conflict.session.dispatch('save')
    await conflict.fail(Object.assign(new Error('This view changed.'), { status: 409 }))
    expect(conflict.session.model.conflict).toBe(true)
    expect(conflict.session.model.retry).toBeUndefined()
    expect(conflict.texts()).toContain('This view changed.')

    const lost = await opened()
    lost.session.dispatch('save')
    await lost.fail(new TypeError('Failed to fetch'))
    expect(lost.session.model.retry).toMatchObject({ op: 'save' })
    expect(lost.session.model.stale).toBe(true)
    expect(lost.session.view).toContainEqual(expect.objectContaining({ action: 'retry', text: 'Check original request' }))
    lost.session.dispatch('retry')
    expect(lost.requests.at(-1)!.args).toEqual(lost.requests.at(-2)!.args)
  })

  it('announces the message line: politely for outcomes, assertively for refusals and unknown outcomes', async () => {
    const h = await opened()
    const said = () => workspaceAnnouncement(h.session.model, h.session.view)
    expect(said()).toEqual({ text: '', assertive: false })
    h.session.setField('note', 'Kept')
    h.session.dispatch('save')
    expect(said().text).toBe('')
    const args = h.requests.at(-1)!.args
    await h.respond({
      ...book,
      private: [{
        blockId: args.blockId,
        revision: 1,
        source: args.source,
        values: args.values,
        note: args.note,
        updatedAt: now,
        expiresAt: now + Number(args.days) * 86400000,
      }],
    })
    expect(said()).toEqual({ text: 'Saved', assertive: false })

    h.session.dispatch('save')
    await h.fail(Object.assign(new Error('Saving is not allowed here.'), { status: 403 }))
    expect(said()).toEqual({ text: 'Saving is not allowed here.', assertive: true })

    // A local warning is not an alert.
    expect(workspaceAnnouncement({ message: 'Check the input format.' }, [{ text: 'Check the input format.', style: 'callout', tone: 'warn' }])).toEqual({ text: 'Check the input format.', assertive: false })

    const lost = await opened()
    lost.session.dispatch('save')
    await lost.fail(new TypeError('Failed to fetch'))
    const unknown = workspaceAnnouncement(lost.session.model, lost.session.view)
    expect(unknown.assertive).toBe(true)
    expect(unknown.text).toContain('Unknown outcome. Reconcile this request before editing.')
  })

  it('keeps an unknown write checkable after a reload until the installation answers', async () => {
    const storage = new MemoryStorage()
    const lost = await opened({ storage })
    lost.session.setField('note', 'A long private note')
    lost.session.dispatch('save')
    await lost.fail(new TypeError('Failed to fetch'))
    expect(readWorkspaceCache(storage, lost.partition, now)).toMatchObject({ retry: { op: 'save' } })

    const reloaded = harness({ storage })
    reloaded.session.show()
    expect(reloaded.session.model.retry).toMatchObject({ op: 'save' })
    expect(reloaded.session.view).toContainEqual(expect.objectContaining({ action: 'retry', text: 'Check original request' }))
    // Views without the save's effect leave it to check, and the note stays.
    await reloaded.respond(book)
    expect(reloaded.session.model.retry).toMatchObject({ op: 'save', note: 'A long private note' })
    expect(reloaded.session.model.form?.note).toBe('A long private note')
    expect(readWorkspaceCache(storage, reloaded.partition, now)).toMatchObject({ retry: { op: 'save' } })

    // Views that show it settle it, and the cached copy forgets the request.
    const args = reloaded.session.model.retry as Record<string, unknown>
    const third = harness({ storage })
    third.session.show()
    const saved = {
      blockId: args.blockId,
      revision: 1,
      source: args.source,
      values: args.values,
      note: args.note,
      updatedAt: now,
      expiresAt: now + Number(args.days) * 86400000,
    }
    await third.respond({ ...book, private: [saved] })
    expect(third.session.model.retry).toBeUndefined()
    expect(readWorkspaceCache(storage, third.partition, now)).not.toHaveProperty('retry')
  })

  it('keeps a write to check when the program fails on its answer, and caches every answer', async () => {
    const storage = new MemoryStorage()
    const h = await opened({ storage })
    h.session.dispatch('save')
    const deps = (h.session as unknown as { deps: Required<WorkspaceDeps> }).deps
    const program = deps.program
    deps.program = () => {
      throw new Error('evaluation failed')
    }

    await h.respond(book)
    expect(h.session.model.retry).toMatchObject({ op: 'save' })
    expect(h.session.model.waiting).toBeUndefined()
    expect(h.texts()).toEqual(['Workspace unavailable. The block stays usable.', 'Retry'])
    expect(readWorkspaceCache(storage, h.partition, now)).toMatchObject({ retry: { op: 'save' } })

    // A definite answer to the check is cached too, so the request never comes back.
    deps.program = program
    h.session.dispatch('retry')
    await h.fail(Object.assign(new Error('Bad request'), { status: 400 }))
    expect(h.session.model.retry).toBeUndefined()
    expect(readWorkspaceCache(storage, h.partition, now)).not.toHaveProperty('retry')
  })

  it('never turns a request without a requestId into a check marker', async () => {
    const h = await opened()
    h.session.dispatch('save')
    // Receipt and policy commands (execute, cancel, configure) carry no requestId: they
    // recover through the receipt status or the policy revision instead.
    h.session.model.waiting = { op: 'execute', token: 'token' }
    const deps = (h.session as unknown as { deps: Required<WorkspaceDeps> }).deps
    const program = deps.program
    deps.program = () => {
      throw new Error('evaluation failed')
    }

    await h.respond(book)
    expect(h.session.model.retry).toBeUndefined()
    expect(h.session.model.waiting).toBeUndefined()
    expect(h.session.view).toContainEqual({ action: 'render', text: 'Retry' })

    // Retry evaluates the program again and brings the workspace back.
    deps.program = program
    h.session.dispatch('render')
    expect(h.texts()).toContain('Save privately')
  })

  it('sweeps expired snapshots and never keeps a copy it could not replace', () => {
    const storage = new MemoryStorage()
    const partition = harness({ storage }).partition
    storage.setItem('cairn-reply-workspace:stale', JSON.stringify({ savedAt: now - 8 * 86_400_000, model: {} }))
    writeWorkspaceCache(storage, partition, { book }, now)
    expect(storage.getItem('cairn-reply-workspace:stale')).toBeNull()
    expect(readWorkspaceCache(storage, partition, now)).toMatchObject({ book })

    class FullStorage extends MemoryStorage {
      override setItem() {
        throw new DOMException('Full', 'QuotaExceededError')
      }
    }

    const full = new FullStorage()
    MemoryStorage.prototype.setItem.call(full, workspaceCacheKey(partition), JSON.stringify({ savedAt: now, model: { retry: { op: 'save' } } }))
    writeWorkspaceCache(full, partition, { book }, now)
    expect(full.getItem(workspaceCacheKey(partition))).toBeNull()
  })

  it('keeps the private draft when the discussion changed and lets the owner revoke any shared view', async () => {
    const post = {
      blockId: preview.id,
      author: 'account:other',
      revision: 4,
      sourceRevision: 4,
      text: 'Shared',
      anchor: '',
      expiresAt: now,
      comments: [],
    }
    const stray = {
      ...post,
      blockId: 'elsewhere',
      revision: 5,
      text: 'Stray',
    }
    const h = harness()
    h.session.show()
    await h.respond({ ...book, shared: [post, stray] })
    h.session.setField('note', 'Unsaved thought')
    h.session.dispatch('tab:discussion')
    h.session.setField('response', 'Looks right')
    h.session.dispatch('respond:comment')
    h.session.dispatch('confirm')
    await h.fail(Object.assign(new Error('This view changed.'), { status: 409 }))
    expect(h.session.model.conflict).toBeFalsy()
    expect(h.texts()).toContain('Reload discussion')
    h.session.dispatch('refreshShared')
    await h.respond({ ...book, shared: [post, stray] })
    h.session.dispatch('tab:private')
    expect(h.texts()).toContain('Save privately')
    h.session.dispatch('save')
    expect(h.requests.at(-1)!.args).toMatchObject({ op: 'save', note: 'Unsaved thought' })
    await h.respond({ ...book, shared: [post, stray] })

    h.session.dispatch('tab:discussion')
    expect(h.texts().some(text => text?.includes('Stray'))).toBe(true)
    h.session.dispatch('revoke:elsewhere')
    expect(h.requests.at(-1)!.args.op).toBe('save')
    h.session.dispatch('withdraw:elsewhere')
    h.session.dispatch('confirm')
    expect(h.requests.at(-1)!.args).toMatchObject({ op: 'revoke', blockId: 'elsewhere', expectedRevision: 5 })
  })

  it('ignores repeated actions while a request is in flight', async () => {
    const h = await opened()
    h.session.dispatch('save')
    expect(h.session.busy).toBe(true)
    expect(h.session.dispatch('save')).toBe(false)
    expect(h.session.dispatch('reload')).toBe(false)
    expect(h.session.dispatch('tick')).toBe(false)
    expect(h.session.dispatch('render')).toBe(true)
    expect(h.requests).toHaveLength(2)
    await h.respond({
      ...book,
      private: [{
        blockId: preview.id,
        revision: 3,
        source,
        values: {},
        scenarios: [],
        note: '',
        anchor: '',
        pinned: false,
      }],
    })
    expect(h.session.busy).toBe(false)
    expect(h.texts()).toContain('Saved')
  })

  it('schedules a single tick only while the panel is open, on screen and the page is visible', async () => {
    const h = await opened()
    // A quiet redraw each minute keeps relative times true.
    expect([...h.timers.values()].map(timer => timer.milliseconds)).toEqual([60000])
    h.session.dispatch('auto')
    expect([...h.timers.values()].map(timer => timer.milliseconds)).toEqual([3000])
    const deadline = [...h.timers.keys()]
    // Renders that keep the delay keep the deadline instead of postponing it.
    h.session.dispatch('render')
    h.session.dispatch('render')
    expect([...h.timers.keys()]).toEqual(deadline)

    h.session.setVisibility({ pageVisible: false })
    expect(h.timers.size).toBe(0)
    h.session.setVisibility({ pageVisible: true })
    expect(h.timers.size).toBe(1)
    h.session.setVisibility({ onScreen: false })
    expect(h.timers.size).toBe(0)
    h.session.setVisibility({ onScreen: true })
    h.session.hide()
    expect(h.timers.size).toBe(0)
    h.session.show()
    expect(h.timers.size).toBe(1)
    h.detach()
    expect(h.timers.size).toBe(0)
  })

  it('autosaves on a tick once edits differ from the saved view', async () => {
    const h = await opened()
    h.session.dispatch('auto')
    h.block.values = { cache: true }
    h.session.dispatch('render')
    h.fire()
    expect(h.requests.at(-1)).toMatchObject({ manage: true, args: { op: 'save', values: { cache: true } } })
    expect(h.timers.size).toBe(1)
    h.fire()
    expect(h.requests).toHaveLength(2)
  })

  it('caches confirmed models per account and revision, starts stale from them and purges on revocation', async () => {
    const storage = new MemoryStorage()
    const first = await opened({ storage })
    expect(readWorkspaceCache(storage, first.partition, now)).toMatchObject({ book, tab: 'private' })
    expect(readWorkspaceCache(storage, { ...first.partition, accountId: 'other' }, now)).toBeUndefined()
    expect(readWorkspaceCache(storage, { ...first.partition, installationId: 'elsewhere' }, now)).toBeUndefined()
    expect(readWorkspaceCache(storage, { ...first.partition, chatId: 'other-chat' }, now)).toBeUndefined()
    expect(readWorkspaceCache(storage, { ...first.partition, messageId: 'message-2' }, now)).toBeUndefined()

    const offline = harness({ storage })
    offline.session.show()
    expect(offline.session.model).toMatchObject({ book, stale: true })
    expect(offline.texts()).toContain('Stale snapshot · refresh to verify access')
    await offline.fail(new TypeError('offline'))
    expect(offline.texts()).toContain('Save privately')

    const revised = harness({ storage, partition: { revision: 'revised' } })
    revised.session.show()
    expect(revised.session.model.book).toBeUndefined()
    expect(storage.getItem(workspaceCacheKey(first.partition))).toBeNull()
    await revised.respond(book)
    expect(storage.getItem(workspaceCacheKey(revised.partition))).not.toBeNull()

    revised.session.dispatch('reload')
    await revised.fail(Object.assign(new Error('Access removed.'), { status: 403 }))
    expect(storage.getItem(workspaceCacheKey(revised.partition))).toBeNull()
    expect(revised.texts()).toEqual(['Access removed.'])
    expect(revised.session.model.revoked).toBeUndefined()
    expect(workspaceAnnouncement(revised.session.model, revised.session.view)).toEqual({
      text: 'Access removed.',
      assertive: true,
    })
    // Editing the block while revoked does not replace the revocation notice with Reload.
    expect(revised.session.dispatch('render')).toBe(false)
    expect(revised.texts()).toEqual(['Access removed.'])
  })

  it('never caches pending dialogs and forgets everything on sign-out', async () => {
    const storage = new MemoryStorage()
    const partition = {
      installationId: 'i',
      accountId: 'a',
      role: 'owner',
      chatId: 'c',
      messageId: 'm',
      blockId: 'b',
      revision: 'r',
    }
    writeWorkspaceCache(storage, partition, {
      book,
      waiting: { op: 'list' },
      confirm: 'delete',
      review: 'Delete?',
    }, 1)
    expect(readWorkspaceCache(storage, partition, 2)).toEqual({ book })
    expect(readWorkspaceCache(storage, partition, 1 + 8 * 24 * 60 * 60 * 1000)).toBeUndefined()

    const deps = harness().session as unknown as { deps: WorkspaceDeps }
    const session = replyWorkspace(partition, deps.deps)
    expect(replyWorkspace(partition, deps.deps)).toBe(session)
    // A later message that repeats the block id keeps its own session and cache.
    const later = { ...partition, messageId: 'm2', revision: 'r2' }
    expect(replyWorkspace(later, deps.deps)).not.toBe(session)
    writeWorkspaceCache(storage, later, { book }, Date.now())
    replyWorkspace(partition, deps.deps)
    expect(readWorkspaceCache(storage, later, Date.now())).toEqual({ book })
    writeWorkspaceCache(storage, partition, { book }, Date.now())
    clearReplyWorkspaces(storage)
    expect(storage.length).toBe(0)
    expect(replyWorkspace(partition, deps.deps)).not.toBe(session)
  })

  it('drops the model on a new block revision and keeps at most 32 idle sessions', () => {
    const deps = (harness().session as unknown as { deps: WorkspaceDeps }).deps
    const partition = {
      installationId: 'i',
      accountId: 'a',
      role: 'owner',
      chatId: 'c',
      messageId: 'm',
      blockId: 'b',
      revision: 'r',
    }
    const first = replyWorkspace(partition, deps)
    first.model = { book }
    const revised = replyWorkspace({ ...partition, revision: 'r2' }, deps)
    expect(revised).not.toBe(first)
    expect(revised.model).toEqual({})
    expect(revised.partition.revision).toBe('r2')

    // The mounted open session survives eviction; the oldest idle one goes first.
    revised.open = true
    revised.attach({ changed() {} } as unknown as WorkspaceHost)
    const idle = replyWorkspace({ ...partition, blockId: 'idle' }, deps)
    for (let i = 0; i < 31; i++)
      replyWorkspace({ ...partition, blockId: `block-${i}` }, deps)
    expect(replyWorkspace({ ...partition, revision: 'r2' }, deps)).toBe(revised)
    expect(replyWorkspace({ ...partition, blockId: 'idle' }, deps)).not.toBe(idle)

    // An open panel that was unmounted no longer holds a slot.
    const unmounted = replyWorkspace({ ...partition, blockId: 'unmounted' }, deps)
    unmounted.open = true
    for (let i = 0; i < 40; i++)
      replyWorkspace({ ...partition, blockId: `more-${i}` }, deps)
    expect(replyWorkspace({ ...partition, blockId: 'unmounted' }, deps)).not.toBe(unmounted)
    expect(replyWorkspace({ ...partition, revision: 'r2' }, deps)).toBe(revised)
  })

  it('forgets a deleted chat on this device and keeps the other chats', () => {
    const storage = new MemoryStorage()
    const deps = (harness().session as unknown as { deps: WorkspaceDeps }).deps
    const partition = {
      installationId: 'i',
      accountId: 'a',
      role: 'owner',
      chatId: 'gone',
      messageId: 'm',
      blockId: 'b',
      revision: 'r',
    }
    const kept = { ...partition, chatId: 'kept' }
    const other = { ...partition, accountId: 'other' }
    for (const each of [partition, kept, other])
      writeWorkspaceCache(storage, each, { book }, Date.now())
    const session = replyWorkspace(partition, deps)
    let changes = 0
    session.attach({
      owner: true,
      fr: false,
      block: () => ({}) as never,
      restore: () => {},
      copyLink: () => {},
      changed: () => changes++,
    })
    forgetChatWorkspaces('i', 'gone', storage)
    // A mounted panel drops the forgotten content instead of freezing on it.
    expect(changes).toBe(1)
    expect(session.view).toEqual([{
      text: 'This conversation is no longer available.',
      style: 'callout',
      tone: 'danger',
      icon: '⛔',
    }])
    expect(workspaceAnnouncement(session.model, session.view)).toEqual({
      text: 'This conversation is no longer available.',
      assertive: true,
    })
    expect(session.dispatch('reload')).toBe(false)
    expect(readWorkspaceCache(storage, partition, Date.now())).toBeUndefined()
    expect(readWorkspaceCache(storage, other, Date.now())).toBeUndefined()
    expect(readWorkspaceCache(storage, kept, Date.now())).toEqual({ book })
    expect(replyWorkspace(partition, deps)).not.toBe(session)
    // An owner's copy never serves the same account once it is a member.
    expect(readWorkspaceCache(storage, { ...kept, role: 'member' }, Date.now())).toBeUndefined()
  })

  it('restores compatible saved edits and copies a link to the block', async () => {
    const h = await opened()
    h.session.dispatch('reload')
    await h.respond({
      ...book,
      private: [{
        blockId: preview.id,
        revision: 4,
        source,
        values: { cache: true },
        scenarios: [{ draft: 'Scenario', values: {} }],
        note: 'Kept',
        anchor: '',
        pinned: true,
        days: 30,
      }],
    })
    expect(h.session.model.form?.note).toBe('Kept')
    h.session.dispatch('restore')
    expect(h.restored).toEqual([{ values: { cache: true }, scenarios: [{ draft: 'Scenario', values: {} }] }])
    h.session.dispatch('copy')
    expect(h.links).toEqual([preview.id])
  })

  it('builds a block link and opens it once, in the latest message holding the block', () => {
    const link = blockLink('https://cairn.test/installations/x/chats/plan?question=q#end', 'estimate')
    expect(link).toBe('https://cairn.test/installations/x/chats/plan?block=estimate')
    const opened: string[] = []
    const deferred: Array<() => void> = []
    const follow = (href: string, blockId: string, message: string) =>
      claimBlockLink(href, blockId, () => opened.push(message), run => deferred.push(run))
    const flush = () => deferred.splice(0).forEach(run => run())

    follow(link, 'other', 'm0')
    follow(link, 'estimate', 'm1')
    follow(link, 'estimate', 'm2')
    flush()
    expect(opened).toEqual(['m2'])
    follow(link, 'estimate', 'm3')
    flush()
    expect(opened).toEqual(['m2'])
    // After navigating to an address without a block, the same link opens again.
    follow('https://cairn.test/installations/x/chats/plan', 'estimate', 'm1')
    follow(link, 'estimate', 'm1')
    flush()
    expect(opened).toEqual(['m2', 'm1'])

    // Leaving before the deferred callback runs cancels the pending open.
    follow('https://cairn.test/installations/x/chats/plan', 'estimate', 'm1')
    follow(link, 'estimate', 'm3')
    releaseBlockLink()
    flush()
    expect(opened).toEqual(['m2', 'm1'])

    // Switching to another block link before the first timer fires does not consume the second early,
    // and unmounting a later block lets an earlier mounted block still open.
    const linkB = blockLink('https://cairn.test/installations/x/chats/plan', 'other')
    follow(link, 'estimate', 'mA')
    const firstTimer = deferred.shift()!
    const cancelSecond = follow(linkB, 'other', 'mB2')
    follow(linkB, 'other', 'mB1')
    cancelSecond()
    // The stale timer for link A ignores link B.
    firstTimer()
    expect(opened).toEqual(['m2', 'm1'])
    flush()
    expect(opened).toEqual(['m2', 'm1', 'mB1'])
  })

  it('keeps an in-flight load waiting when show() runs with a book-less cached snapshot', async () => {
    const h = harness()
    h.session.show()
    // First load fails and caches a book-less model.
    await h.fail(new ApiError('Unavailable', 503))
    expect(h.session.model.book).toBeUndefined()
    expect(readWorkspaceCache(h.storage, h.partition, now)).toBeDefined()

    // Second load is in flight when show() runs again (e.g. remount).
    h.session.dispatch('reload')
    expect(h.session.busy).toBe(true)
    h.session.show()
    expect(h.session.model.waiting).toEqual({ op: 'list' })
    await h.respond(book)
    expect(h.session.model.book).toEqual(book)
    expect(h.session.busy).toBe(false)
  })

  it('keeps owner-only tabs out of a member view', async () => {
    const member = await opened({ owner: false })
    expect(member.session.view).toContainEqual(expect.objectContaining({ text: 'My view', style: 'tab', selected: true }))
    expect(member.texts()).not.toContain('Live data')
    const owner = await opened({ owner: true })
    expect(owner.texts()).toContain('Live data')
    owner.session.dispatch('tab:data')
    owner.session.setField('kind', 'task')
    owner.session.dispatch('load')
    expect(owner.requests.at(-1)).toMatchObject({
      manage: false,
      args: {
        op: 'query',
        kind: 'task',
        id: 'self',
        limit: 20,
      },
    })
  })

  it('ignores document-lifetime aborts without persisting an unknown-outcome retry marker', async () => {
    const storage = new MemoryStorage()
    let controller = new AbortController()
    const h = harness({ storage, signal: () => controller.signal })
    h.session.show()
    await h.respond(book)

    h.session.dispatch('save')
    expect(h.session.busy).toBe(true)
    // Simulate pagehide aborting the fetch, then BFCache pageshow replacing the controller
    // before the rejected promise settles.
    const departing = controller
    departing.abort()
    controller = new AbortController()
    await h.fail(new DOMException('The operation was aborted.', 'AbortError'))

    expect(h.session.busy).toBe(false)
    expect(h.session.model.waiting).toBeUndefined()
    expect(h.session.model.retry).toBeUndefined()
    expect(h.session.model.stale).toBe(true)
    expect(readWorkspaceCache(storage, h.partition, now)).not.toHaveProperty('retry')
  })
})
