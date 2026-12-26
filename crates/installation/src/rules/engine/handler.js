/* global cairn, input, run, serializeRule */
// The manager handles each call in order. No MCP operation is authorized.
const call = (kind, args) => cairn.call(kind, JSON.parse(serializeRule(args, true)))

// In a trial, no action ran: whatever reads the result of one ends the trial there.
const unknown = 'The result of an earlier action is not known.'
let read = false

function refuse() {
  read = true
  throw new Error(unknown)
}

// Awaiting it only asks whether it is a promise.
const withheld = new Proxy({}, {
  get: (_, name) => name === 'then' ? undefined : refuse(),
  has: refuse,
  ownKeys: refuse,
  getOwnPropertyDescriptor: refuse,
})

const isArray = Array.isArray
if (input.trial)
  Array.isArray = value => value === withheld ? refuse() : isArray(value)

function attempt(kind, args) {
  if (read)
    refuse()
  return call(kind, args).then(result => result?.cairnUnknownResult ? withheld : result)
}

const invoke = input.trial ? attempt : call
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
/* eslint-disable antfu/no-top-level-await -- embedded in an async worker body */
try {
  await run(api, input.payload, input.event, input.values, input.now)
}
finally {
  // The handler may have caught it, or failed because of it.
  if (read)
    // eslint-disable-next-line no-unsafe-finally -- nothing it decided since is known
    throw new Error(unknown)
}
