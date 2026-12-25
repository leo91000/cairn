import { describe, expect, it } from 'vitest'
import { changedLines } from '../src/rule-diff'

describe('changed lines', () => {
  it('marks nothing when the code is the saved one', () => {
    expect(changedLines('a\nb', 'a\nb')).toEqual([])
  })

  it('marks added and rewritten lines, and keeps the ones between them', () => {
    expect(changedLines('a\nb\nc\nd', 'a\nnew\nb\nc\nchanged')).toEqual([{ line: 1, count: 1 }, { line: 4, count: 1 }])
    expect(changedLines('a\nb', 'a\nx\ny\nb')).toEqual([{ line: 1, count: 2 }])
  })

  it('marks nothing where lines were only removed', () => {
    expect(changedLines('a\nb\nc', 'a\nc')).toEqual([])
  })

  it('stays quick on a large rewrite', () => {
    const before = Array.from({ length: 5000 }, (_, index) => `old ${index}`).join('\n')
    const after = Array.from({ length: 5000 }, (_, index) => `new ${index}`).join('\n')
    expect(changedLines(before, after)).toEqual([{ line: 0, count: 5000 }])
  })
})
