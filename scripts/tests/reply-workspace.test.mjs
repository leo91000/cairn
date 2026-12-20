import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import interactive from '../../packages/interactive/reply.js'
import workspace from '../../packages/interactive/workspace.js'

const DAY = 86_400_000
const guide = readFileSync(new URL('../../packages/interactive/guide.md', import.meta.url), 'utf8')

function preview(source, values = {}, extra = {}) {
  return JSON.parse(interactive(JSON.stringify({ source, values, ...extra })))
}

function document(nodes, summary = 'Plan') {
  return JSON.stringify({
    version: 1,
    id: 'plan',
    summary,
    nodes,
  })
}

const slider = {
  kind: 'slider',
  id: 'scale',
  label: 'Scale',
  min: 0,
  max: 10,
  value: 2,
}
const machine = {
  kind: 'machine',
  id: 'flow',
  label: 'Flow',
  source: 'Spec v2',
  states: [
    { id: 'idle', label: 'Idle', next: ['run'] },
    { id: 'run', label: 'Running', next: ['idle', 'done'] },
    { id: 'done', label: 'Done' },
  ],
}

function blockFor(source, values = {}) {
  const report = preview(source, values)
  return {
    id: 'plan',
    revision: report.revision,
    source,
    values,
    scenarios: [],
    anchor: '',
    draft: report.draft,
    valid: report.valid,
  }
}

const requestId = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`

// In-memory notebook with the response shapes and revision rules of
// crates/installation/src/interactive_reply/notebook.rs.
function notebook(actor = 'reader') {
  const views = new Map()
  const shared = new Map()
  const receipts = new Map()
  let clock = 1_000
  const list = () => ({ actor, private: [...views.values()], shared: [...shared.values()] })
  const fail = (status, message) => {
    throw Object.assign(new Error(message), { status })
  }

  function handle(args) {
    if (args.op === 'list')
      return list()
    const {
      op,
      requestId: id,
      blockId,
      expectedRevision,
      ...change
    } = args
    const digest = JSON.stringify(args)
    const previous = receipts.get(id)
    if (previous) {
      if (previous.digest !== digest)
        fail(409, 'That request ID was used with different content.')
      return { ...list(), receipt: { requestId: id, revision: previous.revision, replayed: true } }
    }

    const space = op === 'save' || op === 'delete' ? views : shared
    const current = space.get(blockId)
    if (!current && (op === 'delete' || op === 'revoke'))
      return { ...list(), receipt: { requestId: id, revision: 0, replayed: false } }
    if ((current?.revision ?? 0) !== expectedRevision)
      fail(409, 'This view changed. Reload and review before saving.')
    const time = ++clock
    const revision = time
    if (op === 'save') {
      const { days, ...saved } = change
      views.set(blockId, {
        blockId,
        revision,
        ...saved,
        updatedAt: time,
        expiresAt: time + (days ?? 30) * DAY,
      })
    }
    else if (op === 'delete') {
      views.delete(blockId)
    }
    else if (op === 'publish') {
      shared.set(blockId, {
        blockId,
        author: actor,
        revision,
        sourceRevision: revision,
        text: change.text,
        anchor: change.anchor,
        ...(change.blockRevision ? { blockRevision: change.blockRevision } : {}),
        updatedAt: time,
        expiresAt: time + (change.days ?? 7) * DAY,
        comments: current?.comments ?? [],
      })
    }
    else if (op === 'revoke') {
      shared.delete(blockId)
    }
    else if (op === 'comment') {
      current.comments.push({
        id,
        actor,
        anchor: change.anchor,
        text: change.text,
        sourceRevision: current.sourceRevision,
        resolved: false,
      })
      current.revision = revision
    }
    else if (op === 'decide') {
      current.decision = { actor, text: change.text }
      current.revision = revision
    }

    receipts.set(id, { digest, revision })
    return { ...list(), receipt: { requestId: id, revision, replayed: false } }
  }

  return {
    handle,
    views,
    shared,
    write: (key, value) => views.set(key, value),
  }
}

function session({
  owner = false,
  fr = false,
  source = document([slider]),
  server = notebook(),
} = {}) {
  let model = {}
  let n = 0
  const state = {
    block: blockFor(source),
    owner,
    fr,
    server,
    get model() {
      return model
    },
  }

  state.step = (event, extra = {}) => {
    n++
    const output = JSON.parse(workspace(JSON.stringify({
      event,
      model,
      block: state.block,
      owner: state.owner,
      chat: 'chat-1',
      uuid: requestId(n),
      now: 1_700_000_000_000 + n,
      fr: state.fr,
      ...extra,
    }), interactive))
    model = output.model
    if (output.request)
      state.pending = output.request
    return output
  }

  state.form = (fields) => {
    Object.assign(model.form, fields)
  }

  state.edit = (values) => {
    state.block = blockFor(state.block.source, values)
  }

  state.receive = response => state.step('received', { response })
  state.fail = (status, message = 'Failed') => state.step('failed', { failure: status ? { status, message } : { message } })
  // Deliver the pending request to the fake notebook and return the rendered result.
  state.reply = () => {
    const { args } = state.pending
    try {
      return state.receive(server.handle(args))
    }
    catch (error) {
      return state.fail(error.status, error.message)
    }
  }

  state.act = (event) => {
    const output = state.step(event)
    return output.request ? state.reply() : output
  }

  return state
}

const texts = output => output.view.filter(item => !item.action && !item.name).map(item => item.text)
const actions = output => output.view.filter(item => item.action).map(item => item.action)
const fields = output => output.view.filter(item => item.name).map(item => item.name)

function opened(options) {
  const s = session(options)
  const first = s.step('open')
  expect(first.request).toEqual({ manage: false, args: { op: 'list' } })
  s.reply()
  return s
}

describe('reply workspace: private views', () => {
  it('shows a failure as an error and a later local warning as a warning', () => {
    const s = opened()
    s.step('save')
    const failed = s.fail(500, 'Boom')
    expect(failed.view).toContainEqual(expect.objectContaining({ text: 'Boom', style: 'callout', tone: 'danger' }))
    s.form({ days: '0' })
    const warned = s.step('save')
    const warning = warned.view.find(item => item.style === 'callout' && item.text !== 'Stale snapshot · refresh to verify access')
    expect(warning).toMatchObject({ tone: 'warn', icon: '⚠️' })
  })

  it('reloads the list first and shows reader tabs', () => {
    const s = session()
    expect(actions(s.step('render'))).toEqual(['reload'])
    expect(s.step('open').request).toEqual({ manage: false, args: { op: 'list' } })
    const output = s.reply()
    expect(actions(output)).toEqual(expect.arrayContaining(['tab:private', 'tab:discussion', 'reload', 'save', 'auto']))
    expect(actions(output)).not.toContain('tab:data')
    expect(texts(output)).toContain('No local changes')
    expect(texts(output)).toContain('reader · chat-1')
  })

  it('saves with expectedRevision and requestId and keeps the chosen retention', () => {
    const s = opened()
    s.edit({ scale: 5 })
    s.form({ note: 'Check later', days: '90' })
    expect(texts(s.step('render'))).toContain('Unsaved changes')
    const first = s.step('save')
    expect(first.request.manage).toBe(true)
    expect(first.request.args).toEqual({
      op: 'save',
      blockId: 'plan',
      expectedRevision: 0,
      requestId: requestId(4),
      source: s.block.source,
      values: { scale: 5 },
      note: 'Check later',
      anchor: '',
      pinned: false,
      days: 90,
      scenarios: [],
    })
    const saved = s.reply()
    expect(texts(saved)).toEqual(expect.arrayContaining(['Saved', 'No local changes']))
    const revision = s.server.views.get('plan').revision

    s.form({ note: 'Updated' })
    const second = s.step('save').request.args
    expect(second.expectedRevision).toBe(revision)
    expect(second.requestId).not.toBe(first.request.args.requestId)
    s.reply()

    // Retention is restored from the saved expiry after a reload.
    s.step('reload')
    s.reply()
    expect(s.model.form.days).toBe('90')
    expect(s.model.form.note).toBe('Updated')
    expect(texts(s.step('render'))).toContain('No local changes')
  })

  it('treats server key order as the same saved content', () => {
    const server = notebook()
    const s = opened({ server, source: document([slider, { ...slider, id: 'other' }]) })
    s.edit({ scale: 3, other: 4 })
    s.step('save')
    s.reply()
    // The notebook returns a BTreeMap with sorted keys. The host keeps edit order.
    server.views.get('plan').values = { other: 4, scale: 3 }
    expect(Object.keys(s.block.values)).toEqual(['scale', 'other'])
    s.step('reload')
    s.reply()
    expect(texts(s.step('render'))).toContain('No local changes')
  })

  it('autosaves on tick only when dirty, valid, idle and not in conflict', () => {
    const s = opened()
    expect(s.step('auto').delay).toBe(3000)
    expect(s.step('tick').request).toBeUndefined()

    s.edit({ scale: 6 })
    const tick = s.step('tick')
    expect(tick.request.args).toMatchObject({ op: 'save', values: { scale: 6 }, expectedRevision: 0 })
    // A second tick while the save is in flight must not resend the same revision.
    expect(s.step('tick').request).toBeUndefined()
    s.reply()
    expect(s.step('tick').request).toBeUndefined()

    s.block = { ...blockFor(s.block.source, { scale: 7 }), valid: false }
    expect(s.step('tick').request).toBeUndefined()
  })

  it('blocks saving and autosave after a 409 until the reader reloads', () => {
    const server = notebook()
    const s = opened({ server })
    s.step('auto')
    s.edit({ scale: 4 })
    // Another device saved meanwhile.
    server.write('plan', {
      blockId: 'plan',
      revision: 50,
      source: s.block.source,
      values: { scale: 9 },
      scenarios: [],
      note: '',
      anchor: '',
      pinned: false,
      updatedAt: 1,
      expiresAt: 1 + DAY,
    })
    const conflict = s.act('tick')
    expect(s.model.conflict).toBe(true)
    expect(texts(conflict)).toContain('Revision changed. Copy your edits before reloading.')
    expect(actions(conflict)).not.toContain('save')
    expect(actions(conflict)).not.toContain('auto')
    expect(s.step('save').request).toBeUndefined()
    expect(s.step('auto').request).toBeUndefined()
    expect(s.model.autosave).toBe(false)

    // Reopening the panel after a page reload keeps the conflicted draft and its note.
    s.form({ note: 'Typed before the conflict' })
    s.step('open')
    s.reply()
    expect(s.model.conflict).toBe(true)
    expect(s.model.form.note).toBe('Typed before the conflict')

    s.step('reload')
    const reloaded = s.reply()
    expect(s.model.conflict).toBe(false)
    expect(actions(reloaded)).toContain('save')
    // The block still shows this device's edits, not the saved view: no
    // autosave, and saving replaces the view only after a review.
    expect(actions(reloaded)).not.toContain('auto')
    expect(texts(reloaded)).toContain('The saved view differs from the block. Restore it, or save to replace it.')
    expect(s.step('auto').request).toBeUndefined()
    expect(s.act('tick').request).toBeUndefined()
    expect(s.step('save').request).toBeUndefined()
    expect(s.model.confirm).toBe('replace')
    // An edit made while the review shows is never saved unseen.
    s.edit({ scale: 6 })
    expect(s.step('confirm').request).toBeUndefined()
    expect(s.model.message).toBe('The block changed during the review. Save again to review the current values.')
    s.edit({ scale: 4 })
    s.step('save')
    expect(s.model.confirm).toBe('replace')
    expect(s.step('confirm').request.args).toMatchObject({ op: 'save', expectedRevision: 50, values: { scale: 4 } })
  })

  it('treats a private view another device saved during a discussion reload as a conflict', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 4 })
    s.form({ note: 'Unsaved thought' })
    server.write('plan', {
      blockId: 'plan',
      revision: 60,
      source: s.block.source,
      values: { scale: 9 },
      scenarios: [],
      note: '',
      anchor: '',
      pinned: false,
      updatedAt: 1,
      expiresAt: 1 + DAY,
    })
    s.model.sharedChanged = true
    expect(s.step('refreshShared').request.args).toEqual({ op: 'list' })
    const reloaded = s.reply()
    expect(s.model.conflict).toBe(true)
    expect(s.model.form.note).toBe('Unsaved thought')
    expect(actions(reloaded)).not.toContain('save')
    expect(s.step('save').request).toBeUndefined()
    expect(s.act('tick').request).toBeUndefined()
  })

  it('turns a lost write response into an unknown outcome and retries the identical request', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 8 })
    const original = s.step('save').request
    // The write commits but the response is lost.
    server.handle(original.args)
    const unknown = s.fail(undefined, 'Network error')
    expect(actions(unknown)).toEqual(['retry'])
    expect(texts(unknown)).toContain('Unknown outcome. Reconcile this request before editing.')
    expect(unknown.delay).toBeUndefined()

    expect(s.step('tick').request).toBeUndefined()
    const retry = s.step('retry')
    expect(retry.request).toEqual(original)
    s.fail(503, 'Unavailable')
    const again = s.step('retry')
    expect(again.request).toEqual(original)
    const replayed = server.handle(again.request.args)
    expect(replayed.receipt.replayed).toBe(true)
    const done = s.receive(replayed)
    expect(s.model.retry).toBeUndefined()
    expect(texts(done)).toContain('No local changes')
  })

  it('says a refused check leaves the original outcome unknown', () => {
    const s = opened()
    s.edit({ scale: 8 })
    s.step('save')
    s.fail(undefined, 'Network error')
    expect(s.model.retry).toMatchObject({ op: 'save' })
    s.step('retry')
    const refused = s.fail(403, 'Agent access required.')
    expect(s.model.retry).toBeUndefined()
    expect(texts(refused).join('\n')).toContain('This does not tell whether the original request applied. Reload to see the saved state.')
    expect(refused.view).toContainEqual(expect.objectContaining({ style: 'callout', tone: 'danger', text: expect.stringContaining('Agent access required.') }))
  })

  it('keeps a lost retention-only save to check until the list shows the new expiry', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 8 })
    s.step('save')
    s.reply()

    // Only the retention changes, and the request never reaches the server.
    s.form({ days: '90' })
    const lost = s.step('save').request
    expect(lost.args.days).toBe(90)
    s.fail(undefined, 'Network error')
    s.step('reload')
    s.reply()
    expect(s.model.retry).toMatchObject({ op: 'save', days: 90 })

    // Once the server applied it, the list settles the check.
    server.handle(lost.args)
    s.step('reload')
    s.reply()
    expect(s.model.retry).toBeUndefined()

    // Re-saving unchanged content to extend expiry does not settle until revision advances.
    const extend = s.step('save').request
    s.fail(undefined, 'Network error')
    s.step('reload')
    s.reply()
    expect(s.model.retry).toEqual(extend.args)
  })

  it('treats a replayed save answered with another device\'s newer view as a conflict', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 8 })
    const original = s.step('save').request
    server.handle(original.args)
    s.fail(undefined, 'Network error')
    // Another device saved over it before this one checked.
    const current = server.views.get('plan')
    server.write('plan', { ...current, revision: current.revision + 100, values: { scale: 3 } })
    s.step('retry')
    const checked = s.reply()
    expect(s.model.retry).toBeUndefined()
    expect(s.model.conflict).toBe(true)
    expect(texts(checked)).not.toContain('No local changes')
    expect(s.step('save').request).toBeUndefined()
  })

  it('requires restoring or reviewing before replacing an initial save recovered after reload', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 10 })
    s.step('save')
    // The initial save never reached the server.
    s.fail(undefined, 'Network error')
    expect(s.model.retry).toMatchObject({ op: 'save', values: { scale: 10 } })

    // After a reload the block shows its defaults and m.saving was dropped from cache.
    delete s.model.saving
    s.block = blockFor(s.block.source)
    s.step('open')
    s.reply()
    expect(s.model.retry).toMatchObject({ op: 'save', values: { scale: 10 } })

    // Checking the original request saves { scale: 10 }, while the block still shows defaults.
    s.step('retry')
    const recovered = s.reply()
    expect(s.model.retry).toBeUndefined()
    expect(s.model.unrestored).toBe(true)
    expect(texts(recovered)).toContain('The saved view differs from the block. Restore it, or save to replace it.')
    expect(actions(recovered)).not.toContain('auto')
    expect(s.step('save').request).toBeUndefined()
    expect(s.model.confirm).toBe('replace')
  })

  it('keeps m.retry and marks stale when a retry receives 429, while a first 429 does not', () => {
    const s = opened()
    s.edit({ scale: 8 })
    s.step('save')
    // A first write rejected by the rate limiter never ran.
    s.fail(429, 'Too many requests')
    expect(s.model.retry).toBeUndefined()

    const original = s.step('save').request
    s.fail(undefined, 'Network error')
    expect(s.model.retry).toEqual(original.args)

    // Retrying the lost write and hitting 429 leaves the original outcome unknown.
    expect(s.step('retry').request).toEqual(original)
    const limited = s.fail(429, 'Too many requests')
    expect(s.model.retry).toEqual(original.args)
    expect(s.model.stale).toBe(true)
    expect(actions(limited)).toEqual(['retry'])
  })

  it('clears conflict on a successful delete and bases post-reload retry on the saved request', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 5 })
    s.form({ note: 'v1' })
    s.step('save')
    // User types more while the save is in flight; then the response drops.
    s.form({ note: 'v1 + unsaved' })
    s.fail(undefined, 'Network error')

    // After reload m.saving is stripped; checking the original request bases baseline on req.note ('v1').
    delete s.model.saving
    s.step('retry')
    const checked = s.reply()
    expect(s.model.form.note).toBe('v1 + unsaved')
    expect(texts(checked)).toContain('Unsaved changes')

    // A conflict cleared by deleting a view that already disappeared restores saving.
    server.views.clear()
    s.model.conflict = true
    s.step('remove')
    expect(s.step('confirm').request.args.op).toBe('delete')
    const deleted = s.reply()
    expect(s.model.conflict).toBe(false)
    expect(actions(deleted)).toContain('save')
  })

  it('keeps pin star in icon and omits leading newline on unanchored shared views', () => {
    const server = notebook()
    const s = opened({ server })
    const pinned = s.step('pin')
    const pinButton = pinned.view.find(item => item.action === 'pin')
    expect(pinButton.icon).toBe('★')
    expect(pinButton.text).toBe('Unpin')

    s.step('tab:discussion')
    s.form({ share: 'Summary only', publicAnchor: '' })
    s.step('showShare')
    s.step('confirm')
    const published = s.reply()
    const bubble = published.view.find(item => item.style === 'bubble')
    expect(bubble.text).toBe('Summary only')
  })

  it('leaves the unknown outcome once the installation answers the retry', () => {
    const s = opened()
    s.edit({ scale: 8 })
    s.step('save')
    s.fail(undefined, 'Network error')
    expect(s.step('retry').request.args.op).toBe('save')
    // Writes were switched off meanwhile: a definite refusal, nothing left to retry.
    const refused = s.fail(403, 'Workspace writes are switched off.')
    expect(s.model.retry).toBeUndefined()
    expect(actions(refused)).not.toEqual(['retry'])
    expect(texts(refused).join('\n')).toContain('Workspace writes are switched off.')
  })

  it.each([401, 410])('treats %i as revoked access', (status) => {
    const s = opened()
    s.form({ note: 'secret' })
    s.step('save')
    const output = s.fail(status, 'Conversation unavailable.')
    expect(output).toEqual({
      model: { revoked: true, message: 'Conversation unavailable.', alert: 'Conversation unavailable.' },
      view: [{
        text: 'Conversation unavailable.',
        style: 'callout',
        tone: 'danger',
        icon: '⛔',
      }],
    })
    expect(actions(s.step('render'))).toEqual(['reload'])
  })

  it.each([403, 404])('revokes on %i only when the list itself is refused', (status) => {
    const s = opened()
    s.form({ note: 'keep me' })
    s.step('save')
    const kept = s.fail(status, 'Refused')
    expect(kept.model.revoked).toBeUndefined()
    expect(s.model.form.note).toBe('keep me')
    expect(texts(kept)).toContain('Refused')
    s.step('reload')
    expect(s.fail(status, 'Conversation unavailable.').model).toEqual({
      revoked: true,
      message: 'Conversation unavailable.',
      alert: 'Conversation unavailable.',
    })
  })

  it('ignores a response that does not match the waiting command', () => {
    const s = opened()
    s.edit({ scale: 2 })
    s.step('save')
    // A query page is not a notebook. Keep the book and offer to reconcile.
    const output = s.receive({ rows: [], columns: [], total: 0 })
    expect(s.model.book.private).toEqual([])
    expect(s.model.retry.op).toBe('save')
    expect(actions(output)).toEqual(['retry'])
    // A book without private views still renders.
    s.model.book = { actor: 'reader' }
    delete s.model.retry
    expect(() => s.step('compare:other')).not.toThrow()
  })

  it('clears the restore prompt once the saved values are back, whatever the selection', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 4 })
    s.block.anchor = 'row 2'
    s.step('save')
    s.reply()

    // After a page reload the block shows its defaults and no selection.
    s.block = blockFor(s.block.source)
    s.step('open')
    expect(texts(s.reply())).toContain('The saved view differs from the block. Restore it, or save to replace it.')
    s.step('restore')
    s.block = blockFor(s.block.source, { scale: 4 })
    const restored = s.step('render')
    expect(texts(restored)).not.toContain('The saved view differs from the block. Restore it, or save to replace it.')
    expect(s.model.unrestored).toBe(false)
    expect(actions(restored)).toContain('auto')
  })

  it('restores compatible edits and discards incompatible ones after a revision', () => {
    const server = notebook()
    const before = document([slider, machine])
    const s = opened({ server, source: before })
    s.edit({ scale: 4, flow: { focus: 'run' } })
    s.block.scenarios = [{ draft: 'A', values: { scale: 1 } }]
    s.step('save')
    s.reply()

    // Same source restores values and scenarios.
    const same = s.step('restore')
    expect(same.restore).toEqual({ values: { scale: 4, flow: { focus: 'run' } }, scenarios: [{ draft: 'A', values: { scale: 1 } }] })

    // The machine changed. Its focus is discarded, the slider edit survives.
    const after = document([slider, { ...machine, states: [...machine.states.slice(0, 2), { id: 'done', label: 'Finished' }] }])
    s.block = blockFor(after)
    const output = s.step('restore')
    expect(output.restore).toEqual({ values: { scale: 4 }, scenarios: [] })
    expect(texts(output)).toContain('Review changed fields · flow')
    expect(s.model.autosave).toBe(false)
    // A different source never offers autosave over the saved view.
    expect(actions(output)).not.toContain('auto')
  })

  it('compares saved views and keeps the exact diff open across renders', () => {
    const server = notebook()
    const s = opened({ server })
    s.form({ note: 'Mine' })
    s.edit({ scale: 3 })
    s.step('save')
    s.reply()
    server.write('other', {
      blockId: 'other',
      revision: 2,
      source: document([slider], 'Other plan').replace('"plan"', '"other"'),
      values: { scale: 1 },
      scenarios: [],
      note: 'Earlier',
      anchor: '',
      pinned: true,
      updatedAt: 1,
      expiresAt: DAY,
    })
    s.step('reload')
    const listed = s.reply()
    expect(actions(listed)).toEqual(expect.arrayContaining(['compare:plan', 'compare:other']))

    const compared = s.step('compare:other')
    expect(texts(compared)).toContain('Saved recommendation · other')
    expect(texts(compared)).toContain('Other plan')
    expect(texts(compared).some(text => text.startsWith('− '))).toBe(false)

    const diff = s.step('diff')
    const minus = texts(diff).find(text => text.startsWith('− '))
    const plus = texts(diff).find(text => text.startsWith('+ '))
    expect(minus).toContain('"note": "Earlier"')
    expect(minus).toContain('Other plan')
    expect(plus).toContain('"scale": 3')
    expect(actions(diff)).toContain('diff')
    expect(texts(s.step('render')).some(text => text.startsWith('− '))).toBe(true)
    expect(texts(s.step('tick')).some(text => text.startsWith('− '))).toBe(true)
    expect(texts(s.step('diff')).some(text => text.startsWith('− '))).toBe(false)
  })

  it('counts edits made before opening, or kept after deleting the view, as unsaved', () => {
    const server = notebook()
    const s = session({ server })
    // The reader edits the block before opening the workspace: there is no saved view yet.
    s.edit({ scale: 5 })
    s.step('open')
    expect(texts(s.reply())).toContain('Unsaved changes')
    s.step('auto')
    expect(s.step('tick').request.args).toMatchObject({ op: 'save', values: { scale: 5 }, expectedRevision: 0 })
    s.reply()
    expect(texts(s.step('render'))).toContain('No local changes')

    // Deleting the view leaves the block's edits unsaved again, and autosave can keep them.
    s.step('remove')
    expect(s.step('confirm').request.args.op).toBe('delete')
    s.reply()
    expect(server.views.has('plan')).toBe(false)
    expect(texts(s.step('render'))).toContain('Unsaved changes')
    s.step('auto')
    expect(s.step('tick').request.args).toMatchObject({ op: 'save', values: { scale: 5 }, expectedRevision: 0 })

    // An unedited block without a saved view has nothing to save.
    const fresh = opened()
    expect(texts(fresh.step('render'))).toContain('No local changes')
    fresh.step('auto')
    expect(fresh.step('tick').request).toBeUndefined()
  })

  it('keeps a saved selection the reader has not restored, without marking the view changed', () => {
    const server = notebook()
    const s = opened({ server })
    s.edit({ scale: 4 })
    s.block.anchor = 'row 2'
    s.step('save')
    s.reply()

    // After a page reload the block has no selection. Restoring brings back the values only.
    s.block = blockFor(s.block.source)
    s.step('open')
    s.reply()
    s.step('restore')
    s.block = blockFor(s.block.source, { scale: 4 })
    const restored = s.step('render')
    expect(texts(restored)).toContain('No local changes')
    s.step('auto')
    expect(s.step('tick').request).toBeUndefined()

    // A later edit saves without erasing the saved selection.
    s.edit({ scale: 5 })
    expect(s.step('tick').request.args).toMatchObject({ op: 'save', values: { scale: 5 }, anchor: 'row 2' })
    s.reply()
    expect(server.views.get('plan').anchor).toBe('row 2')
    expect(texts(s.step('render'))).toContain('No local changes')

    // A new selection is a change, and replaces the saved one.
    s.block.anchor = 'row 3'
    expect(texts(s.step('render'))).toContain('Unsaved changes')
    expect(s.step('tick').request.args).toMatchObject({ values: { scale: 5 }, anchor: 'row 3' })
  })

  it('rounds relative times before choosing the unit', () => {
    const s = opened({ fr: false })
    s.step('tab:discussion')
    const at = (seconds) => {
      s.model.listedAt = 1_700_000_000_000 + seconds * 1000
      return texts(s.step('render')).find(text => text.startsWith('Discussion as of '))
    }

    expect(at(-30)).toBe('Discussion as of just now')
    expect(at(-60)).toBe('Discussion as of 1 min ago')
    expect(at(-3500)).toBe('Discussion as of 58 min ago')
    expect(at(-3570)).toBe('Discussion as of 1 h ago')
    expect(at(-5400)).toBe('Discussion as of 2 h ago')
    expect(at(-86_000)).toBe('Discussion as of 1 day ago')
    expect(at(-108_000)).toBe('Discussion as of 1 day ago')
    expect(at(-144_000)).toBe('Discussion as of 2 days ago')
    expect(at(3570)).toBe('Discussion as of in 1 h')
    s.fr = true
    s.model.listedAt = 1_700_000_000_000 - 86_000_000
    expect(texts(s.step('render'))).toContain('Discussion mise à jour il y a 1 j')
  })

  it('uses French strings', () => {
    const s = session({ fr: true, owner: true })
    expect(s.step('render').view).toEqual([{
      action: 'reload',
      text: 'Recharger',
      style: 'primary',
      icon: '↻',
    }])
    s.step('open')
    const output = s.reply()
    expect(output.view.map(item => item.text)).toEqual(expect.arrayContaining(['Ma vue', 'Discussion', 'Données', 'Fichiers', 'Limites', 'Aucune modification locale', 'Enregistrer pour moi']))
    // Tabs carry their state and icon; the text stays plain.
    expect(output.view.filter(item => item.style === 'tab').map(item => [item.text, !!item.selected, item.icon])).toEqual([['Ma vue', true, '✏️'], ['Discussion', false, '💬'], ['Données', false, '📡'], ['Fichiers', false, '📄'], ['Limites', false, '⚖️']])
    expect(texts(s.step('tab:discussion'))).toContain('Discussion mise à jour à l’instant')
    const review = s.step('remove')
    expect(texts(review)).toContain('Supprimer définitivement votre vue privée ?')
    expect(review.view.map(item => item.text)).toEqual(expect.arrayContaining(['Confirmer', 'Retour']))
  })
})

describe('reply workspace: reviewed shared actions', () => {
  it('requires the review step for delete, publish, revoke, comment and decide', () => {
    const server = notebook()
    const s = opened({ server })
    s.step('save')
    s.reply()

    for (const direct of ['delete', 'publish', 'revoke', 'comment', 'decide', 'configure', 'respond:delete'])
      expect(s.step(direct).request).toBeUndefined()
    expect(s.model.confirm).toBeUndefined()

    const review = s.step('remove')
    expect(actions(review)).toEqual(['confirm', 'dismiss'])
    expect(texts(review)).toEqual(expect.arrayContaining(['Cairn review · reader → chat-1', 'Delete your private view permanently?']))
    expect(review.delay).toBeUndefined()
    expect(s.step('dismiss').request).toBeUndefined()
    expect(s.model.confirm).toBeUndefined()
    s.step('remove')
    expect(s.step('confirm').request.args).toMatchObject({ op: 'delete', expectedRevision: server.views.get('plan').revision })
    s.reply()
    expect(server.views.size).toBe(0)

    s.step('tab:discussion')
    s.form({ share: 'Redacted excerpt', expiry: '3', publicAnchor: 'row 2' })
    const share = s.step('showShare')
    expect(texts(share).join('\n')).toContain('"text": "Redacted excerpt"')
    expect(s.step('confirm').request.args).toMatchObject({
      op: 'publish',
      text: 'Redacted excerpt',
      anchor: 'row 2',
      days: 3,
      expectedRevision: 0,
    })
    const published = s.reply()
    expect(texts(published)).toContain('row 2\nRedacted excerpt')

    s.form({ response: 'Looks right' })
    expect(texts(s.step('respond:comment'))).toContain('Looks right\nrow 2')
    const comment = s.step('confirm')
    expect(comment.request.args).toMatchObject({
      op: 'comment',
      text: 'Looks right',
      anchor: 'row 2',
      expectedRevision: server.shared.get('plan').revision,
    })
    const commented = s.reply()
    expect(actions(commented)).toContain(`resolve:${comment.request.args.requestId}`)
    expect(s.model.form.response).toBe('')

    s.form({ response: 'Ship it' })
    s.step('respond:decide')
    expect(s.step('confirm').request.args).toMatchObject({ op: 'decide', text: 'Ship it' })
    const decided = s.reply()
    expect(decided.view).toContainEqual(expect.objectContaining({
      text: 'Ship it',
      style: 'decision',
      who: 'reader',
      icon: '✅',
    }))
    expect(actions(decided)).not.toContain('respond:decide')

    // A draft reply survives other discussion writes: only comment and decide use it.
    s.form({ response: 'Draft follow-up' })
    s.step('withdraw')
    expect(s.step('confirm').request.args).toMatchObject({ op: 'revoke' })
    s.reply()
    expect(server.shared.size).toBe(0)
    expect(s.model.form.response).toBe('Draft follow-up')
  })

  it('asks for text before reviewing an empty share, comment, decision or file', () => {
    const s = opened({ owner: true })
    const discussion = s.step('tab:discussion')
    // A friendly relative time, with the exact instant kept for a tooltip.
    expect(discussion.view).toContainEqual(expect.objectContaining({ text: 'Discussion as of just now', style: 'meta', title: expect.stringMatching(/^20\d\d-/) }))
    expect(actions(discussion)).toContain('refreshShared')
    expect(texts(s.step('showShare'))).toContain('Write the text to share first.')
    expect(s.model.confirm).toBeUndefined()
    s.form({ share: 'Recommendation' })
    s.step('showShare')
    s.step('confirm')
    s.reply()
    expect(texts(s.step('respond:comment'))).toContain('Write a comment or decision first.')
    expect(s.model.confirm).toBeUndefined()
    expect(s.step('comment').request).toBeUndefined()
    s.step('tab:files')
    s.form({ title0: 'Notes', text0: ' ' })
    const files = s.step('prepare')
    expect(texts(files)).toContain('Give each file a title and content.')
    expect(files.request).toBeUndefined()
  })

  it('treats removing an already expired view as done, not as a conflict', () => {
    const server = notebook()
    const s = opened({ server })
    s.step('tab:discussion')
    s.form({ share: 'Recommendation' })
    s.step('showShare')
    s.step('confirm')
    s.reply()

    // The view expires on the server while this device still lists it.
    server.shared.clear()
    s.step('withdraw')
    expect(s.step('confirm').request.args).toMatchObject({ op: 'revoke' })
    s.reply()
    expect(s.model.conflict).toBeFalsy()
    expect(s.model.message).toBe('Recorded')
  })

  it('marks a shared view of an earlier block revision and asks for a republication before deciding', () => {
    const server = notebook()
    const s = opened({ server })
    s.step('tab:discussion')
    s.form({ share: 'Recommendation' })
    s.step('showShare')
    expect(s.step('confirm').request.args.blockRevision).toBe(s.block.revision)
    s.reply()
    expect(actions(s.step('render'))).toContain('respond:decide')

    // A later message reuses the block ID with another recommendation.
    s.block = blockFor(document([slider], 'Revised plan'))
    s.step('reload')
    s.reply()
    const moved = s.step('tab:discussion')
    expect(texts(moved)).toContain('The block changed since this view was shared. Its author can republish it for a decision on the current version.')
    expect(actions(moved)).not.toContain('respond:decide')
    s.form({ response: 'Approved' })
    s.step('respond:decide')
    expect(s.step('confirm').request).toBeUndefined()
  })

  it('requires the review step for policy changes', () => {
    const s = opened({ owner: true })
    s.step('tab:policy')
    expect(s.step('policy').request).toEqual({ manage: false, args: { op: 'policy' } })
    const policy = {
      enabled: true,
      maxBytes: 49152,
      maxItems: 5,
      queries: true,
      plugins: true,
      blockedAgents: [],
    }
    s.receive(policy)
    s.form({ policy: '{bad json' })
    const invalid = s.step('reviewPolicy')
    expect(s.model.confirm).toBeUndefined()
    expect(texts(invalid)).toContain('Check the input format.')

    s.form({ policy: JSON.stringify({ ...policy, plugins: false }) })
    expect(s.step('configure').request).toBeUndefined()
    const review = s.step('reviewPolicy')
    expect(texts(review).join('\n')).toContain('"plugins":false')
    const confirmed = s.step('confirm')
    expect(confirmed.request).toEqual({ manage: true, args: { ...policy, plugins: false, op: 'configure' } })
    expect(texts(s.receive({ ...policy, plugins: false }))).toContain('Policy applied')
  })

  it('lets a member without the agent\'s access read the discussion only', () => {
    const server = notebook('member')
    const base = server.handle
    server.handle = args => ({ ...base(args), writable: false })
    server.shared.set('plan', {
      blockId: 'plan',
      author: 'owner',
      revision: 1,
      sourceRevision: 1,
      text: 'Shared excerpt',
      anchor: '',
      updatedAt: 1,
      expiresAt: 2 * DAY,
      comments: [{
        id: 'c1',
        actor: 'owner',
        anchor: '',
        text: 'Looks right',
        sourceRevision: 1,
        resolved: false,
      }],
    })
    const s = opened({ server })
    const mine = s.step('render')
    expect(texts(mine)).toContain('Read only · saving, publishing and commenting need access to this chat’s agent. You can still delete your own view or publication.')
    expect(actions(mine)).not.toEqual(expect.arrayContaining(['save']))
    expect(actions(mine).filter(action => ['save', 'auto', 'pin', 'remove'].includes(action))).toEqual([])
    expect(fields(mine)).toEqual([])
    s.model.autosave = true
    s.edit({ scale: 5 })
    expect(s.step('tick').request).toBeUndefined()
    expect(s.model.autosave).toBe(false)

    const discussion = s.step('tab:discussion')
    expect(texts(discussion).join('\n')).toContain('Shared excerpt')
    expect(texts(discussion).join('\n')).toContain('Looks right')
    expect(fields(discussion)).toEqual([])
    expect(actions(discussion).filter(action => /^(?:respond|resolve|withdraw|showShare)/.test(action))).toEqual([])
    s.form({ response: 'Agree' })
    s.step('respond:comment')
    expect(s.step('confirm').request).toBeUndefined()
  })

  it('keeps owner operations out of reach of other readers', () => {
    const s = opened()
    const output = s.step('render')
    expect(actions(output)).not.toEqual(expect.arrayContaining(['tab:data']))
    expect(actions(output).filter(action => ['tab:data', 'tab:files', 'tab:policy'].includes(action))).toEqual([])
    s.model.tab = 'data'
    s.model.query = {
      op: 'query',
      kind: 'conversation',
      id: 'self',
      limit: 20,
    }
    s.model.live = true
    s.model.proposal = { token: 'token', status: 'prepared' }
    s.model.status = 'prepared'
    s.model.prepared = 'x'
    s.form({
      token: 'token',
      instance: 'i',
      plugin: 'p',
      resource: 'r',
      title0: 'T',
      text0: 'X',
    })
    for (const event of ['load', 'next', 'plugin', 'prepare', 'execute', 'status', 'cancel', 'recover', 'policy', 'tick'])
      expect(s.step(event).request).toBeUndefined()
    s.model.confirm = 'configure'
    s.form({ policy: '{"enabled":false}' })
    expect(s.step('confirm').request).toBeUndefined()
    expect(fields(s.step('render'))).not.toContain('kind')
  })
})

// Shapes of crates/installation/src/interactive_reply/operations/query.rs.
function page(rows, { cursor = null, revision = 'r1' } = {}) {
  return {
    source: 'conversation:chat-1',
    at: 1,
    state: 'completed',
    revision,
    total: 3,
    columns: ['id', 'state'],
    rows,
    stats: null,
    partial: true,
    nextCursor: cursor,
    nextPage: null,
    query: {
      kind: 'conversation',
      id: 'chat-1',
      fields: [],
      filter: '',
      descending: false,
      limit: 2,
    },
  }
}

// Shapes of crates/installation/src/interactive_reply/operations/actions.rs.
function receipt(status, results, extra = {}) {
  return {
    token: '11111111-1111-4111-8111-111111111111',
    actor: 'owner',
    chatId: 'chat-1',
    agent: 'agent-1',
    policy: '',
    preparedAt: 1,
    expiresAt: 600_001,
    bytes: 5,
    results,
    status,
    ...extra,
  }
}

const pending = {
  status: 'pending',
  title: 'Notes',
  previousId: null,
  digest: 'd',
}

function prepared() {
  return receipt('prepared', [pending], {
    items: [{ title: 'Notes', text: '# Hi' }],
    operation: 'savePrivateMarkdown',
    visibility: 'private',
    reversible: false,
  })
}

describe('reply workspace: owner live data', () => {
  it('pages with a cursor without treating another page as a change', () => {
    const s = opened({ owner: true })
    s.step('tab:data')
    s.form({ limit: '2', fields: 'id, state' })
    const load = s.step('load')
    expect(load.request).toEqual({
      manage: false,
      args: {
        op: 'query',
        kind: 'conversation',
        id: 'self',
        limit: 2,
        fields: ['id', 'state'],
      },
    })
    const first = s.receive(page([{ id: 'a', state: 'open' }, { id: 'b', state: 'open' }], { cursor: 'r1.2' }))
    expect(actions(first)).toEqual(expect.arrayContaining(['next', 'live']))
    expect(texts(first).some(text => text.startsWith('#1 · '))).toBe(true)

    const next = s.step('next')
    expect(next.request.args).toEqual({ ...load.request.args, cursor: 'r1.2' })
    const second = s.receive(page([{ id: 'c', state: 'done' }]))
    expect(s.model.changed).toBeFalsy()
    expect(actions(second)).not.toContain('next')
    // A cursor from a changed source is a query conflict, not a notebook conflict.
    s.step('live')
    s.step('tick')
    s.fail(409, 'Source or query changed. Restart at the first page.')
    expect(s.model.conflict).toBeFalsy()
    expect(s.model.live).toBe(false)
    s.step('tab:private')
    expect(actions(s.step('render'))).toContain('save')
  })

  it('refuses an unreadable retention before any request and keeps clear answers fresh', () => {
    const s = opened()
    s.form({ days: '2w' })
    const saved = s.step('save')
    expect(saved.request).toBeUndefined()
    expect(texts(saved)).toContain('Enter a whole number of days from 1 to 90.')
    s.form({ days: '30', share: 'Excerpt', expiry: '45' })
    const shared = s.step('showShare')
    expect(s.model.confirm).toBeUndefined()
    expect(texts(shared)).toContain('Enter a whole number of days from 1 to 30.')

    // A clear refusal confirms access: the snapshot is not marked stale.
    expect(s.step('save').request.args.op).toBe('save')
    s.fail(409, 'This view changed. Reload and review before saving.')
    expect(s.model.stale).toBeFalsy()
    expect(s.step('reload').request.args.op).toBe('list')
    s.fail(0, 'Connection unavailable. The outcome is unknown.')
    expect(s.model.stale).toBe(true)
  })

  it('flags changed results, pauses updates and blocks execution until a new review', () => {
    const s = opened({ owner: true })
    s.step('tab:files')
    s.form({ title0: 'Notes', text0: '# Hi' })
    expect(s.step('prepare').request.args).toEqual({ op: 'prepare', items: [{ title: 'Notes', text: '# Hi' }], requestId: requestId(4) })
    s.receive(prepared())
    s.step('tab:data')
    s.step('load')
    s.receive(page([{ id: 'a', state: 'open' }]))
    s.step('live')
    s.step('tick')
    const changed = s.receive(page([{ id: 'a', state: 'closed' }, { id: 'b', state: 'open', unit: 'kg' }], { revision: 'r2' }))
    expect(s.model.changed).toBe(true)
    // The reader sees which rows and columns to decide on again.
    expect(texts(changed)).toEqual(expect.arrayContaining([
      'Added rows · b',
      'Changed fields · a (state)',
      'New columns · unit',
    ]))
    expect(s.model.live).toBe(false)
    expect(texts(changed)).toContain('Results changed. Check removed rows, units and recommendations before continuing.')
    expect(actions(changed)).toContain('accept')
    expect(actions(changed)).not.toContain('live')
    expect(s.step('tick').request).toBeUndefined()

    s.step('tab:files')
    expect(s.step('execute').request).toBeUndefined()
    expect(s.step('prepare').request).toBeUndefined()
    expect(s.step('accept').request).toBeUndefined()
    const files = s.step('render')
    expect(texts(files)).toContain('Inputs changed. Prepare again.')
    expect(actions(files)).not.toContain('execute')
    // The receipt stays available to cancel.
    expect(s.step('cancel').request.args).toEqual({ op: 'cancel', token: prepared().token })
  })

  it('drops a stale row diff when another page or query lands, but still requires the new snapshot', () => {
    const s = opened({ owner: true })
    s.step('tab:data')
    s.form({ limit: '2' })
    s.step('load')
    s.receive(page([{ id: 'a', state: 'open' }, { id: 'b', state: 'open' }], { cursor: 'r1.2' }))
    s.step('live')
    s.step('tick')
    const changed = s.receive(page([{ id: 'a', state: 'closed' }, { id: 'b', state: 'open' }], { cursor: 'r2.2', revision: 'r2' }))
    expect(texts(changed)).toContain('Changed fields · a (state)')

    const stale = text => /^(?:Removed rows|Added rows|Changed fields|Removed columns|New columns) · /.test(text) || text.startsWith('− ')
    const notice = 'An earlier read changed. Check this data, units and recommendations, then use the new snapshot.'
    expect(s.step('next').request.args.cursor).toBe('r2.2')
    const second = s.receive(page([{ id: 'x', state: 'done' }], { revision: 'r2' }))
    expect(s.model.previous).toBeUndefined()
    expect(s.model.changed).toBe(true)
    expect(texts(second).filter(stale)).toEqual([])
    expect(texts(second)).toContain(notice)
    expect(actions(second)).toContain('accept')
    expect(actions(second)).not.toContain('live')

    // Another query is not compared with the changed page either.
    s.form({ kind: 'job', id: '55555555-5555-4555-8555-555555555555' })
    expect(s.step('load').request.args).toMatchObject({ kind: 'job', limit: 2 })
    const job = s.receive(page([{ id: 'j1', state: 'running' }]))
    expect(texts(job).filter(stale)).toEqual([])
    expect(texts(job)).toContain(notice)
    s.step('tab:files')
    expect(s.step('prepare').request).toBeUndefined()

    s.step('tab:data')
    const accepted = s.step('accept')
    expect(s.model.changed).toBe(false)
    expect(texts(accepted)).not.toContain(notice)
    expect(actions(accepted)).toContain('live')
  })

  it('refuses an unreadable page or sample size before any request', () => {
    const s = opened({ owner: true })
    s.step('tab:data')
    for (const limit of ['ten', '0', '101', '2.5']) {
      s.form({ limit })
      const refused = s.step('load')
      expect(refused.request).toBeUndefined()
      expect(texts(refused)).toContain('Enter a whole number from 1 to 100 for the page size.')
    }

    s.form({ limit: ' 100 ', sample: 'many' })
    const sample = s.step('load')
    expect(sample.request).toBeUndefined()
    expect(texts(sample)).toContain('Enter a whole number from 1 to 1000 for the sample size.')
    s.form({ sample: '1000' })
    expect(s.step('load').request.args).toMatchObject({ limit: 100, sample: 1000 })
    s.receive(page([]))
    s.form({ limit: '', sample: '' })
    const defaults = s.step('load').request.args
    expect(defaults.limit).toBe(20)
    expect(defaults).not.toHaveProperty('sample')
    s.receive(page([]))

    s.fr = true
    s.form({ limit: 'dix' })
    expect(texts(s.step('load'))).toContain('Saisissez un nombre entier entre 1 et 100 pour la taille de page.')

    // A non-completed read is never diffed against an earlier completed page.
    const pending = opened({ owner: true })
    pending.step('tab:data')
    pending.step('load')
    pending.receive(page([{ id: 'a', state: 'open' }]))
    pending.step('load')
    pending.receive({ ...page([]), state: 'running' })
    expect(pending.model.changed).toBeFalsy()

    s.fr = false
    for (const pluginPage of ['two', '0', '10001', '1.5']) {
      s.form({ pluginPage })
      const bad = s.step('plugin')
      expect(bad.request).toBeUndefined()
      expect(texts(bad)).toContain('Enter a whole number from 1 to 10000 for the plugin page.')
    }

    s.form({
      plugin: ' github ',
      instance: ' inst ',
      resource: ' issues ',
      pluginPage: ' 2 ',
    })
    expect(s.step('plugin').request.args).toMatchObject({
      op: 'pluginList',
      pluginId: 'github',
      instanceId: 'inst',
      resourceType: 'issues',
      page: 2,
    })
    s.receive({ operation: 'op-1' })

    // Duplicate/empty row IDs never swallow row diffs.
    const dup = opened({ owner: true })
    dup.step('tab:data')
    dup.step('load')
    dup.receive(page([{ id: '', state: 'open' }, { id: '', state: 'open' }]))
    dup.step('load')
    const diffed = dup.receive(page([{ id: '', state: 'closed' }, { id: '', state: 'done' }]))
    expect(texts(diffed)).toContain('Changed fields · #1 (state) · #2 (state)')

    // Manual load failures do not accumulate subscription backoff, and subscribing resets m.errors.
    const sub = opened({ owner: true })
    sub.step('tab:data')
    sub.step('load')
    sub.fail(400, 'Bad filter')
    expect(sub.model.errors || 0).toBe(0)
    sub.step('load')
    sub.receive(page([{ id: 'a', state: 'open' }]))
    sub.model.errors = 5
    expect(sub.step('live').delay).toBe(15000)
    expect(sub.model.errors).toBe(0)
    s.fr = true
    s.form({ pluginPage: 'deux' })
    expect(texts(s.step('plugin'))).toContain('Saisissez un nombre entier entre 1 et 10000 pour la page du plugin.')
  })

  it('names and translates the data and policy fields', () => {
    const label = (output, name) => output.view.find(item => item.name === name)?.text
    for (const [fr, kind, plugin, policy] of [
      [false, 'Source kind · conversation · plan · wait · job · task · artifact · plugin', 'Plugin ID · as installed, for example github', 'Policy as JSON · enabled, limits and blocked IDs'],
      [true, 'Type de source · conversation · plan · wait · job · task · artifact · plugin', 'Identifiant du plugin · tel qu’installé, par exemple github', 'Règles au format JSON · activation, limites et identifiants bloqués'],
    ]) {
      const s = opened({ owner: true, fr })
      const data = s.step('tab:data')
      expect(label(data, 'kind')).toBe(kind)
      expect(label(data, 'plugin')).toBe(plugin)
      s.step('tab:policy')
      s.step('policy')
      const read = s.receive({
        enabled: true,
        maxBytes: 4096,
        maxItems: 5,
        revision: '',
      })
      expect(label(read, 'policy')).toBe(policy)
    }
  })

  it('backs off a failing subscription and caps the delay at five errors', () => {
    const s = opened({ owner: true })
    s.step('tab:data')
    s.step('load')
    s.receive(page([{ id: 'a', state: 'open' }]))
    expect(s.step('live').delay).toBe(15000)
    const delays = []
    for (let i = 0; i < 7; i++) {
      expect(s.step('tick').request.args.op).toBe('query')
      delays.push(s.fail(503, 'Busy').delay)
    }

    expect(delays).toEqual([30000, 60000, 120000, 240000, 480000, 480000, 480000])
    s.step('tick')
    expect(s.receive(page([{ id: 'a', state: 'open' }])).delay).toBe(15000)

    s.step('tick')
    // A refused subscription stops; only the quiet minute redraw remains, and it sends nothing.
    expect(s.fail(400, 'Select an existing column.').delay).toBe(60000)
    expect(s.model.live).toBe(false)
    expect(s.step('tick').request).toBeUndefined()
  })

  it('starts a plugin read and loads its operation', () => {
    const s = opened({ owner: true })
    s.step('tab:data')
    s.form({
      plugin: 'github',
      instance: '22222222-2222-4222-8222-222222222222',
      resource: 'repository',
      search: 'cairn',
    })
    expect(s.step('plugin').request).toEqual({
      manage: false,
      args: {
        op: 'pluginList',
        instanceId: '22222222-2222-4222-8222-222222222222',
        pluginId: 'github',
        resourceType: 'repository',
        query: 'cairn',
        page: 1,
      },
    })
    expect(texts(s.receive({ operation: '33333333-3333-4333-8333-333333333333' }))).toContain('Request started. Load the result.')
    expect(s.step('load').request.args).toMatchObject({ kind: 'plugin', id: '33333333-3333-4333-8333-333333333333' })
  })
})

describe('reply workspace: reviewed artifact writes', () => {
  function proposal() {
    const s = opened({ owner: true })
    s.step('tab:files')
    s.form({ title0: 'Notes', text0: '# Hi' })
    s.step('prepare')
    const review = s.receive(prepared())
    return { s, review }
  }

  it('limits a batch to five files', () => {
    const s = opened({ owner: true })
    s.step('tab:files')
    for (let i = 0; i < 6; i++)
      s.step('append')
    const output = s.step('render')
    expect(fields(output).filter(name => name.startsWith('title'))).toHaveLength(5)
    expect(actions(output)).not.toContain('append')
    s.step('fill')
    expect(s.model.form.text0).toBe(s.block.draft)
  })

  it('refuses a title over the 160 bytes artifacts store before any request', () => {
    const s = opened({ owner: true })
    s.step('tab:files')
    s.form({ title0: 'é'.repeat(81), text0: '# Hi' })
    const refused = s.step('prepare')
    expect(refused.request).toBeUndefined()
    expect(texts(refused)).toContain('Shorten each title to 160 bytes (about 80 accented letters).')
    s.form({ title0: 'é'.repeat(80) })
    expect(s.step('prepare').request.args.items[0].title).toBe('é'.repeat(80))
  })

  it('executes only an unchanged prepared review', () => {
    const { s, review } = proposal()
    expect(actions(review)).toEqual(expect.arrayContaining(['execute', 'status', 'cancel', 'discard']))
    expect(texts(review)).toContain(`Prepared · ready to confirm · ${prepared().token}`)

    s.edit({ scale: 9 })
    const changed = s.step('render')
    expect(texts(changed)).toContain('Inputs changed. Prepare again.')
    expect(s.step('execute').request).toBeUndefined()
    s.edit({})
    expect(s.step('execute').request).toEqual({ manage: true, args: { op: 'execute', token: prepared().token } })
  })

  it('retries unsaved items of a partial batch with the same token', () => {
    const { s } = proposal()
    s.step('execute')
    const partial = s.receive(receipt('partial', [
      {
        status: 'saved',
        title: 'Notes',
        id: 'a',
        version: 1,
        url: '/api/chats/chat-1/artifacts/a',
        at: 2,
      },
      {
        status: 'failed',
        title: 'More',
        error: 'This conversation is at its artifact limit.',
        at: 2,
      },
    ]))
    const retry = partial.view.find(item => item.action === 'execute')
    expect(retry.text).toBe('Retry unsaved items')
    expect(actions(partial)).toContain('cancel')
    expect(s.step('execute').request.args).toEqual({ op: 'execute', token: prepared().token })
    const done = s.receive(receipt('completed', [{ status: 'saved', title: 'Notes' }, { status: 'saved', title: 'More' }]))
    expect(actions(done)).not.toContain('execute')
  })

  it('retries a started batch that has saved nothing yet', () => {
    const { s } = proposal()
    s.step('execute')
    const retryable = s.receive(receipt('retryable', [{
      status: 'failed',
      title: 'Notes',
      error: 'This conversation is at its artifact limit.',
      at: 2,
    }]))
    expect(texts(retryable).some(text => text.startsWith('Not saved yet · can retry · '))).toBe(true)
    expect(retryable.view.find(item => item.action === 'execute').text).toBe('Retry unsaved items')
    expect(retryable.view.find(item => item.action === 'cancel').text).toBe('Cancel unsaved items')
    expect(s.step('execute').request.args).toEqual({ op: 'execute', token: prepared().token })
  })

  it('offers no retry for items whose original changed, nor for a batch that saved nothing', () => {
    const { s } = proposal()
    s.step('execute')
    const stale = {
      status: 'stale',
      title: 'More',
      error: 'Review the latest private Markdown version before saving a revision.',
      at: 2,
    }
    const partial = s.receive(receipt('partial', [{
      status: 'saved',
      title: 'Notes',
      id: 'a',
      at: 2,
    }, stale]))
    expect(actions(partial)).not.toContain('execute')
    expect(actions(partial)).not.toContain('cancel')
    expect(s.step('execute').request).toBeUndefined()
    expect(s.step('status').request.args.op).toBe('status')
    const failed = s.receive(receipt('failed', [stale]))
    expect(texts(failed)).toContain(`Failed · ${prepared().token}`)
    expect(actions(failed)).toEqual(expect.arrayContaining(['status', 'discard']))
    expect(actions(failed)).not.toContain('execute')
  })

  it('verifies an unknown execution before allowing another attempt', () => {
    const { s } = proposal()
    s.step('execute')
    s.fail(undefined, 'Network error')
    expect(s.model.status).toBe('unknown')
    expect(s.model.retry).toBeUndefined()
    expect(s.step('execute').request).toBeUndefined()
    expect(s.step('status').request).toEqual({ manage: true, args: { op: 'status', token: prepared().token } })
    s.receive(receipt('partial', [{ status: 'saved', title: 'Notes' }, { status: 'pending', title: 'More' }]))
    expect(s.step('execute').request.args.op).toBe('execute')
  })

  it('cancels a prepared proposal', () => {
    const { s } = proposal()
    expect(s.step('cancel').request.args).toEqual({ op: 'cancel', token: prepared().token })
    const cancelled = s.receive(receipt('cancelled', [{ ...pending, status: 'cancelled', at: 3 }]))
    expect(texts(cancelled)).toContain(`Cancelled · ${prepared().token}`)
    expect(actions(cancelled)).not.toContain('execute')
    expect(actions(s.step('discard'))).toContain('prepare')
  })

  it('cancels its own unsaved proposal when going back to the editor', () => {
    const { s } = proposal()
    expect(s.step('discard').request.args).toEqual({ op: 'cancel', token: prepared().token })
    const back = s.receive(receipt('cancelled', [{ ...pending, status: 'cancelled', at: 3 }]))
    expect(back.model.proposal).toBeUndefined()
    expect(actions(back)).toContain('prepare')

    // A failed cancellation keeps the receipt to check; going back again leaves it.
    const second = proposal().s
    second.step('discard')
    const kept = second.fail(undefined, 'Network error')
    expect(kept.model.proposal).toBeDefined()
    expect(actions(kept)).toContain('status')
    expect(second.step('discard').request).toBeUndefined()
    expect(actions(second.step('render'))).toContain('prepare')
  })

  it('retries a lost prepare with the same requestId', () => {
    const s = opened({ owner: true })
    s.step('tab:files')
    s.form({ title0: 'Notes', text0: '# Hi' })
    const original = s.step('prepare').request
    expect(actions(s.fail(502, 'Bad gateway'))).toEqual(['retry'])
    expect(s.step('retry').request).toEqual(original)
    const review = s.receive(prepared())
    expect(actions(review)).toContain('execute')
  })

  it('says where to accept changed live data before preparing', () => {
    const s = opened({ owner: true })
    s.step('tab:data')
    s.step('load')
    s.receive(page([{ id: 'a', state: 'open' }]))
    s.step('load')
    s.receive(page([{ id: 'a', state: 'closed' }]))
    expect(s.model.changed).toBe(true)

    const editor = s.step('tab:files')
    const english = 'Live data changed. Accept it first with “Use new snapshot” on the Live data tab, then prepare again.'
    expect(texts(editor)).toContain(english)
    expect(actions(editor)).not.toContain('prepare')
    // The named tab and button are the ones rendered.
    expect(editor.view.find(item => item.action === 'tab:data').text).toBe('Live data')
    s.step('tab:data')
    expect(s.step('render').view.find(item => item.action === 'accept').text).toBe('Use new snapshot')

    s.fr = true
    const french = s.step('tab:files')
    expect(texts(french)).toContain('Les données ont changé. Acceptez-les d’abord avec « Utiliser ces données » dans l’onglet Données, puis préparez à nouveau.')
    expect(french.view.find(item => item.action === 'tab:data').text).toBe('Données')
    s.step('tab:data')
    expect(s.step('render').view.find(item => item.action === 'accept').text).toBe('Utiliser ces données')

    // A proposal prepared before the change also says where to go.
    s.fr = false
    s.step('accept')
    s.step('tab:files')
    s.form({ title0: 'Notes', text0: '# Hi' })
    s.step('prepare')
    s.receive(prepared())
    s.step('tab:data')
    s.step('load')
    s.receive(page([{ id: 'a', state: 'open' }]))
    const proposal = s.step('tab:files')
    expect(texts(proposal)).toEqual(expect.arrayContaining([english, 'Inputs changed. Prepare again.']))
    s.step('tab:data')
    s.step('accept')
    expect(texts(s.step('tab:files'))).not.toContain(english)
  })

  it('labels every batch status in English and French', () => {
    const statuses = ['prepared', 'retryable', 'partial', 'completed', 'failed', 'cancelled', 'partial-cancelled', 'expired', 'partial-expired', 'unknown']
    for (const fr of [false, true]) {
      const { s } = proposal()
      s.fr = fr
      const labels = statuses.map((status) => {
        s.model.status = status
        const line = texts(s.step('render')).find(text => text.endsWith(` · ${prepared().token}`))
        expect(line.startsWith(`${status} ·`)).toBe(false)
        return line.slice(0, -` · ${prepared().token}`.length)
      })
      expect(new Set(labels).size).toBe(statuses.length)
      if (fr)
        expect(labels[8]).toBe('Partiellement enregistré · reste expiré')
      else
        expect(labels[8]).toBe('Partly saved · rest expired')
    }
  })

  it('recovers a receipt by token without allowing blind execution', () => {
    const s = opened({ owner: true })
    s.step('tab:files')
    s.form({ token: prepared().token })
    expect(s.step('recover').request).toEqual({ manage: true, args: { op: 'status', token: prepared().token } })
    const recovered = s.receive(receipt('partial', [{ status: 'saved', title: 'Notes' }, { status: 'failed', title: 'More' }]))
    expect(texts(recovered)).toContain(`Partly saved · ${prepared().token}`)
    expect(texts(recovered)).toContain('Inputs changed. Prepare again.')
    expect(s.step('execute').request).toBeUndefined()

    // A terminal recovered receipt does not show a misleading "Inputs changed" warning.
    s.step('status')
    const terminal = s.receive(receipt('completed', [{ status: 'saved', title: 'Notes' }]))
    expect(texts(terminal)).not.toContain('Inputs changed. Prepare again.')
    // Reconciling a lost prepare after reopening returns to the Publish files tab.
    const lostPrep = opened({ owner: true })
    lostPrep.step('tab:files')
    lostPrep.form({ title0: 'Notes', text0: '# Hi' })
    lostPrep.step('prepare')
    lostPrep.fail(undefined, 'Network error')
    lostPrep.step('open')
    lostPrep.receive({ private: [], shared: [] })
    expect(lostPrep.model.tab).toBe('private')
    lostPrep.step('retry')
    const settled = lostPrep.receive(prepared())
    expect(settled.model.tab).toBe('files')
    expect(texts(settled)).toContain(`Prepared · ready to confirm · ${prepared().token}`)
    // Receipt responses missing status are rejected as malformed, and prototype keys never leak.
    lostPrep.step('status')
    lostPrep.receive({ token: prepared().token, results: [] })
    expect(lostPrep.model.message).toContain('Unexpected response')
    lostPrep.model.status = 'toString'
    const safe = lostPrep.step('render')
    expect(texts(safe)).toContain(`toString · ${prepared().token}`)

    // A padded or invalid token is trimmed, and 400 clears the broken recovery card.
    s.step('discard')
    s.form({ token: '  not-a-uuid  ' })
    expect(s.step('recover').request.args).toEqual({ op: 'status', token: 'not-a-uuid' })
    const bad = s.fail(400, 'Invalid UUID')
    expect(s.model.proposal).toBeUndefined()
    expect(actions(bad)).toContain('prepare')

    // A malformed response to discard's cancel clears m.leaving so a later cancel stays on the receipt.
    const next = proposal().s
    expect(next.step('discard').request.args.op).toBe('cancel')
    next.receive('malformed')
    expect(next.model.leaving).toBeUndefined()
    expect(next.step('cancel').request.args.op).toBe('cancel')
    const stayed = next.receive(receipt('cancelled', [{ status: 'cancelled', title: 'Notes' }]))
    expect(next.model.proposal).toBeDefined()
    expect(texts(stayed)).toContain(`Cancelled · ${prepared().token}`)

    // An unknown receipt is not a revoked workspace.
    s.form({ token: '44444444-4444-4444-8444-444444444444' })
    s.step('discard')
    s.step('recover')
    const missing = s.fail(404, 'No receipt for this account, conversation and request.')
    expect(missing.model.revoked).toBeUndefined()
    expect(texts(missing)).toContain('No receipt for this account, conversation and request.')
    expect(actions(missing)).toContain('prepare')
  })

  it('keeps unrestored replacement guards on failed save, hydrates recovered receipts, clears sharedChanged on write, and detects non-row live changes', () => {
    const emptyBook = { actor: 'account:owner', private: [], shared: [] }

    // Finding #3: invalid days or failed save keeps m.unrestored and hides autosave.
    const u = session()
    const savedView = {
      blockId: u.block.id,
      revision: 2,
      source: u.block.source,
      values: { scale: 9 },
      scenarios: [],
      note: 'Server copy',
      anchor: '',
      pinned: false,
      updatedAt: 100,
      expiresAt: 100 + 30 * DAY,
    }
    u.step('open')
    u.receive({ ...emptyBook, private: [savedView] })
    expect(u.model.unrestored).toBe(true)
    expect(actions(u.step('render'))).not.toContain('auto')
    u.form({ days: '0' })
    const badDays = u.step('save')
    expect(badDays.request).toBeUndefined()
    expect(u.model.unrestored).toBe(true)
    expect(u.model.confirm).toBeUndefined()

    u.form({ days: '30' })
    u.step('save')
    expect(u.model.confirm).toBe('replace')
    expect(u.step('confirm').request.args.op).toBe('save')
    u.fail(429, 'Too many requests')
    expect(u.model.unrestored).toBe(true)
    expect(actions(u.step('render'))).not.toContain('auto')
    // Next save still asks for confirmation until a save succeeds.
    u.step('save')
    expect(u.model.confirm).toBe('replace')
    u.step('confirm')
    u.receive({ ...emptyBook, private: [{ ...savedView, revision: 3, values: { scale: 2 } }] })
    expect(u.model.unrestored).toBe(false)
    expect(actions(u.step('render'))).toContain('auto')

    // Finding #12: recover merges returned receipt metadata into m.proposal.
    const r = opened({ owner: true })
    r.step('tab:files')
    r.form({ token: prepared().token })
    r.step('recover')
    const recovered = r.receive({
      token: prepared().token,
      actor: 'account:owner',
      chatId: 'chat-1',
      bytes: 120,
      status: 'completed',
      results: [{ status: 'saved', title: 'Notes' }],
    })
    const reviewBlock = recovered.view.find(item => item.style === 'code')?.text ?? ''
    expect(reviewBlock).toContain('account:owner')
    expect(reviewBlock).toContain('"bytes": 120')

    // Finding #13: any successful community write clears m.sharedChanged.
    const c = session({ owner: true })
    const post = {
      blockId: c.block.id,
      author: 'account:owner',
      revision: 1,
      sourceRevision: 1,
      blockRevision: c.block.revision,
      text: 'Shared',
      anchor: '',
      expiresAt: 1000,
      comments: [],
    }
    c.step('open')
    c.receive({ ...emptyBook, shared: [post] })
    c.step('tab:discussion')
    c.form({ response: 'Check' })
    c.step('respond:comment')
    c.step('confirm')
    c.fail(409, 'Changed')
    expect(c.model.sharedChanged).toBe(true)
    c.step(`withdraw:${c.block.id}`)
    c.step('confirm')
    const cleared = c.receive({ ...emptyBook, shared: [] })
    expect(c.model.sharedChanged).toBeUndefined()
    expect(texts(cleared)).not.toContain('The discussion changed. Your private draft is kept.')

    // Finding #19: prototype-safe differences() and non-row live-data changes (total/stats).
    const d = opened({ owner: true })
    d.step('tab:data')
    d.step('load')
    const firstPage = {
      ...page([{ id: 'r1' }], { revision: 'rev1' }),
      columns: ['id', '__proto__'],
      total: 1,
    }
    d.receive(firstPage)
    d.step('live')
    d.step('tick')
    const secondPage = {
      ...page([{ id: 'r1' }], { revision: 'rev2' }),
      columns: ['id', '__proto__'],
      total: 2,
    }
    const updated = d.receive(secondPage)
    expect(d.model.changed).toBe(true)
    expect(texts(updated).join('\n')).not.toContain('Changed fields · r1 ()')
  })
})

describe('explorer nodes', () => {
  const map = {
    kind: 'map',
    id: 'sites',
    label: 'Sites',
    source: 'Simulated survey, 2026-01-01',
    features: [
      {
        id: 'paris',
        label: 'Paris',
        shape: 'point',
        layer: 'Offices',
        points: [[2.35, 48.86]],
      },
      {
        id: 'east',
        label: 'East office',
        shape: 'point',
        layer: 'Offices',
        points: [[2.5, 48.86]],
      },
      {
        id: 'london',
        label: 'London',
        shape: 'point',
        layer: 'Offices',
        points: [[-0.13, 51.51]],
      },
      {
        id: 'rail',
        label: 'Rail',
        shape: 'path',
        layer: 'Routes',
        points: [[2.35, 48.86], [-0.13, 51.51]],
      },
      {
        id: 'zone',
        label: 'Zone',
        shape: 'region',
        layer: 'Areas',
        points: [[2, 48], [3, 48], [3, 49]],
      },
    ],
  }
  const trace = {
    kind: 'trace',
    id: 'build',
    label: 'Build',
    source: 'CI run 42',
    resourceUnit: 'MiB',
    spans: [
      {
        id: 'root',
        label: 'pipeline',
        start: 0,
        duration: 100,
        resource: 10,
      },
      {
        id: 'compile',
        label: 'compile',
        start: 10,
        duration: 30,
        parent: 'root',
        resource: 40,
        logs: ['warning: unused'],
        source: 'src/lib.rs:4',
        snippet: 'fn main() {}',
      },
      {
        id: 'link',
        label: 'link',
        start: 12,
        duration: 5,
        parent: 'compile',
        resource: 20,
      },
      {
        id: 'test',
        label: 'test',
        start: 50,
        duration: 40,
        parent: 'root',
        resource: 5,
      },
    ],
  }
  const run = (nodes, values) => preview(document(nodes), values)
  const error = (nodes, values) => run(nodes, values).error

  it('rejects invalid timers, properties, graphs and view settings', () => {
    for (const intervalMs of [100, 1500.5, 20000, '1500'])
      expect(error([{ ...machine, intervalMs }])).toBe('nodes[0].intervalMs: choose 500 to 10000 milliseconds')
    expect(error([{ ...machine, intervalMs: 500 }])).toBeUndefined()
    expect(error([{ ...map, tiles: 'https://tiles.example/{z}' }])).toBe('nodes[0].tiles: remove unexpected property')
    expect(error([{ ...map, spans: [] }])).toBe('nodes[0].spans: remove unexpected property')
    expect(error([{ ...map, features: [{ ...map.features[0], url: 'x' }] }])).toBe('nodes[0].features[0].url: remove unexpected property')
    expect(error([map], { sites: { pan: 3 } })).toBe('values.sites.pan: remove unexpected property')
    expect(error([machine], { flow: { zoom: 2 } })).toBe('values.flow.zoom: remove unexpected property')
    expect(error([{ ...machine, states: [...machine.states, { id: 'lost', label: 'Lost', next: ['idle'] }] }])).toBe('nodes[0].states: connect every state to the first state')
    expect(error([{ ...machine, states: [{ id: 'idle', label: 'Idle', next: ['idle'] }] }])).toBe('nodes[0].states[0].next[0]: link distinct other states')
    expect(error([map], { sites: { zoom: 3 } })).toBe('values.sites.zoom: choose zoom 1, 2 or 4')
    expect(error([map], { sites: { focus: 'nowhere' } })).toBe('values.sites.focus: choose an existing item')
    expect(error([map], { sites: { focus: 'zone', hidden: ['Areas'] } })).toBe('values.sites.focus: choose a visible item')
    expect(error([map], { sites: { hidden: ['Areas', 'Routes', 'Offices'] } })).toBe('values.sites.hidden: keep at least one layer and hide each layer once')
    expect(error([map], { sites: { measure: 'rail' } })).toBe('values.sites.measure: measure from a visible marker')
    expect(error([{ ...map, features: [{ ...map.features[0], points: [[200, 0]] }] }])).toBe('nodes[0].features[0].points[0][0]: use a longitude in degrees')
    expect(error([{ ...map, features: [{ ...map.features[4], points: [[0, 0], [1, 1]] }] }])).toMatch(/points: use one marker/)
    expect(error([{ ...trace, spans: [trace.spans[1]] }])).toBe('nodes[0].spans[0].parent: choose an earlier parent up to twelve levels deep')
    expect(error([{ ...trace, spans: [{ ...trace.spans[0], logs: Array.from({ length: 13 }).fill('x') }] }])).toBe('nodes[0].spans[0].logs: provide at most twelve related log lines')
    expect(error([{ ...trace, spans: [{ ...trace.spans[0], duration: 0 }] }])).toMatch(/duration/)
    const { resourceUnit: _, ...timing } = trace
    expect(error([timing])).toBe('nodes[0].spans[0].resource: declare resourceUnit and nonnegative values for every span')
    expect(error([{ ...timing, spans: timing.spans.map(({ resource: _, ...span }) => span) }], { build: { mode: 'resources' } })).toBe('values.build.mode: use waterfall, flame or available resources')
  })

  it('projects markers, paths and regions with a list equivalent and no remote inputs', () => {
    const report = run([map], { sites: { measure: 'paris' } })
    const view = report.nodes[0].explorer
    expect(view.source).toBe('Simulated survey, 2026-01-01')
    expect(view.layers).toEqual(['Offices', 'Routes', 'Areas'])
    expect(view.entries.map(entry => entry.id)).toEqual(['paris', 'east', 'london', 'rail', 'zone'])
    const london = view.entries.find(entry => entry.id === 'london')
    expect(london.distance).toBeCloseTo(343.5, 0)
    // The list reads like the hosts' measure pill; the entry keeps the measured value.
    expect(london.distance).not.toBe(343)
    expect(london.caption).toBe('Offices · -0.13°, 51.51° · 343 km (Paris)')
    expect(view.entries.find(entry => entry.id === 'rail').caption).toBe('Routes · 343 km')
    expect(view.entries.find(entry => entry.id === 'east').caption).toBe('Offices · 2.5°, 48.86° · 11 km (Paris)')
    // Under 100 km one decimal remains, with a dot: the program has no locale.
    const near = { ...map, features: [map.features[0], { ...map.features[1], points: [[2.4, 48.86]] }] }
    const short = run([near], { sites: { measure: 'paris', focus: 'east' } })
    expect(short.nodes[0].explorer.entries[1].caption).toBe('Offices · 2.4°, 48.86° · 3.7 km (Paris)')
    expect(short.draft).toContain('Sites: East office · Offices · 2.4°, 48.86° · 3.7 km (Paris)')
    expect(report.draft).not.toMatch(/\d\.\d{2,} km/)
    for (const mark of view.marks)
      expect(mark.xy.every(value => value >= 0 && value <= 1)).toBe(true)
    // Nearby markers share a cluster at the default zoom and separate when zoomed in.
    const points = view.marks.filter(mark => mark.shape === 'point')
    expect(points.map(mark => [mark.id, mark.count])).toEqual([['paris', 2], ['london', 1]])
    const zoomed = run([map], { sites: { zoom: 4 } }).nodes[0].explorer.marks.filter(mark => mark.shape === 'point')
    expect(zoomed.map(mark => [mark.id, mark.count])).toEqual([['paris', 1], ['east', 1], ['london', 1]])
    // A focused marker represents its cluster.
    const focused = run([map], { sites: { focus: 'east' } }).nodes[0].explorer.marks.filter(mark => mark.shape === 'point')
    expect(focused.map(mark => [mark.id, mark.count])).toEqual([['east', 2], ['london', 1]])
    expect(report.draft).toContain('Sites: Paris · Offices · 2.35°, 48.86° · 0 km (Paris)')
    expect(JSON.stringify(report.nodes)).not.toMatch(/https?:/)

    const hidden = run([map], { sites: { hidden: ['Routes', 'Areas'] } }).nodes[0].explorer
    expect(hidden.entries.map(entry => entry.id)).toEqual(['paris', 'east', 'london'])
    // The extent stays stable as layers are toggled.
    expect(hidden.marks.find(mark => mark.id === 'london').xy).toEqual(view.marks.find(mark => mark.id === 'london').xy)

    // Routes across the date line stay contiguous.
    const pacific = run([{
      ...map,
      features: [170, 179, -179].map((lon, i) => ({
        id: `p${i}`,
        label: `P${i}`,
        shape: 'point',
        layer: 'L',
        points: [[lon, 0]],
      })),
    }]).nodes[0].explorer.marks
    const x = pacific.map(mark => mark.xy[0])
    expect(x[0]).toBeLessThan(x[1])
    expect(x[1]).toBeLessThan(x[2])
  })

  it('draws waterfalls, flame graphs and build profiles from span trees', () => {
    const values = mode => ({ build: { mode, focus: 'compile' } })
    const nodes = [trace, {
      kind: 'metric',
      id: 'took',
      label: 'Took',
      unit: 'ms',
      value: ['field', ['get', 'build'], 'result'],
    }]
    const waterfall = run(nodes, values('waterfall'))
    const view = waterfall.nodes[0].explorer
    expect(view.mode).toBe('waterfall')
    expect(view.entries.map(entry => [entry.id, entry.level, entry.caption])).toEqual([
      ['root', 0, '0 ms + 100 ms · 10 MiB'],
      ['compile', 1, '10 ms + 30 ms · 40 MiB'],
      ['link', 2, '12 ms + 5 ms · 20 MiB'],
      ['test', 1, '50 ms + 40 ms · 5 MiB'],
    ])
    expect(view.marks.map(mark => mark.xy)).toEqual([[0, 0.02, 1, 0.21], [0.1, 0.27, 0.3, 0.21], [0.12, 0.52, 0.05, 0.21], [0.5, 0.77, 0.4, 0.21]])
    const compile = view.entries[1]
    expect(compile).toMatchObject({ logs: ['warning: unused'], source: 'src/lib.rs:4', snippet: 'fn main() {}' })
    expect(view.selection).toBe('compile · 10 ms + 30 ms · 40 MiB · src/lib.rs:4')
    expect(waterfall.nodes[1].value).toBe(30)
    expect(waterfall.draft).toContain('Build: compile · 10 ms + 30 ms · 40 MiB · src/lib.rs:4')

    // Children scale by their parent's duration. The gap is the parent's own time.
    const flame = run(nodes, values('flame')).nodes[0].explorer.marks
    expect(Object.fromEntries(flame.map(mark => [mark.id, [mark.xy[0], mark.xy[2]]]))).toEqual({
      root: [0, 1],
      compile: [0, 0.3],
      link: [0, 0.05],
      test: [0.3, 0.4],
    })
    expect(flame.find(mark => mark.id === 'root').xy[1]).toBeGreaterThan(flame.find(mark => mark.id === 'link').xy[1])
    // Concurrent children that exceed the parent share its slot instead of overlapping.
    const concurrent = run([{ ...trace, spans: [trace.spans[0], { ...trace.spans[1], duration: 80 }, { ...trace.spans[3], start: 10, duration: 80 }] }], { build: { mode: 'flame' } }).nodes[0].explorer.marks
    expect(concurrent.map(mark => [mark.xy[0], mark.xy[2]])).toEqual([[0, 1], [0, 0.5], [0.5, 0.5]])

    const resources = run(nodes, values('resources')).nodes[0].explorer
    expect(resources.resourceUnit).toBe('MiB')
    expect(resources.marks.map(mark => [mark.xy[0], mark.xy[2]])).toEqual([[0, 0.25], [0, 1], [0, 0.5], [0, 0.125]])
  })

  it('reports machine states, transitions and playback bounds', () => {
    const report = run([{ ...machine, intervalMs: 2000 }], { flow: { focus: 'run' } })
    expect(report.nodes[0].explorer).toMatchObject({ interval: 2000, focus: 'run', selection: 'Running' })
    expect(report.nodes[0].explorer.entries.map(entry => entry.next)).toEqual([['run'], ['idle', 'done'], []])
    expect(report.draft).toContain('Flow: Running')
    expect(preview(document([machine]), {}, { export: 'csv' }).text).toContain('Spec v2')
    // As the guide says, a machine has no result: reading it leaves a missing value.
    const result = run([machine, {
      kind: 'metric',
      id: 'state',
      label: 'State',
      value: ['field', ['get', 'flow'], 'result'],
    }])
    expect(result.nodes[1].value).toBeNull()
    expect(result.valid).toBe(false)
    expect(guide).toContain('A machine has no result')
  })

  it('keeps explorer edits through reconciliation unless the node changed', () => {
    const before = document([slider, map, trace, machine])
    const edits = {
      scale: 4,
      sites: { focus: 'london', zoom: 2 },
      build: { mode: 'flame' },
      flow: { focus: 'done' },
    }
    const reconcile = (after, values = edits) => preview(after, structuredClone(values), { previous: before, reconcile: true })

    const unrelated = reconcile(document([slider, map, trace, machine], 'Revised plan'))
    expect(unrelated.error).toBeUndefined()
    expect(unrelated.discarded).toBeUndefined()
    expect(unrelated.values).toMatchObject(edits)

    const moved = reconcile(document([slider, { ...map, features: map.features.slice(0, 3) }, trace, { ...machine, label: 'Order flow' }]))
    expect(moved.discarded).toEqual(['sites', 'flow'])
    expect(moved.values).toMatchObject({ scale: 4, build: { mode: 'flame' } })
    expect(moved.values.sites).toEqual({})

    const removed = reconcile(document([slider, map, machine]))
    expect(removed.discarded).toEqual(['build'])
    expect(preview(document([slider, map, machine]), structuredClone(edits), { previous: before }).error).toBe('source: reset incompatible edits')
  })

  it('documents valid explorer examples in the guide', () => {
    const examples = [...guide.matchAll(/`(\{"kind":"(?:map|trace|machine)".*?\})`/g)].map(match => JSON.parse(match[1]))
    expect(examples.map(node => node.kind)).toEqual(['map', 'trace', 'machine'])
    for (const node of examples) {
      const report = preview(document([node]))
      expect(report.error).toBeUndefined()
      expect(report.valid).toBe(true)
    }
  })
})
