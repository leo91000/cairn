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
  const missingAgent = !!agent && !agentId
  const selected = agentId ?? (!missingAgent && agents.length === 1 ? agents[0] : '')
  const trigger = hook?.trigger.type === 'plugin'
    ? `plugin(${JSON.stringify(hook.trigger.instanceId)}, ${JSON.stringify(hook.trigger.hook)})`
    : typeof instance === 'string' && instance
      ? `plugin(${JSON.stringify(instance)}, "")`
      : 'clock("0 9 * * *", "UTC")'
  const hints = []
  if (!selected)
    hints.push(missingAgent ? 'The requested agent is unavailable. Choose an ID from Agents below.' : 'Copy an agent ID from Agents below.')
  if (instance && !hook)
    hints.push('No matching plugin hook. Choose a trigger from the reference below.')
  return `${hints.map(line => `// ${line}\n`).join('')}const agent = ${JSON.stringify(selected)}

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

export function handlerFields({
  name,
  executionAgentId,
  trigger,
  description,
  limits,
  handler,
}: HookRuleDefinition) {
  return {
    name,
    executionAgentId,
    trigger: JSON.stringify(trigger),
    options: JSON.stringify({ description, limits, handler }, null, 2),
  }
}

/** The hourly limits written in the settings, or nothing while these cannot be read. */
export function optionLimits(options: string): Partial<HookRuleDefinition['limits']> | undefined {
  try {
    const { limits } = JSON.parse(options)
    return limits && typeof limits === 'object' && !Array.isArray(limits) ? limits : {}
  }
  catch {
    return undefined
  }
}

/** The description written in the settings, or nothing while these cannot be read. */
export function optionDescription(options: string): string | undefined {
  try {
    const { description } = JSON.parse(options)
    return typeof description === 'string' ? description : ''
  }
  catch {
    return undefined
  }
}

/** The settings with some of their fields replaced; settings that cannot be read stay as written. */
export function withOptions(options: string, change: Pick<Partial<HookRuleDefinition>, 'description'> & { limits?: Partial<HookRuleDefinition['limits']> }) {
  try {
    const current = JSON.parse(options)
    return JSON.stringify({ ...current, ...change, ...(change.limits ? { limits: { ...current.limits, ...change.limits } } : {}) }, null, 2)
  }
  catch {
    return options
  }
}

/** The trigger written as JSON, or nothing while it cannot be read. */
export function readTrigger(trigger: string): HookRuleDefinition['trigger'] | undefined {
  try {
    const value = JSON.parse(trigger)
    // The installation's own default: a schedule may leave its time zone out.
    if (value?.type === 'clock')
      return { ...value, timezone: typeof value.timezone === 'string' ? value.timezone : 'Europe/Paris' }
    return value?.type === 'plugin' || value?.type === 'cairn' ? value : undefined
  }
  catch {
    return undefined
  }
}

export function handlerDraft(catalog: HookRuleCatalog, agent: unknown, instance: unknown) {
  const selected = catalog.agents.find(entry => entry.agentId === agent)?.agentId
  const hook = catalog.hooks.find(({ trigger, agentIds }) =>
    trigger.type === 'plugin' && trigger.instanceId === instance && (!selected || agentIds.includes(selected)))
  const agents = hook?.agentIds ?? catalog.agents.map(entry => entry.agentId)
  return handlerFields({
    name: 'My rule',
    executionAgentId: selected ?? (!agent && agents.length === 1 ? agents[0] : ''),
    trigger: hook?.trigger ?? (typeof instance === 'string' && instance
      ? { type: 'plugin', instanceId: instance, hook: '' }
      : { type: 'clock', cron: '0 9 * * *', timezone: 'UTC' }),
    handler: { tools: [] },
    limits: catalog.limits.defaultLimits,
    description: '',
    steps: [],
  })
}

export function handlerRequest(fields: ReturnType<typeof handlerFields>, code: string): HookRuleDefinition {
  const options = JSON.parse(fields.options)
  if (!options?.handler || typeof options.handler !== 'object' || Array.isArray(options.handler))
    throw new Error('Include handler with a tools list in the settings.')
  return {
    ...options,
    name: fields.name,
    executionAgentId: fields.executionAgentId,
    trigger: JSON.parse(fields.trigger),
    steps: [],
    code,
  }
}

export const handlerSignatures = [
  'await cairn.startAgent({ prompt, key?, author?, ifBound?, deduplicationKey?, unlessRuleWorking? })',
  'await cairn.callTool(instanceId, tool, input)',
  'await cairn.storeValue(name, value, key?)',
  'await cairn.ruleConversationWorking()',
  'await cairn.valueEquals(name, expected)',
  'await cairn.wait(seconds)',
  'await cairn.steerConversation(key, message)',
  'await cairn.answerQuestion(key, answer)',
  'await cairn.cancelConversation(key)',
]
