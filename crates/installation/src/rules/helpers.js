/* eslint-disable no-unused-vars, unused-imports/no-unused-vars -- called by the appended rule source */
// Prepended to a JavaScript function body in the isolated code worker.
// All event-dependent values are evaluated later by Cairn's rule engine.
// Validate during serialization so getters run only once and a failed
// computation cannot silently become a literal null in the worker response.
function serializeRule(definition) {
  return JSON.stringify(definition, function (key, value) {
    if (typeof value === 'object' && Object.prototype.toString.call(value) === '[object Number]')
      value = value.valueOf()
    if (typeof value === 'number' && !Number.isFinite(value))
      throw new TypeError('Rule numbers must be finite.')
    if (typeof value === 'function' || typeof value === 'symbol' || (value === undefined && Array.isArray(this)))
      throw new TypeError('Use JSON values in a rule. Use null for an empty array item.')
    return value
  })
}

function rule(definition) {
  return {
    description: '',
    limits: { triggeringsPerHour: 60, conversationsPerHour: 10 },
    ...definition,
  }
}

function clock(cron, timezone = 'UTC') {
  return { type: 'clock', cron, timezone }
}

function once(at, timezone = 'UTC') {
  return { type: 'clock', at, timezone }
}

function plugin(instanceId, hook) {
  return { type: 'plugin', instanceId, hook }
}

function conversation(hook) {
  return { type: 'cairn', hook }
}

function cel(expression) {
  return { type: 'formula', expression }
}

function template(text) {
  return { type: 'template', text }
}

function literal(value) {
  return { type: 'literal', value }
}

function ruleValue(value) {
  return ['literal', 'formula', 'template'].includes(value?.type) ? value : literal(value)
}

function all(...conditions) {
  return { type: 'all', conditions }
}

function any(...conditions) {
  return { type: 'any', conditions }
}

function not(condition) {
  return { type: 'not', condition }
}

function compare(left, operator, right) {
  return {
    type: 'compare',
    left: ruleValue(left),
    operator,
    right: right === undefined ? undefined : ruleValue(right),
  }
}

function authorIn(author, people) {
  return { type: 'authorIn', author: ruleValue(author), people }
}

function authorStartedConversation(author, key) {
  return { type: 'authorStartedConversation', author: ruleValue(author), key: ruleValue(key) }
}

function conversationExists(key) {
  return { type: 'conversationExists', key: ruleValue(key) }
}

function authorQuota(author, limit, windowMinutes) {
  return {
    type: 'authorQuota',
    author: ruleValue(author),
    limit,
    windowMinutes,
  }
}

function ruleConversationWorking() {
  return { type: 'ruleConversationWorking' }
}

function when(id, condition, then, otherwise = []) {
  return {
    type: 'if',
    id,
    condition,
    then,
    otherwise,
  }
}

function forEach(id, items, itemName, body) {
  return {
    type: 'forEach',
    id,
    items: ruleValue(items),
    itemName,
    body,
  }
}

function action(id, action, label = '') {
  return {
    type: 'action',
    id,
    label,
    action,
  }
}

function startAgent(id, agentId, prompt, options = {}) {
  const values = { ...options }
  for (const key of ['key', 'author', 'deduplicationKey']) {
    if (values[key] != null)
      values[key] = ruleValue(values[key])
  }

  return action(id, {
    ...values,
    type: 'startAgent',
    agentId,
    prompt: ruleValue(prompt),
  })
}

function callTool(id, instanceId, tool, input) {
  const args = Object.entries(input).map(([name, value]) => [name, ruleValue(value)])
  return action(id, {
    type: 'callTool',
    instanceId,
    tool,
    input: Object.fromEntries(args),
  })
}

function steerConversation(id, key, message) {
  return action(id, { type: 'steerConversation', key: ruleValue(key), message: ruleValue(message) })
}

function cancelConversation(id, key) {
  return action(id, { type: 'cancelConversation', key: ruleValue(key) })
}

function answerQuestion(id, key, answer) {
  return action(id, { type: 'answerQuestion', key: ruleValue(key), answer: ruleValue(answer) })
}

function storeValue(id, name, value, key) {
  const target = key === undefined ? { scope: 'rule' } : { scope: 'conversation', key: ruleValue(key) }
  return action(id, {
    type: 'storeValue',
    ...target,
    name,
    value: ruleValue(value),
  })
}

function wait(id, seconds) {
  return action(id, { type: 'wait', seconds: ruleValue(seconds) })
}
