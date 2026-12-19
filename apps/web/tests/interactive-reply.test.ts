import type { ReplyValues } from '../src/interactive-reply'
import { describe, expect, it } from 'vitest'
import fixtures from '../../../packages/interactive/cases.json'
import {
  displayValue,
  evaluateReply,
  replyParts,
  replySnapshot,
  toggleOption,
} from '../src/interactive-reply'

describe('interactive answers', () => {
  for (const example of fixtures) {
    it(example.name, () => {
      expect(evaluateReply(example.source, example.values as ReplyValues)).toMatchObject(example.expect)
    })
  }

  it('only activates a closed, top-level reply fence', () => {
    const source = fixtures[0]!.source
    const open = `\`\`\`cairn-ui\n${source}\n`
    const complete = `${open}\`\`\``
    const example = `\`\`\`\`md\n${complete}\n\`\`\`\``
    const quoted = complete.split('\n').map(line => `> ${line}`).join('\n')
    expect(replyParts(example)).toEqual([{ text: example }])
    expect(replyParts(quoted)).toEqual([{ text: quoted }])
    expect(replyParts(`Before\n${open}`)).toMatchObject([{ text: 'Before\n' }, { source, pending: true }])
    expect(replyParts(`Before\n${complete}\nAfter`)).toMatchObject([{ text: 'Before\n' }, { source, pending: false }, { text: '\nAfter' }])
  })

  it('copies a readable agent snapshot including prose and excluding the source fence', () => {
    const source = fixtures[0]!.source
    const response = ['Before', '```cairn-ui', source, '```', 'After'].join('\n')
    const copied = replySnapshot(response)
    expect(copied).toContain('Before')
    expect(copied).toContain('Estimated minutes without overhead')
    expect(copied).toContain('After')
    expect(copied).not.toContain('cairn-ui')
    expect(replySnapshot('Plain answer')).toBe('Plain answer')
  })

  it('retains the surrounding prose when copying a large answer', () => {
    const prefix = 'Narrative '.repeat(120_000)
    const source = fixtures[0]!.source
    const response = [prefix, '```cairn-ui', source, '```', 'After'].join('\n')
    const copied = replySnapshot(response)
    expect(copied.startsWith(prefix)).toBe(true)
    expect(copied.endsWith('After')).toBe(true)
    expect(copied).toContain('Estimated minutes without overhead')
    expect(copied).not.toContain('cairn-ui')
  })

  it('keeps rollback and edits local', () => {
    const source = fixtures[0]!.source
    const edits = { cache: true }
    expect(evaluateReply(source, edits)).toMatchObject({ valid: true, draft: expect.stringContaining('17 min') })
    expect(evaluateReply(source, edits, { disabled: ['bar'] })).toHaveProperty('error')
    expect(evaluateReply(source, {})).toMatchObject({ valid: true, draft: expect.stringContaining('18 min') })
    expect(toggleOption(toggleOption([], 'build'), 'build')).toEqual([])
  })
})

it('rounds display ties consistently with Android', () => {
  expect(displayValue(0.0078125)).toBe((0.007813).toLocaleString(undefined, { maximumFractionDigits: 6 }))
})

it.each([['<PRE><code>', '</code></pre>'], ['<!--', '-->'], ['<![CDATA[', ']]>'], ['<textarea>', '</textarea>']])('leaves examples inside %s inert when a real block follows', (start, end) => {
  const block = `\`\`\`cairn-ui\n${fixtures[0]!.source}\n\`\`\``
  const quoted = `${start}\n${block}\n${end}\n`
  expect(replyParts(quoted + block)).toMatchObject([{ text: quoted }, { pending: false }])
  expect(replySnapshot(quoted + block)).toBe(quoted + JSON.parse(fixtures[0]!.source).summary)
})

it('keeps folded JSON readable at emoji boundaries', () => {
  const sample = fixtures.find(example => example.name === 'Unicode inspector at truncation boundary')!
  const output = JSON.stringify(evaluateReply(sample.source, {}))
  expect(output).toContain(`${'x'.repeat(98)}…`)
  expect(output).not.toContain('\\ud83d')
})

it.each(['- ```sh\n  echo 1\n  ```\n\n', '12. ~~~sh\n    echo 1\n    ~~~\n\n', '```inline```\n'])('keeps the active fence after a literal %s', (example) => {
  const block = `\`\`\`cairn-ui\n${fixtures[0]!.source}\n\`\`\``
  expect(replyParts(example + block)).toMatchObject([{ text: example }, { pending: false }])
  expect(replySnapshot(example + block)).toBe(example + JSON.parse(fixtures[0]!.source).summary)
})
