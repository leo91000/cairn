import type { HookRuleCatalog } from '../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'

export function ruleCode(definition: HookRuleDefinition) {
  if (definition.code != null)
    return definition.code
  // In object initializers __proto__ is special unless it is a computed key.
  const source = JSON.stringify(definition, null, 2).replace(/^(\s*)"__proto__":/gm, '$1["__proto__"]:')
  return `return rule(${source})`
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
