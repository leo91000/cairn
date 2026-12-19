import type { Inspection, InspectionState } from '../src/reply-inspection'
import { describe, expect, it } from 'vitest'
import interactive from '../../../packages/interactive/reply.js'
import { inspectionEdit } from '../src/reply-inspection'

function preview(node: object, state: object = {}) {
  const source = JSON.stringify({
    version: 1,
    id: 'answer',
    summary: 'Overview',
    nodes: [{ id: 'inspect', label: 'View', ...node }],
  })
  return JSON.parse(interactive(JSON.stringify({ source, values: { inspect: state } })))
}

function inspect(node: object, state: object = {}): Inspection['inspect'] {
  const result = preview(node, state)
  expect(result.error).toBeUndefined()
  return result.nodes[0].inspect
}

describe('reply inspection', () => {
  it('navigates excerpt anchors, folds symbols and quotes a bounded range', () => {
    const node = {
      kind: 'sourceTree',
      files: [{
        path: 'src/readme.md',
        start: 5,
        text: '# Intro\nsecond\nthird',
        symbols: [{ name: 'Intro', line: 5, end: 6 }],
      }],
    }
    const view = inspect(node, { focus: '0:5', through: 6 })
    expect(view.selection).toBe('src/readme.md#L5-L6 · # Intro\nsecond')
    expect(view.symbols).toEqual([{ id: '0:5', label: '5 · Intro' }])
    expect(inspect(node, { toggled: ['0:5'] }).entries.map(e => e.id)).toEqual(['0:5', '0:7'])
    expect(inspect(node, { toggled: ['0:5'], query: 'second' }).entries).toHaveLength(1)
    expect(preview(node, { focus: '0:5', through: 8 })).toHaveProperty('error')
  })

  it('only includes explicitly reviewed hunk decisions in drafts and structured return', () => {
    const node = {
      kind: 'diff',
      hunks: [{
        id: 'h',
        path: 'src/app.ts',
        line: 1,
        before: 'a',
        after: 'b',
        severity: 'high',
      }],
    }
    const state = { reviews: { h: { decision: 'reject', note: 'keep old' } }, mode: 'split' }
    expect(preview(node, state).review).not.toContain('keep old')
    const result = preview(node, { ...state, review: true })
    expect(result.draft).toContain('src/app.ts#L1 · high [h] · reject keep old')
    expect(result.review).toContain('"decision":"reject"')
    expect(result.nodes[0].inspect.entries[0].mode).toBe('split')
    expect(preview(node, { reviews: { h: { decision: 'apply' } } })).toHaveProperty('error')
  })

  it('distinguishes removed properties from null and escapes key paths', () => {
    const node = {
      kind: 'json',
      payload: { 'a/b': { c: 'x'.repeat(500) } },
      compare: { 'a/b': { c: 'old' }, 'removed': null },
      hints: { '/a~1b/c': 'token' },
    }
    const state = { query: '/a~1b/c', focus: '2' }
    const view = inspect(node, state)
    expect(view.entries[0]).toMatchObject({ folded: true, hint: 'token' })
    expect(view.entries[0]!.text!.length).toBeLessThan(110)
    expect(inspect(node, { ...state, toggled: ['2'] }).entries[0]).toMatchObject({ previous: '"old"', copy: JSON.stringify('x'.repeat(500)) })
    expect(inspect(node).entries.at(-1)).toMatchObject({ label: '/removed · removed', previous: 'null' })
    expect(preview({ kind: 'json', payload: Array.from({ length: 201 }).fill(null) })).toHaveProperty('error')
  })

  it('groups failures and preserves the evidence and timestamps of both attempts as inert text', () => {
    const failure = { severity: 'error', text: '<img src=x>' }
    const node = {
      kind: 'logs',
      events: [{ ...failure, attempt: 'a', time: '10:00' }, {
        ...failure,
        attempt: 'b',
        time: '10:10',
        evidence: 'timeout',
      }],
    }
    expect(inspect(node, { mode: 'compare' }).entries).toMatchObject([{ count: 2, text: failure.text, related: [{ evidence: 'timeout' }] }])
    expect(inspect(node, { from: '10:05', severity: 'error' }).entries).toHaveLength(1)
    for (const mode of ['group', 'compare']) {
      const initial = inspect(node, { mode }).entries[0]!
      expect(initial.folded).toBe(mode === 'group')
      expect(inspect(node, { mode, toggled: ['0'] }).entries[0]!.folded).toBe(!initial.folded)
      expect(preview(node, { mode, toggled: ['missing'] })).toHaveProperty('error')
    }

    expect(preview({ ...node, events: [{ ...failure, time: '10:00', text: '\u001B[31mred' }] })).toHaveProperty('error')
  })

  it('requires opaque artifact references and keeps file selection local', () => {
    expect(preview({ kind: 'visual', artifact: 'https://host/file' })).toHaveProperty('error')
    expect(preview({ kind: 'upload' }, { uri: 'file:///path' })).toHaveProperty('error')
    expect(preview({ kind: 'upload' }, { note: 'local' }).review).not.toContain('local')
    expect(preview({ kind: 'visual', artifact: 'new' }, { x: 90, width: 20 })).toHaveProperty('error')
    const view = inspect({ kind: 'visual', artifact: 'new', before: 'old' }, { mode: 'overlay', x: 40, image: 'old' })
    expect(view.selection).toContain('old · x 40%')
    expect(view.region).toEqual({
      x: 40,
      y: 0,
      width: 60,
      height: 100,
    })
  })

  it('indexes transcripts and validates clip and PDF limits', () => {
    const node = { kind: 'media', artifact: 'video', cues: [{ at: 5, text: 'Intro' }, { at: 14, text: 'Demo' }] }
    const view = inspect(node, {
      focus: '1',
      query: 'demo',
      start: 14,
      end: 17,
    })
    expect(view.entries).toHaveLength(1)
    expect(view.selection).toBe('video · 14s–17s Demo')
    expect(preview(node, { start: 12, end: 10 })).toHaveProperty('error')
    expect(preview({ ...node, pages: 2 })).toHaveProperty('error')
    expect(preview({ kind: 'media', artifact: 'pdf', pages: 2 }, { page: 3 })).toHaveProperty('error')
  })

  it('omits file picker metadata and unreviewed changes from portable data', () => {
    const source = JSON.stringify({
      version: 1,
      id: 'preview',
      summary: 'Evidence',
      nodes: [
        {
          id: 'patch',
          label: 'P',
          kind: 'diff',
          hunks: [{
            id: 'h',
            path: 'file.txt',
            line: 1,
            severity: 'low',
            before: 'a',
            after: 'b',
          }],
        },
        { id: 'upload', label: 'U', kind: 'upload' },
      ],
    })
    const values = { patch: { reviews: { h: { note: 'pending' } } }, upload: { note: 'local' } }
    for (const format of ['json', 'csv', 'markdown']) {
      const result = JSON.parse(interactive(JSON.stringify({ source, values, export: format })))
      expect(result.text).toContain(format === 'csv' ? 'revision' : 'preview')
      expect(result.text).not.toMatch(/local|pending/)
    }
  })

  it('invalidates dependent selections on navigation and review edits', () => {
    const state: InspectionState = {
      focus: '0:1',
      through: 3,
      review: true,
      width: 80,
      end: 30,
    }
    expect(inspectionEdit(state, 'file', 'other')).not.toHaveProperty('through')
    expect(inspectionEdit(state, 'reviews', {})).not.toHaveProperty('review')
    expect(inspectionEdit(state, 'x', 50).width).toBe(50)
    expect(inspectionEdit(state, 'start', 10)).not.toHaveProperty('end')
  })
})
