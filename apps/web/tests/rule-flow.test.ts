import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'
import { describe, expect, it } from 'vitest'
import { flowSteps } from '../src/rule-flow'

const names = { agent: (id: string) => id === 'reviewer' ? 'Reviewer' : 'Agent', catalog: null }

function definition(part: Partial<HookRuleDefinition>): HookRuleDefinition {
  return {
    name: 'Rule',
    description: '',
    executionAgentId: 'reviewer',
    trigger: { type: 'clock', cron: '0 9 * * *', timezone: 'UTC' },
    limits: { triggeringsPerHour: 20, conversationsPerHour: 10 },
    steps: [],
    ...part,
  }
}

describe('what a rule does, in words', () => {
  it('tells a condition, both of its sides and how deep they sit', () => {
    const steps = flowSteps(definition({
      steps: [{
        id: 'check',
        type: 'if',
        condition: { type: 'not', condition: { type: 'ruleConversationWorking' } },
        then: [{ id: 'start', type: 'action', action: { type: 'startAgent', agentId: 'reviewer', prompt: { type: 'literal', value: 'Read it' } } }],
        otherwise: [{ id: 'pause', type: 'action', action: { type: 'wait', seconds: { type: 'literal', value: 7200 } } }],
      }],
    }), names)
    expect(steps).toMatchObject([
      {
        kind: 'condition',
        title: 'No conversation of this rule is still working',
        detail: undefined,
        depth: 0,
      },
      {
        kind: 'agent',
        branch: 'Then',
        label: 'Reviewer does',
        title: 'Start a conversation',
        detail: '“Read it”',
        agentId: 'reviewer',
        depth: 1,
      },
      {
        kind: 'wait',
        branch: 'Otherwise',
        title: '2 hours',
        depth: 1,
      },
    ])
  })

  it('says when a launch waits for the previous one to end', () => {
    expect(flowSteps(definition({
      steps: [{
        id: 'start',
        type: 'action',
        action: {
          type: 'startAgent',
          agentId: 'reviewer',
          prompt: { type: 'literal', value: 'Go' },
          unlessRuleWorking: true,
        },
      }],
    }), names)).toMatchObject([{ title: 'Start a conversation, unless one of this rule is still working' }])
  })

  it('keeps the logic of formulas and the names written in the rule', () => {
    const say = (condition: object) => flowSteps(definition({
      steps: [{
        id: 'if',
        type: 'if',
        condition,
        then: [],
        otherwise: [],
      }],
    } as object), names)[0]!.title
    const either = { type: 'formula', expression: 'a == 1 || b == 2' }
    const draft = { type: 'formula', expression: 'payload.draft == false' }
    expect(say(either)).toBe('a == 1 || b == 2')
    expect(say({ type: 'all', conditions: [either] })).toBe('a == 1 || b == 2')
    expect(say({ type: 'all', conditions: [either, draft] })).toBe('(a == 1 || b == 2) and payload.draft == false')
    expect(say({ type: 'all', conditions: [draft, { type: 'any', conditions: [either] }] })).toBe('payload.draft == false and (a == 1 || b == 2)')
    expect(say({ type: 'all', conditions: [draft, { type: 'all', conditions: [{ type: 'any', conditions: [draft, either] }] }] }))
      .toBe('payload.draft == false and (payload.draft == false or (a == 1 || b == 2))')
    expect(say({ type: 'not', condition: either })).toBe('Not (a == 1 || b == 2)')
  })

  it('says that a step after a condition no longer depends on it', () => {
    const wait = (id: string) => ({ id, type: 'action', action: { type: 'wait', seconds: { type: 'literal', value: 60 } } })
    const steps = flowSteps(definition({
      steps: [{
        id: 'if',
        type: 'if',
        condition: { type: 'ruleConversationWorking' },
        then: [wait('in'), wait('still')],
        otherwise: [],
      }, wait('after'), wait('last')],
    } as object), names)
    expect(steps.map(step => [step.key, step.depth, step.branch])).toEqual([
      ['if', 0, undefined],
      ['in', 1, 'Then'],
      ['still', 1, undefined],
      ['after', 0, 'Afterwards'],
      ['last', 0, undefined],
    ])
  })

  it('keeps the name its author gave to a step', () => {
    expect(flowSteps(definition({
      steps: [{
        id: 'note',
        type: 'action',
        label: 'Remember the sender',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'sender',
          value: { type: 'formula', expression: 'payload.author' },
        },
      }],
    }), names)).toMatchObject([{ title: 'Remember the sender', detail: 'sender · payload.author' }])
  })

  it('reads what JavaScript may do from the calls it names, and says its conditions are in the code', () => {
    const steps = flowSteps(definition({
      handler: { tools: [{ instanceId: 'mail', tool: 'send_reply' }] },
      code: 'if (payload.draft) return\nawait cairn.storeValue("seen", now)\nawait cairn.startAgent({ prompt: "Go" })',
    }), names)
    // A tool the rule is allowed to call is not a step while the code never calls one.
    expect(steps).toMatchObject([
      { kind: 'code', title: 'Its JavaScript decides', detail: 'It may also remember a value' },
      { kind: 'agent', label: 'Reviewer may', title: 'Start a conversation' },
    ])
  })

  it.each([
    ['taken apart', 'const { startAgent, callTool } = cairn\nawait startAgent({ prompt: "Go" })', ['code', 'agent', 'tool']],
    ['split across lines', 'await cairn\n  .callTool({ tool: "send_reply" })', ['code', 'tool']],
    ['chosen while it runs', 'await cairn[payload.action]()', ['code', 'agent', 'tool']],
    ['through an alias', 'const actions = cairn\nawait actions[payload.action](payload.options)', ['code', 'agent', 'tool']],
    ['through a second alias', 'const actions = cairn, $aliasβ = actions\nawait $aliasβ?.[payload.action]()', ['code', 'agent', 'tool']],
    ['with unrelated indexing', 'const actions = cairn\nawait actions.storeValue("first", payload.items[0])', ['code']],
    ['only in a comment', '// await cairn.startAgent({})\n/* cairn.callTool() */\nawait cairn.storeValue("a", 1)', ['code']],
    ['beside an address', 'const url = "https://example.test"; await cairn.startAgent({ prompt: url })', ['code', 'agent']],
  ])('finds the helpers of a handler %s', (_name, code, kinds) => {
    const steps = flowSteps(definition({ handler: { tools: [{ instanceId: 'mail', tool: 'send_reply' }] }, code }), names)
    expect(steps.map(step => step.kind)).toEqual(kinds)
  })
})
