import type { ChatFallback } from '../../../packages/contracts/generated/typescript/ChatFallback'
import type { CodingAgentModel } from '../../../packages/contracts/models'
import type { SeenMove } from '../src/chat-fallback'
import { describe, expect, it } from 'vitest'
import {
  chatFallbackNotice,
  firstModelSelection,
  followMove,
  leftWithFirstModel,
  returnsToFirstModel,
} from '../src/chat-fallback'

function from(change: Partial<ChatFallback> = {}): ChatFallback {
  return {
    provider: 'codex',
    model: 'gpt-6-sol',
    reasoning: 'high',
    speed: '',
    reason: 'usage',
    at: 1,
    ...change,
  }
}

const models = [
  { model: 'gpt-6-sol', displayName: 'GPT-6 Sol' },
  { model: 'gpt-6-luna', displayName: 'GPT-6 Luna' },
] as CodingAgentModel[]
const claude = { provider: 'claude', model: 'opus' } as const
const luna = { provider: 'codex', model: 'gpt-6-luna' } as const

describe('a conversation on its agent’s fallback', () => {
  it('names the coding agent at work and why the first one stopped', () => {
    expect(chatFallbackNotice(from(), claude, models)).toEqual({
      title: 'Continuing on Claude Code',
      reason: 'Codex reached its usage limit.',
      first: 'Codex',
    })
    expect(chatFallbackNotice(from({ reason: 'account' }), claude, models).reason).toBe('No Codex account was signed in and active.')
    expect(chatFallbackNotice(from({ reason: 'model' }), claude, models).reason).toBe('No Codex account offered GPT-6 Sol.')
    expect(chatFallbackNotice(from({ reason: 'model', model: '' }), claude).reason).toBe('No Codex account offered its model.')
  })

  it('tells two models of one coding agent apart by name', () => {
    expect(chatFallbackNotice(from(), luna, models)).toEqual({
      title: 'Continuing on GPT-6 Luna',
      reason: 'GPT-6 Sol reached its usage limit.',
      first: 'GPT-6 Sol',
    })
  })

  it('selects the first model as it ran', () => {
    expect(firstModelSelection(from())).toEqual({
      provider: 'codex',
      model: 'gpt-6-sol',
      reasoning: 'high',
      speed: 'standard',
    })
    expect(firstModelSelection(from({ speed: 'fast' })).speed).toBe('fast')
    expect(firstModelSelection(from({ provider: 'claude', model: 'opus' })).speed).toBe('')
  })

  it('takes along what was chosen for the first model only', () => {
    expect(leftWithFirstModel(from(), { provider: 'codex', model: 'gpt-6-sol' })).toBe(true)
    // Only its reasoning or speed was chosen.
    expect(leftWithFirstModel(from(), { provider: 'codex', model: '' })).toBe(true)
    expect(leftWithFirstModel(from(), luna)).toBe(false)
    expect(leftWithFirstModel(from(), { provider: 'claude', model: '' })).toBe(false)
  })

  it('takes a move as new once, even when its notice leaves and comes back', () => {
    let seen: SeenMove | null = null
    const moves = [
      ['one', 1],
      ['one', 1],
      ['one', undefined],
      ['one', 1],
      ['one', 2],
      ['two', 1],
      ['two', undefined],
      ['two', 3],
    ] as const
    expect(moves.map(([chat, at]) => {
      const next = followMove(seen, { chat, at })
      seen = next.seen
      return next.moved
    })).toEqual([false, false, false, false, true, false, false, true])
  })

  it('knows when the next message already goes back', () => {
    expect(returnsToFirstModel(from(), claude, { provider: 'claude', model: '' })).toBe(false)
    expect(returnsToFirstModel(from(), claude, { provider: 'codex', model: 'gpt-6-sol' })).toBe(true)
    expect(returnsToFirstModel(from(), claude, luna)).toBe(false)
    expect(returnsToFirstModel(from(), luna, { provider: 'codex', model: '' })).toBe(false)
    expect(returnsToFirstModel(from(), luna, { provider: 'codex', model: 'gpt-6-sol' })).toBe(true)
  })
})
