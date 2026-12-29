import type { CodingAgentModel } from '../../../packages/contracts/models'
import { expect, it, vi } from 'vitest'
import {
  comparisonAttempt,
  comparisonRetryReceipt,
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
    reasoning: '',
    speed: 'standard',
  })
  const supported = { ...model, supportedReasoningEfforts: [{ reasoningEffort: 'medium', description: '' }] }
  expect(pinChoice({ ...empty, provider: 'codex', model: 'deep' }, codex, [supported]).reasoning).toBe('medium')
  expect(pinChoice({
    ...empty,
    provider: 'codex',
    model: 'deep',
    reasoning: 'high',
  }, codex, [model]).reasoning).toBe('high')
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

function stubSessionStorage() {
  const storage = new Map<string, string>()
  vi.stubGlobal('sessionStorage', {
    getItem: storage.get.bind(storage),
    setItem: storage.set.bind(storage),
    removeItem: storage.delete.bind(storage),
  })
  return storage
}

it('retains the request ID across an uncertain launch without saving task text', async () => {
  const storage = stubSessionStorage()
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

it('isolates pending retries by workspace scope and candidate until confirmation', () => {
  const storage = stubSessionStorage()
  try {
    const first = comparisonRetryReceipt('account:installation', 'candidate')
    const requestId = first.begin()
    expect([...storage.values()]).toEqual([requestId])
    expect(comparisonRetryReceipt('other:installation', 'candidate').pending()).toBeUndefined()
    expect(comparisonRetryReceipt('account:other', 'candidate').pending()).toBeUndefined()
    expect(comparisonRetryReceipt('account:installation', 'other').pending()).toBeUndefined()

    const reopened = comparisonRetryReceipt('account:installation', 'candidate')
    expect(reopened.begin()).toBe(requestId)
    reopened.clear(requestId)
    expect(storage.size).toBe(0)

    const next = reopened.begin()
    expect(next).not.toBe(requestId)
    first.clear(requestId)
    expect(reopened.pending()).toBe(next)
    reopened.clear()
    expect(storage.size).toBe(0)
  }
  finally {
    vi.unstubAllGlobals()
  }
})

it('retains a pending retry across navigation when tab storage is unavailable', () => {
  vi.stubGlobal('sessionStorage', undefined)
  try {
    const requestId = comparisonRetryReceipt('scope', 'candidate').begin()
    const reopened = comparisonRetryReceipt('scope', 'candidate')
    expect(reopened.begin()).toBe(requestId)
    reopened.clear()
    expect(reopened.pending()).toBeUndefined()
  }
  finally {
    vi.unstubAllGlobals()
  }
})
