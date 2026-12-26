import type { HookRuleTrial } from '../../../packages/contracts/generated/typescript/HookRuleTrial'
import { expect, it } from 'vitest'
import { eventWords, trialAction, trialOutcome } from '../src/rule-trial'

const names = {
  agent: (id: string) => id === 'main' ? 'Main agent' : 'an agent',
  catalog: { tools: [{ instanceId: 'discord', tool: 'send_message', instanceName: 'Our server' }] } as never,
}

function trial(values: Partial<HookRuleTrial>): HookRuleTrial {
  return {
    source: 'recent',
    event: { hook: 'message', payload: {}, receivedAt: 1 },
    outcome: 'nothing',
    actions: [],
    continues: false,
    ...values,
  }
}

const start = {
  nodeId: 'a',
  label: '',
  kind: 'startAgent',
  input: { prompt: 'Help Alice' },
  agentId: 'main',
}
const send = {
  nodeId: 'b',
  label: '',
  kind: 'callTool',
  input: { channel: 'support', count: 2 },
  instanceId: 'discord',
  tool: 'send_message',
}

it('tells each action with the words it would use', () => {
  expect(trialAction(start, names)).toEqual({ title: 'Start a conversation with Main agent', detail: 'Help Alice' })
  expect(trialAction(send, names)).toEqual({ title: 'Send message with Our server', detail: 'channel: support\ncount: 2' })
  expect(trialAction({ ...send, instanceId: 'gone' }, names).title).toBe('Send message with a plugin')
  expect(trialAction({
    nodeId: 'c',
    label: '',
    kind: 'wait',
    input: 3600,
  }, names)).toEqual({ title: 'Wait 1 hour' })
  expect(trialAction({
    nodeId: 'd',
    label: '',
    kind: 'storeValue',
    input: { seen: true },
  }, names).detail).toBe('{"seen":true}')
})

it('says what an event would lead to', () => {
  expect(trialOutcome(trial({ outcome: 'acts', actions: [send, start] }), names).text)
    .toBe('Send message with Our server, then Start a conversation with Main agent')
  expect(trialOutcome(trial({}), names).text).toBe('It would do nothing')
  expect(trialOutcome(trial({ outcome: 'failed', error: 'x' }), names).text).toBe('It would fail')
})

it('names an event by its most telling words', () => {
  expect(eventWords({ repository: 'acme/site', title: ' Fix  the header ' })).toBe('Fix the header')
  expect(eventWords({ repository: 'acme/site', number: 3 })).toBe('acme/site')
  expect(eventWords({ number: 3 })).toBe('')
  expect(eventWords(null)).toBe('')
})
