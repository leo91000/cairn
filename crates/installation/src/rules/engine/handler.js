/* global cairn, input, run, serializeRule */
// The manager handles each call in order. No MCP operation is authorized.
const invoke = (kind, args) => cairn.call(kind, JSON.parse(serializeRule(args, true)))
const api = Object.freeze({
  ruleConversationWorking: () => invoke('ruleConversationWorking', {}),
  valueEquals: (name, expected) => invoke('valueEquals', { name, expected }),
  callTool: (instanceId, tool, input = {}) => invoke('callTool', { instanceId, tool, input }),
  startAgent: options => invoke('startAgent', options),
  steerConversation: (key, message) => invoke('steerConversation', { key, message }),
  answerQuestion: (key, answer) => invoke('answerQuestion', { key, answer }),
  cancelConversation: key => invoke('cancelConversation', { key }),
  storeValue: (name, value, ...keys) => invoke('storeValue', keys.length ? { name, value, key: keys[0] } : { name, value }),
  wait: seconds => invoke('wait', { seconds }),
})

function unavailable() {
  throw new Error('Use now and event.id for repeatable handlers.')
}

Math.random = unavailable
globalThis.Date = unavailable
globalThis.performance = Object.freeze({ timeOrigin: input.now, now: () => 0 })
// eslint-disable-next-line antfu/no-top-level-await -- embedded in an async worker body
await run(api, input.payload, input.event, input.values, input.now)
