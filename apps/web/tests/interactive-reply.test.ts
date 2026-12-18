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
