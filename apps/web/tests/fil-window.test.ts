import type { FilItem } from '../src/signal'
import { expect, it } from 'vitest'
import { filLayout, visibleFil } from '../src/fil-window'

function section(key: string, count: number) {
  const rows = Array.from({ length: count }, (_, index) => {
    const id = key + index
    const item: FilItem = {
      key: id,
      chatId: id,
      kind: 'recent',
      title: id,
      subtitle: '',
      agent: '',
      agentKey: '',
      project: null,
      at: 0,
      to: '/',
    }
    return { item, nested: false }
  })
  return { key, rows }
}

it('keeps the measured extent across sections, filtered gaps and pinned rows', () => {
  const heights = new Map([['a', 42], ['a0', 83], ['b12', 93]])
  const layout = filLayout([section('a', 1000), section('b', 1000)], heights)
  const start = 42 + 83 + 999 * 57 + 34
  expect(layout[1]!.offsets[0]).toBe(start)
  const [a, b] = visibleFil(layout, start + 500 * 57, 600, ['a1', 'b2', 'b2', 'b999'], 'fil')
  expect(a!.windowRows.map(row => row.item.key)).toEqual(['a1'])
  expect(a!.windowRows[0]!.gap).toBe(83)
  expect(a!.tail).toBe(998 * 57)
  expect(b!.windowRows.length).toBeLessThan(32)
  expect(b!.windowRows[0]!.rowId).toBe('fil-b2')
  expect(b!.windowRows.at(-1)!.rowId).toBe('fil-b999')
  expect(b!.windowRows.some(row => row.item.key === 'b500')).toBe(true)
  expect(b!.windowRows.reduce((size, row) => size + row.gap + 57, b!.tail)).toBe(999 * 57 + 93)
})

it('preserves empty section headings and reaches the final row after a jump', () => {
  const layout = filLayout([section('a', 0), section('b', 10000)], new Map())
  const [a, b] = visibleFil(layout, 570000 - 600, 600, [null, 'missing'], 'fil')
  expect(a!.windowRows).toEqual([])
  expect(a!.tail).toBe(0)
  expect(b!.windowRows.at(-1)!.item.key).toBe('b9999')
  expect(b!.tail).toBe(0)
})
