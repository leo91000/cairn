import type { HookRuleCatalog } from '../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'

// The browser already parsed 1.0 and 1 as the same number. Only the
// installation can check a conversion against the original stored version.
export const generatedSourceNotice = 'Generated from a structured rule. Copying this code can turn 1.0 into 1 and change CEL results. Use the structured API to preserve numeric types.'

const unsafeIntegerMessage = 'This rule contains an integer outside JavaScript’s safe range. To avoid rounding it, edit the original definition through the API.'

function unsafeInteger(value: unknown) {
  return typeof value === 'number' && Number.isInteger(value) && !Number.isSafeInteger(value)
}

function wrap(json: string) {
  // Object initializers need a computed key for __proto__. Only touch keys,
  // including when the JSON has no newlines or indentation.
  return `return rule(${json.replace(/([{,]\s*)"__proto__":/g, '$1["__proto__"]:')})`
}

export function ruleCode(definition: HookRuleDefinition): { source: string, problem?: string } {
  if (definition.code != null)
    return { source: definition.code }

  // JSON.parse may already have rounded an integer sent by the installation.
  let unsafe = false
  const pretty = JSON.stringify(definition, (_, value) => {
    if (!unsafeInteger(value))
      return value
    unsafe = true
    return '[unsafe integer]'
  }, 2)
  if (unsafe)
    return { source: pretty, problem: unsafeIntegerMessage }

  const encoder = new TextEncoder()

  function fits(source: string) {
    return encoder.encode(source).length <= 320_000
      && encoder.encode(JSON.stringify({ ...definition, code: source })).length <= 524_288
  }

  const source = wrap(pretty)
  if (fits(source))
    return { source }

  const json = JSON.stringify(definition)
  const compact = wrap(json)
  if (fits(compact))
    return { source: compact }

  return { source: json, problem: 'This rule is too large to convert to JavaScript. Edit the existing definition through the structured API.' }
}

export function displayRuleCode(definition: HookRuleDefinition) {
  const { source, problem } = ruleCode(definition)
  return problem ? `${problem}\n\n${source}` : source
}

export function savedDefinition({ code: _code, ...definition }: HookRuleDefinition) {
  let unsafe = false
  const json = JSON.stringify(definition, (_, value) => {
    unsafe ||= unsafeInteger(value)
    return value
  }, 2)
  return { json, unsafe }
}

export function starterCode(catalog: HookRuleCatalog, agent: unknown, instance: unknown) {
  const agentId = catalog.agents.find(entry => entry.agentId === agent)?.agentId
  const hook = catalog.hooks.find(({ trigger, agentIds }) =>
    trigger.type === 'plugin' && trigger.instanceId === instance && (!agentId || agentIds.includes(agentId)))
  const agents = hook?.agentIds ?? catalog.agents.map(entry => entry.agentId)
  const selected = agentId ?? (agents.length === 1 ? agents[0] : '')
  const trigger = hook?.trigger.type === 'plugin'
    ? `plugin(${JSON.stringify(hook.trigger.instanceId)}, ${JSON.stringify(hook.trigger.hook)})`
    : 'clock("0 9 * * *", "UTC")'
  return `${selected ? '' : '// Copy an agent ID from Agents below.\n'}const agent = ${JSON.stringify(selected)}

return rule({
  name: "My rule",
  trigger: ${trigger},
  executionAgentId: agent,
  steps: [
    storeValue("remember", "lastRun", cel("now")),
  ],
})`
}

export const signatures = [
  'rule({ name, executionAgentId, trigger, steps, limits?, description? })',
  'action(id, actionObject, label)',
  'clock(cron, timezone) · once(epochMs, timezone)',
  'plugin(instanceId, hook) · conversation(hook)',
  'when(id, condition, thenSteps, elseSteps)',
  'all(...conditions)',
  'any(...conditions)',
  'not(condition)',
  'compare(left, operator, right?)',
  'authorIn(author, people)',
  'authorStartedConversation(author, key)',
  'conversationExists(key)',
  'authorQuota(author, limit, windowMinutes)',
  'ruleConversationWorking()',
  'forEach(id, items, itemName, steps)',
  'startAgent(id, agentId, prompt, options)',
  'callTool(id, instanceId, tool, input)',
  'steerConversation(id, key, message)',
  'cancelConversation(id, key)',
  'answerQuestion(id, key, answer)',
  'storeValue(id, name, value, key?)',
  'wait(id, seconds)',
  'cel(expression) · template(text) · literal(value)',
]
