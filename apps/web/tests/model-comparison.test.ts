import type { CodingAgentModel } from '../../../packages/contracts/models'
import { expect, it, vi } from 'vitest'
import {
  comparisonAttempt,
  comparisonStates,
  fileChanges,
  inheritedChoice,
  pinChoice,
  testPlan,
} from '../src/model-comparison'

it('pins the displayed model and settings without inheriting another provider’s preferences', () => {
  const agent = {
    provider: 'codex' as const,
    model: 'quick',
    speed: 'priority',
    reasoning: 'low',
    codingAgentDefaults: { claude: { model: 'sonnet', reasoning: 'high', speed: '' } },
  }
  const codex = inheritedChoice(agent, 'codex')
  const empty = { model: '', reasoning: '', speed: '' }
  const model = {
    model: 'deep',
    displayName: 'Deep thinker',
    description: '',
    hidden: false,
    isDefault: true,
    routes: [],
    supportedReasoningEfforts: [],
    defaultServiceTier: null,
    resolvedModel: null,
    serviceTiers: [],
    defaultReasoningEffort: 'medium',
  } satisfies CodingAgentModel
  expect(pinChoice({ ...empty, provider: 'codex' }, codex, [model])).toEqual({ provider: 'codex', ...codex })
  expect(pinChoice({ ...empty, provider: 'codex', model: 'deep' }, codex, [model])).toEqual({
    provider: 'codex',
    model: 'deep',
    reasoning: 'medium',
    speed: 'standard',
  })
  expect(pinChoice({ ...empty, provider: 'claude' }, inheritedChoice(agent, 'claude'), [])).toEqual({
    provider: 'claude',
    model: 'sonnet',
    reasoning: 'high',
    speed: '',
  })
  expect(pinChoice({ ...empty, provider: 'opencode' }, empty, [model]).model).toBe('deep')
})

it('preserves order in the common plan and bounds every non-empty command', () => {
  expect(testPlan('  test a  \n\n test b\r\n test a')).toEqual({ tests: ['test a', 'test b', 'test a'], error: '' })
  expect(testPlan('a\n'.repeat(9)).error).toBeTruthy()
  expect(testPlan('a'.repeat(501)).error).toBeTruthy()
  expect(testPlan('a'.repeat(500)).error).toBe('')
  expect(testPlan(`${'a'.repeat(499)}🎯`).error).toBe('')
  expect(testPlan(`${'a'.repeat(500)}🎯`).error).toBeTruthy()
})

it('keeps failure, invalid report, absent report and pending questions distinct', () => {
  expect(['failed', 'invalid', 'missing', 'question'].map(state => comparisonStates[state]))
    .toEqual(['Execution failed', 'Invalid report', 'No report', 'Needs an answer'])
})

it('only identifies exclusive files when both candidates reported a diff', () => {
  const left = { added: 0, removed: 1, files: ['shared', 'left', 'left'] }
  const right = { added: 1, removed: 0, files: ['right', 'shared'] }
  expect(fileChanges([left, { ...right, added: undefined }])).toBeUndefined()
  expect(fileChanges([left, right])).toEqual([
    { label: 'Both', files: ['shared'] },
    { label: 'A only', files: ['left'] },
    { label: 'B only', files: ['right'] },
  ])
})

it('retains the request ID across an uncertain launch without saving task text', async () => {
  const storage = new Map<string, string>()
  vi.stubGlobal('sessionStorage', {
    getItem: storage.get.bind(storage),
    setItem: storage.set.bind(storage),
    removeItem: storage.delete.bind(storage),
  })
  try {
    const input = { task: 'private task', tests: ['private command'], revision: 'abc' }
    const first = await comparisonAttempt(input, 'scope')
    expect(JSON.stringify([...storage])).not.toContain('private')
    expect((await comparisonAttempt(input, 'scope')).requestId).toBe(first.requestId)
    expect((await comparisonAttempt(input, 'other')).requestId).not.toBe(first.requestId)
    expect((await comparisonAttempt({ ...input, revision: 'def' }, 'scope')).requestId).not.toBe(first.requestId)
    first.confirmed()
    expect((await comparisonAttempt(input, 'scope')).requestId).not.toBe(first.requestId)
  }
  finally {
    vi.unstubAllGlobals()
  }
})
