import { describe, expect, it } from 'vitest'
import { reviewHighlight } from '../src/review-highlight'
import { reviewPrefix, reviewPreview, sentReview } from '../src/sent-review'

const note = {
  path: 'src/a.ts',
  side: 'old',
  line: 42,
  comment: 'Try **this**',
  excerpt: 'const a = "<img>"',
}
const payload = {
  project: 'Demo',
  projectId: 'p',
  turnId: 't',
  revision: 'r',
  comparison: 'turn',
  base: 'a'.repeat(40),
  head: 'b'.repeat(64),
  annotations: [note, { ...note, path: 'b.ts' }, { ...note, side: 'new' }],
}
const text = reviewPrefix + JSON.stringify(payload)

describe('review message presentation', () => {
  it('groups both sides in first appearance order and keeps literal excerpts', () => {
    const value = sentReview(text)!
    expect([...value.files.keys()]).toEqual(['src/a.ts', 'b.ts'])
    expect(value.files.get(note.path)).toEqual([note, { ...note, side: 'new' }])
    expect(reviewPreview(text)).toBe('Code review · Demo · 3 comments · 2 files')
  })

  it('preserves ordinary, edited, malformed, oversized and future messages as text', () => {
    for (const raw of [
      JSON.stringify(payload),
      text.slice(0, -1),
      `${text} Also fix this`,
      text + ' '.repeat(65536),
      reviewPrefix + JSON.stringify({ ...payload, extra: true }),
      reviewPrefix + JSON.stringify({ ...payload, annotations: [] }),
      reviewPrefix + JSON.stringify({ ...payload, annotations: Array.from({ length: 33 }).fill(note) }),
      ...[{ line: 0 }, { line: 1.2 }, { side: 'both' }, { path: '' }, { hidden: 'more' }]
        .map(fields => reviewPrefix + JSON.stringify({ ...payload, annotations: [{ ...note, ...fields }] })),
    ]) {
      expect(sentReview(raw)).toBeUndefined()
      expect(reviewPreview(raw)).toBe(raw)
    }
  })

  it('escapes repository code and skips very long, unknown and redacted lines', () => {
    const html = reviewHighlight(note.path, note.excerpt)
    expect(html).toContain('hljs-keyword')
    expect(html).toContain('&lt;img&gt;')
    expect(html).not.toContain('<img>')
    expect(reviewHighlight('a.kt', 'val a = 1')).toContain('hljs-keyword')
    for (const path of ['a.txt', 'data.constructor', 'src/data.__proto__'])
      expect(reviewHighlight(path, '<b>')).toBeUndefined()
    expect(reviewHighlight(note.path, 'x'.repeat(8192))).toBeUndefined()
    expect(reviewHighlight(note.path, '[redacted]')).toBeUndefined()
  })
})
