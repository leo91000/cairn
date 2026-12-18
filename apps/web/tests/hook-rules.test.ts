import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { RuleNode } from '../../../packages/contracts/generated/typescript/RuleNode'
import { expect, it } from 'vitest'
import { sameRuleDefinition } from '../src/hook-rules'
import { displayRuleCode, ruleCode, savedDefinition } from '../src/rule-code'
import { scheduledTimestamp } from '../src/schedule-time'

const action: RuleNode = {
  type: 'action',
  id: 'remember',
  action: {
    type: 'storeValue',
    scope: 'rule',
    name: 'last',
    value: { type: 'literal', value: { text: 'équipe {{name}}', flags: [true, false], missing: null } },
  },
}

function definition(): HookRuleDefinition {
  return {
    name: 'Support',
    description: '',
    trigger: { type: 'cairn', hook: 'replyReady' },
    executionAgentId: '00000000-0000-4000-8000-000000000001',
    limits: { triggeringsPerHour: 60, conversationsPerHour: 5 },
    steps: [{
      type: 'if',
      id: 'trusted',
      condition: { type: 'all', conditions: [] },
      then: [],
      otherwise: [],
    }],
  }
}

it('compares client drafts without depending on property order and retains null data', () => {
  const original: HookRuleDefinition = { ...definition(), steps: [action] }
  const reordered = Object.fromEntries(Object.entries(original).reverse()) as HookRuleDefinition
  expect(sameRuleDefinition(original, reordered)).toBe(true)
  const optional = JSON.parse(JSON.stringify(original)) as HookRuleDefinition
  if (optional.steps[0].type === 'action' && optional.steps[0].action.type === 'storeValue')
    optional.steps[0].action.key = null
  optional.steps[0] = { ...optional.steps[0], label: '' } as RuleNode
  expect(sameRuleDefinition(original, optional)).toBe(true)
  const changed = JSON.parse(JSON.stringify(original)) as HookRuleDefinition
  if (changed.steps[0].type === 'action' && changed.steps[0].action.type === 'storeValue' && changed.steps[0].action.value.type === 'literal')
    delete (changed.steps[0].action.value.value as any).missing
  expect(sameRuleDefinition(original, changed)).toBe(false)
})

it('keeps saved JavaScript exactly and compares source on retries', () => {
  const snapshot = definition()
  const code = '// équipe\nreturn rule({})\n'
  expect(ruleCode({ ...snapshot, code }).source).toBe(code)
  expect(sameRuleDefinition({ ...snapshot, code }, { ...snapshot, code: code.trim() })).toBe(false)
})

it('preserves typed literals and computed keys when editing a legacy version', () => {
  const snapshot = { ...definition(), steps: [action] }
  const { source: code } = ruleCode(snapshot)
  expect(code).toContain('"missing": null')
  expect(code).toContain('"équipe {{name}}"')
  expect(ruleCode(JSON.parse('{"__proto__": true}')).source).toContain('["__proto__"]: true')
})

it('compacts legacy code when its escaped source and steps would exceed the version limit', () => {
  const snapshot: HookRuleDefinition = {
    ...definition(),
    trigger: { type: 'clock', cron: '0 9 * * *', timezone: 'UTC' },
    steps: [
      { type: 'action', id: 's', action: { type: 'startAgent', agentId: 'a', prompt: { type: 'literal', value: '😀'.repeat(50000) } } },
      {
        type: 'action',
        id: 't',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'data',
          value: { type: 'literal', value: Array.from({ length: 7700 }).fill(0) },
        },
      },
    ],
  }
  const bytes = (text: string) => new TextEncoder().encode(text).length
  const pretty = `return rule(${JSON.stringify(snapshot, null, 2)})`
  expect(bytes(pretty)).toBeLessThan(320_000)
  expect(bytes(JSON.stringify({ ...snapshot, code: pretty }))).toBeGreaterThan(524_288)
  const { source: code } = ruleCode(snapshot)
  expect(code).toBe(`return rule(${JSON.stringify(snapshot)})`)
  expect(bytes(JSON.stringify({ ...snapshot, code }))).toBeLessThan(524_288)
})

it('directs the user to the structured API when even compact code exceeds the version limit', () => {
  const snapshot: HookRuleDefinition = {
    ...definition(),
    trigger: { type: 'clock', cron: '0 9 * * *', timezone: 'UTC' },
    steps: Array.from({ length: 6 }, (_, index) => ({
      type: 'action',
      id: `start${index}`,
      action: { type: 'startAgent', agentId: 'a', prompt: { type: 'literal', value: 'a'.repeat(45000) } },
    })),
  }
  expect(ruleCode(snapshot).problem).toContain('structured API')
  expect(displayRuleCode(snapshot)).toContain(JSON.stringify(snapshot))
})

it('shows numeric literals in compiled code and warns when JSON parsing may have rounded them', () => {
  const snapshot = JSON.parse('{"code":"return original()","steps":[{"value":9007199254740992}]}')
  const saved = savedDefinition(snapshot)
  expect(saved.unsafe).toBe(true)
  expect(JSON.parse(saved.json)).toEqual({ steps: [{ value: 2 ** 53 }] })
  expect(savedDefinition(definition()).unsafe).toBe(false)
})

it('rejects unsafe legacy integers even when JSON parsing already rounded them', () => {
  const snapshot = JSON.parse('{"steps":[{"value":9007199254740993}]}')
  expect(ruleCode(snapshot).problem).toContain('safe range')
  expect(displayRuleCode(snapshot)).not.toContain('9007199254740992')
  expect(ruleCode(JSON.parse('{"steps":[{"value":"9007199254740993"}]}')).source).toContain('"9007199254740993"')
  expect(ruleCode({ ...snapshot, code: 'return original()' }).source).toBe('return original()')
})

it('accepts a one-time Clock date at the end of year 9999', () => {
  expect(scheduledTimestamp('9999-12-31T09:00', 'UTC')).toBe(Date.parse('9999-12-31T09:00Z'))
})
