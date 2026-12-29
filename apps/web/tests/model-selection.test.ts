import type { CodingAgentModel } from '../../../packages/contracts/models'
import { describe, expect, it } from 'vitest'
import { findCatalogModel, isClaudeDirectDefaultAlias, sameAcpInstance } from '../src/model-selection'

it('only offers models on the assigned ACP instance', () => {
  expect(sameAcpInstance('abc/first', 'abc/second')).toBe(true)
  expect(sameAcpInstance('abc/first', 'abcd/first')).toBe(false)
  expect(sameAcpInstance('abc/first', 'other/first')).toBe(false)
  expect(sameAcpInstance('abc', 'abc/first')).toBe(false)
  expect(sameAcpInstance('abc/first', 'abc/')).toBe(false)
  expect(sameAcpInstance('', 'other/first')).toBe(false)
})

function claudeModel(fields: Partial<CodingAgentModel>): CodingAgentModel {
  return {
    model: 'opus',
    displayName: 'Opus 5.5',
    description: '',
    hidden: false,
    isDefault: false,
    defaultReasoningEffort: 'medium',
    supportedReasoningEfforts: [],
    routes: [],
    serviceTiers: null,
    defaultServiceTier: null,
    resolvedModel: null,
    ...fields,
  }
}

function claudeDefaultRow() {
  return claudeModel({
    model: 'default',
    displayName: 'Opus 5.5 (1M context)',
    resolvedModel: 'claude-opus-5-5[1m]',
    isDefault: true,
  })
}

describe('claude model selection helpers', () => {
  it('matches direct family and concrete aliases without conflating hybrid aliases like opusplan', () => {
    const opus = claudeModel({ model: 'opus', resolvedModel: 'claude-opus-5-5' })
    const opus1m = claudeModel({ model: 'opus[1m]', resolvedModel: 'claude-opus-5-5[1m]' })
    const concrete = claudeModel({ model: 'claude-opus-5-5[1m]', resolvedModel: 'claude-opus-5-5[1m]' })
    const opusplan = claudeModel({ model: 'opusplan', resolvedModel: 'claude-opus-5-5' })
    const opusplan1m = claudeModel({ model: 'opusplan[1m]', resolvedModel: 'claude-opus-5-5[1m]' })
    const defaultRow = claudeModel({ model: 'default', resolvedModel: 'claude-opus-5-5' })

    expect(isClaudeDirectDefaultAlias(opus, 'claude-opus-5-5')).toBe(true)
    expect(isClaudeDirectDefaultAlias(opus1m, 'claude-opus-5-5[1m]')).toBe(true)
    expect(isClaudeDirectDefaultAlias(concrete, 'claude-opus-5-5[1m]')).toBe(true)
    expect(isClaudeDirectDefaultAlias(opus, 'claude-opus-5-5[1m]')).toBe(false)
    expect(isClaudeDirectDefaultAlias(opusplan, 'claude-opus-5-5')).toBe(false)
    expect(isClaudeDirectDefaultAlias(opusplan1m, 'claude-opus-5-5[1m]')).toBe(false)
    expect(isClaudeDirectDefaultAlias(defaultRow, 'claude-opus-5-5')).toBe(false)
  })

  it('resolves a pinned unaliased Claude 1M resolvedModel back to the default row', () => {
    const claudeDefault = claudeDefaultRow()
    const opus = claudeModel({
      model: 'opus',
      displayName: 'Opus 5.5',
      resolvedModel: 'claude-opus-5-5',
    })
    const opusplan1m = claudeModel({
      model: 'opusplan[1m]',
      displayName: 'Opus Plan (1M)',
      resolvedModel: 'claude-opus-5-5[1m]',
    })
    const sonnet = claudeModel({
      model: 'sonnet',
      displayName: 'Sonnet 5.5',
      resolvedModel: 'claude-sonnet-5-5',
    })
    const catalog = [claudeDefault, opus, opusplan1m, sonnet]

    // Unaliased [1m] resolvedModel resolves to `default`, never to hybrid `opusplan[1m]`.
    expect(findCatalogModel(catalog, 'claude', 'claude-opus-5-5[1m]')).toBe(claudeDefault)
    // Legacy concrete IDs that no longer match `default.resolvedModel` stay unresolved.
    expect(findCatalogModel(catalog, 'claude', 'claude-opus-4-0[1m]')).toBeUndefined()
    // Non-Claude providers only match exact model or route IDs.
    expect(findCatalogModel(catalog, 'codex', 'claude-opus-5-5[1m]')).toBeUndefined()
  })

  it('prefers a visible direct alias when one exists for the Claude default resolvedModel', () => {
    const claudeDefault = claudeDefaultRow()
    const opus1m = claudeModel({
      model: 'opus[1m]',
      displayName: 'Opus 5.5 (1M context)',
      resolvedModel: 'claude-opus-5-5[1m]',
    })

    expect(findCatalogModel([claudeDefault, opus1m], 'claude', 'claude-opus-5-5[1m]')).toBe(opus1m)
  })
})
