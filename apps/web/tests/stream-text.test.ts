import { describe, expect, it } from 'vitest'
import { streamingText } from '../src/stream-text'
import { tableCsv, tableHtml } from '../src/table-csv'

describe('provisional streaming text', () => {
  it('reveals a table once its header, delimiter and first row are complete', () => {
    const table = 'Intro\n\n| Trajet | Durée |\n| --- | --- |\n| A | 1 h |\n'
    for (let end = 7; end < table.length; end++)
      expect(streamingText(table.slice(0, end))).toBe('Intro\n\n')
    expect(streamingText(table)).toBe(table)
    expect(streamingText(`${table}| B | 2`)).toBe(table)
    expect(streamingText(`${table}|`)).toBe(table)
    expect(streamingText(`${table}| B | 2 h |\n`)).toBe(`${table}| B | 2 h |\n`)
  })

  it('leaves pipes that are not a table, or inside code, untouched', () => {
    for (const text of ['a | b', '| a |\n| b |\n', 'Text\n| not | table |\nplain', '```\n| a |\n'])
      expect(streamingText(text)).toBe(text)
  })

  it('hides unfinished links and emphasis without touching code spans', () => {
    expect(streamingText('See [the docs](https://exam')).toBe('See the docs')
    expect(streamingText('See **bold')).toBe('See **bold**')
    expect(streamingText('See `docs` and **bold')).toBe('See `docs` and **bold**')
    expect(streamingText('Call `f(a[0]')).toBe('Call `f(a[0]`')
    expect(streamingText('```js\nconst ids = [42')).toBe('```js\nconst ids = [42')
    expect(streamingText('* item *it')).toBe('* item *it*')
    expect(streamingText('See [^1]')).toBe('See [^1]')
    expect(streamingText('See [1]')).toBe('See ')
    expect(streamingText('See [1].')).toBe('See [1].')
    expect(streamingText('Tasks:\n- [ ]')).toBe('Tasks:\n')
    expect(streamingText('Tasks:\n- **')).toBe('Tasks:\n')
  })

  it('holds a lone block marker that would restyle the paragraph above', () => {
    for (const marker of ['-', '- ', '=', '#', '>', '1.', '``'])
      expect(streamingText(`Options:\n${marker}`)).toBe('Options:\n')
    expect(streamingText('Options:\n- F')).toBe('Options:\n- F')
    expect(streamingText('```\n-')).toBe('```\n-')
  })
})

describe('table export', () => {
  it('neutralises formulas while keeping signed numbers and placeholders numeric', () => {
    const rows = [['A', 'B', 'C', 'D', 'E'], ['-12', '+3,5', '-', '=1', '@cmd']]
    expect(tableCsv(rows)).toBe('"A","B","C","D","E"\r\n"-12","+3,5","-","\'=1","\'@cmd"')
    expect(tableHtml([['<b>', 'x'], ['-A1', '"q"']])).toBe('<table><tr><th>&#60;b&#62;</th><th>x</th></tr><tr><td>\'-A1</td><td>&#34;q&#34;</td></tr></table>')
  })
})
