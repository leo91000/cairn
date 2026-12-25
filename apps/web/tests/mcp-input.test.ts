import type { McpDraft } from '../src/mcp-input'
import { describe, expect, it } from 'vitest'
import corpus from '../../../tests/fixtures/mcp-input.json'
import {
  commandLookupVariable,
  formatMcpCommand,
  isPlaceholder,
  limitMcpName,
  looksPrivate,
  parseMcpInput,
  scopeWords,
  splitCommand,
} from '../src/mcp-input'

// The corpus omits default values. Android's McpInputTest reads the same cases.
const defaults = {
  key: '',
  url: '',
  command: '',
  args: [],
  env: [],
  environmentPlaceholders: {},
  token: '',
  tokenMissing: false,
  unsupportedHeaders: [],
  invalidArguments: false,
  invalidEnvironment: false,
  invalidHeaders: false,
  invalidUrl: false,
  legacySse: false,
}

function complete(draft: McpDraft) {
  return { ...draft, environmentPlaceholders: draft.environmentPlaceholders ?? {} }
}

describe('shared corpus', () => {
  it.each(corpus.parse)('parses $name', (example) => {
    const parsed = parseMcpInput(example.input)
    expect(parsed.kind).toBe(example.kind)
    const drafts = 'draft' in parsed ? [parsed.draft] : 'drafts' in parsed ? parsed.drafts : []
    expect(drafts.map(complete)).toEqual((example.drafts ?? []).map(draft => ({ ...defaults, ...draft })))
    expect('skipped' in parsed ? parsed.skipped : []).toEqual(example.skipped ?? [])
  })

  it.each(corpus.split)('splits $line', ({ line, parts }) => {
    expect(splitCommand(line)).toEqual(parts)
  })

  it.each([
    ['documentation placeholders', isPlaceholder, corpus.placeholders],
    ['local and private addresses', looksPrivate, corpus.privateAddresses],
    ['variables that can change which program runs', commandLookupVariable, corpus.lookupVariables],
  ] as const)('recognises %s', (_, recognises, { matches, others }) => {
    for (const value of matches)
      expect(recognises(value), value).toBe(true)
    for (const value of others)
      expect(recognises(value), value).toBe(false)
  })
})

it('explains a URL with another scheme', () => {
  expect(parseMcpInput('ftp://files.example.com')).toEqual({ kind: 'invalid', message: 'Use an http:// or https:// URL.' })
})

it('limits names without splitting a Unicode character', () => {
  const name = `${'a'.repeat(99)}😀`
  expect(limitMcpName(`${name}extra`)).toBe(name)
})

it('normalizes scopes with the manager’s whitespace set', () => {
  expect(scopeWords('\u0085repo\u00A0read\uFEFF')).toBe('repo read\uFEFF')
})

it('formats a command without losing argument boundaries', () => {
  const args = ['', 'two words', 'it\'s quoted', 'line one\nline two', 'a\\b']
  expect(parseMcpInput(formatMcpCommand('node', args))).toMatchObject({ kind: 'command', draft: { command: 'node', args } })
})
