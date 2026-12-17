import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { RuleNode } from '../../../packages/contracts/generated/typescript/RuleNode'
import { expect, it } from 'vitest'
import { sameRuleDefinition } from '../src/hook-rules'
import { ruleCode } from '../src/rule-code'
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
  expect(ruleCode({ ...snapshot, code })).toBe(code)
  expect(sameRuleDefinition({ ...snapshot, code }, { ...snapshot, code: code.trim() })).toBe(false)
})

it('preserves typed literals and computed keys when editing a legacy version', () => {
  const snapshot = { ...definition(), steps: [action] }
  const code = ruleCode(snapshot)
  expect(code).toContain('"missing": null')
  expect(code).toContain('"équipe {{name}}"')
  expect(ruleCode(JSON.parse('{"__proto__": true}'))).toContain('["__proto__"]: true')
})

it('accepts a one-time Clock date at the end of year 9999', () => {
  expect(scheduledTimestamp('9999-12-31T09:00', 'UTC')).toBe(Date.parse('9999-12-31T09:00Z'))
})
