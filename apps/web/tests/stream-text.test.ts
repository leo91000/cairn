import { describe, expect, it } from 'vitest'
import { columnShares, tableWidth } from '../src/reply-tables'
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

  it('hides links wrapped in emphasis, underscores and nested list content', () => {
    expect(streamingText('1. **[Docs](https://exa')).toBe('1. **Docs**')
    expect(streamingText('([docs](https://ex')).toBe('(docs')
    expect(streamingText('Use _emph')).toBe('Use _emph_')
    expect(streamingText('Use __strong')).toBe('Use __strong__')
    expect(streamingText('Use ***bold ital')).toBe('Use ***bold ital***')
    expect(streamingText('Use my_var')).toBe('Use my_var')
    expect(streamingText('1. Item\n    - Sub with **bold')).toBe('1. Item\n    - Sub with **bold**')
    expect(streamingText('1. Item\n    - See [docs](https://ex')).toBe('1. Item\n    - See docs')
    expect(streamingText('Text\n\n    code **raw')).toBe('Text\n\n    code **raw')
    expect(streamingText('Path C:\\Users and **bold')).toBe('Path C:\\Users and **bold**')
    expect(streamingText('Keep \\**raw')).toBe('Keep \\**raw')
  })

  it('closes code spans, nested emphasis and partial fences without raw markers', () => {
    expect(streamingText('**Run `npm')).toBe('**Run `npm`**')
    expect(streamingText('- **`--force`')).toBe('- **`--force`**')
    expect(streamingText('Use the [`Vec`](https://doc.r')).toBe('Use the `Vec`')
    expect(streamingText('**Note: *v')).toBe('**Note: *v***')
    expect(streamingText('```js\nlet a = 1\n`')).toBe('```js\nlet a = 1\n')
    expect(streamingText('```js\nlet a = 1\n``')).toBe('```js\nlet a = 1\n')
    expect(streamingText('See ![arch](https://x.y/a.p')).toBe('See ')
    expect(streamingText('See !')).toBe('See ')
    expect(streamingText('Tasks:\n- [ ] ')).toBe('Tasks:\n')
    expect(streamingText('~~strike~')).toBe('~~strike~~')
    expect(streamingText('Utilise `a*b` et **fin')).toBe('Utilise `a*b` et **fin**')
    expect(streamingText('Run ``a ` b`` then **go')).toBe('Run ``a ` b`` then **go**')
  })

  it('matches closers to the nearest openers and holds quoted markers', () => {
    expect(streamingText('- ```bash')).toBe('- ```bash')
    expect(streamingText('> ```py')).toBe('> ```py')
    expect(streamingText('1. a\n    ```bash')).toBe('1. a\n    ```bash')
    expect(streamingText('**Important : *vraiment***')).toBe('**Important : *vraiment***')
    expect(streamingText('- **Clé : *valeur*** puis la suite')).toBe('- **Clé : *valeur*** puis la suite')
    expect(streamingText('*Voir **ceci*** et plus')).toBe('*Voir **ceci*** et plus')
    expect(streamingText('Nested ***a* b** and')).toBe('Nested ***a* b** and')
    expect(streamingText('*italic with **nested bold*')).toBe('*italic with **nested bold***')
    expect(streamingText('Use ``foo`')).toBe('Use ``foo``')
    expect(streamingText('Edge: ``a `')).toBe('Edge: ``a ``')
    expect(streamingText('Note : l\'**')).toBe('Note : l\'')
    expect(streamingText('Text (**')).toBe('Text (')
    expect(streamingText('Voir __*')).toBe('Voir ')
    expect(streamingText('> Quote line\n> -')).toBe('> Quote line\n')
    expect(streamingText('> Quote line\n> =')).toBe('> Quote line\n')
    expect(streamingText('Text\n> 1')).toBe('Text\n')
  })

  it('keeps parentheses in labels, holds task boxes, empty nested quotes and stray tildes', () => {
    expect(streamingText('Voir [la doc (en anglais)](https://ex')).toBe('Voir la doc (en anglais)')
    expect(streamingText('Voir ![Schéma (v2)](https://ex.fr/s')).toBe('Voir ')
    expect(streamingText('Voir [Foo](https://fr.wikipedia.org/wiki/Foo_(bar)')).toBe('Voir Foo')
    expect(streamingText('Voir [Foo](https://x.fr) et [b](https://y')).toBe('Voir [Foo](https://x.fr) et b')
    expect(streamingText('- [ ] **')).toBe('')
    expect(streamingText('Voici :\n\n- [ ] [Lire la doc')).toBe('Voici :\n\n')
    expect(streamingText('Texte\n\n> >')).toBe('Texte\n\n')
    expect(streamingText('Texte\n\n> > *')).toBe('Texte\n\n')
    expect(streamingText('Prix (~')).toBe('Prix (')
  })

  it('opens emphasis and links after Unicode punctuation, CJK text and emoji', () => {
    expect(streamingText('注意：**重')).toBe('注意：**重**')
    expect(streamingText('注意：**重要*')).toBe('注意：**重要**')
    expect(streamingText('这是**重要*')).toBe('这是**重要**')
    expect(streamingText('🚀**bold*')).toBe('🚀**bold**')
    expect(streamingText('（~~删除')).toBe('（~~删除~~')
    expect(streamingText('x**2')).toBe('x**2')
    expect(streamingText('详见[官方文档](https://docs.exa')).toBe('详见官方文档')
    expect(streamingText('参考：[文档](https://a')).toBe('参考：文档')
    expect(streamingText('see [docs](https://a.b/?q=[1')).toBe('see docs')
    expect(streamingText('see [a [b] c](https://x')).toBe('see a [b] c')
  })

  it('keeps bare addresses as links and ASCII math literal', () => {
    expect(streamingText('See [https://a.com](https://a.com) for more')).toBe('See [https://a.com](https://a.com) for more')
    expect(streamingText('[www.a.com](https://a.com) docs')).toBe('[www.a.com](https://a.com) docs')
    expect(streamingText('See [https://a.com](https://a.co')).toBe('See https://a.com')
    expect(streamingText('**see https://example.com** and more')).toBe('**see https://example.com** and more')
    expect(streamingText('_see https://a.com_ then')).toBe('_see https://a.com_ then')
    expect(streamingText('Voir https://ex.com/a_(b)_c et **gras')).toBe('Voir https://ex.com/a_(b)_c et **gras**')
    expect(streamingText('(a+b)*c + d')).toBe('(a+b)*c + d')
    expect(streamingText('**Source:**[docs](https://a.b/c')).toBe('**Source:**')
    expect(streamingText('_Note_[docs](https://a.b/c')).toBe('_Note_')
    expect(streamingText('*(optional)*[docs](https://a.b')).toBe('*(optional)*')
    expect(streamingText('`a`[docs](u')).toBe('`a`docs')
    expect(streamingText('See ![a [')).toBe('See ')
    expect(streamingText('See ![a [b] c')).toBe('See ')
    expect(streamingText('Para\n\n_ ')).toBe('Para\n\n')
    expect(streamingText('See ![a [b](u)')).toBe('See ')
    expect(streamingText('See ![a [b](u)](v')).toBe('See ')
    expect(streamingText('Para\n\n* * ')).toBe('Para\n\n')
    expect(streamingText('Para\n\n- -')).toBe('Para\n\n')
    expect(streamingText('Para\n\n_ _')).toBe('Para\n\n')
    expect(streamingText('Use `a`[`b`](u')).toBe('Use `a`')
    expect(streamingText('Use **a**[**b**](u')).toBe('Use **a**')
    expect(streamingText('See `a` [`b`](u')).toBe('See `a` `b`')
    expect(streamingText('Intro\n\n[1]:')).toBe('Intro\n\n')
    expect(streamingText('Intro\n\n[1]: ')).toBe('Intro\n\n')
    expect(streamingText('[[1](u)')).toBe('[[1](u)')
    expect(streamingText('Sources: [[1](https://a.b/c)][[2](https://d.e)]')).toBe('Sources: [[1](https://a.b/c)][[2](https://d.e)]')
    expect(streamingText('[see [docs](u)')).toBe('[see [docs](u)')
    expect(streamingText('[0, 1) see [docs](u) ok')).toBe('[0, 1) see [docs](u) ok')
    expect(streamingText('[see https://a.b](u)[c](d')).toBe('[see https://a.b](u)c')
    expect(streamingText('[see https://a.b](u)![i](s')).toBe('[see https://a.b](u)')
    expect(streamingText('[doc](https://x.y)**bol')).toBe('[doc](https://x.y)**bol**')
    expect(streamingText('(1)**Note')).toBe('(1)**Note')
    expect(streamingText('`f()`**:**')).toBe('`f()`**:**')
    expect(streamingText('`f()`**:')).toBe('`f()`**:**')
    expect(streamingText('[RFC](u)**:**')).toBe('[RFC](u)**:**')
    expect(streamingText('See (!')).toBe('See (')
    expect(streamingText('Icon **!')).toBe('Icon ')
    expect(streamingText('Great!')).toBe('Great!')
    expect(streamingText('**[a](b)** et *c')).toBe('**[a](b)** et *c*')
    expect(streamingText('(a+b)**2 is the square')).toBe('(a+b)**2 is the square')
    expect(streamingText('arr[i]**2 times')).toBe('arr[i]**2 times')
    expect(streamingText('Price.**½ off')).toBe('Price.**½ off')
    expect(streamingText('**Input**/**Outp')).toBe('**Input**/**Outp**')
    expect(streamingText('~~old~~/~~ne')).toBe('~~old~~/~~ne~~')
    expect(streamingText('x=**5')).toBe('x=**5**')
    expect(streamingText('>**Not')).toBe('>**Not**')
    expect(streamingText('src/**/*.ts files')).toBe('src/**/*.ts files')
    expect(streamingText('glob src/*.ts files')).toBe('glob src/*.ts files')
    expect(streamingText('the regex a.*b matches')).toBe('the regex a.*b matches')
    expect(streamingText('Note:**bold*')).toBe('Note:**bold**')
  })

  it('holds a list number until its dot arrives', () => {
    expect(streamingText('1. First\n2')).toBe('1. First\n')
    expect(streamingText('1. First\n\n2')).toBe('1. First\n\n')
    expect(streamingText('1. First\n2. Sec')).toBe('1. First\n2. Sec')
  })

  it('holds a lone block marker that would restyle the paragraph above', () => {
    for (const marker of ['-', '- ', '=', '#', '>', '1.', '``'])
      expect(streamingText(`Options:\n${marker}`)).toBe('Options:\n')
    expect(streamingText('Options:\n- F')).toBe('Options:\n- F')
    expect(streamingText('```\n-')).toBe('```\n-')
  })
})

describe('table width', () => {
  it('keeps a narrow table at the pane width', () => {
    expect(tableWidth([10, 10], 390)).toBe(390)
  })

  it('gives every fitting column an even minimum, as on Android', () => {
    const shares = columnShares([9, 24, 24, 24], 358)
    expect(shares.reduce((sum, share) => sum + share, 0)).toBeCloseTo(100)
    expect(shares.every(share => Math.abs(share - 25) < 1e-9)).toBe(true)
    const wide = columnShares([10, 30], 420)
    expect(wide[0]! * 4.2).toBeCloseTo(420 / 5 + (420 - 420 / 5 * 2) / 4)
  })

  it('ends the first view on a column edge without a sliver below 72px', () => {
    const weights = [24, 9, 9, 9, 9]
    const total = weights.reduce((sum, weight) => sum + weight, 0)
    const width = tableWidth(weights, 300)
    let edge = 0
    const edges = weights.map(weight => (edge += weight / total * width))
    expect(edges.some(value => Math.abs(value - 300) < 0.5)).toBe(true)
    expect(Math.min(...weights) / total * width).toBeGreaterThanOrEqual(72)
  })
})

describe('table export', () => {
  it('neutralises formulas while keeping signed numbers and placeholders numeric', () => {
    const rows = [['A', 'B', 'C', 'D', 'E'], ['-12', '+3,5', '-', '=1', '@cmd']]
    expect(tableCsv(rows)).toBe('"A","B","C","D","E"\r\n"-12","+3,5","-","\'=1","\'@cmd"')
    expect(tableHtml([['A'], ['1. X\n2. Y']])).toBe('<table><tr><th>A</th></tr><tr><td>1. X<br>2. Y</td></tr></table>')
    expect(tableHtml([['<b>', 'x'], ['-A1', '"q"']])).toBe('<table><tr><th>&#60;b&#62;</th><th>x</th></tr><tr><td>\'-A1</td><td>&#34;q&#34;</td></tr></table>')
  })
})
