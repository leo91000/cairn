import type { HookRuleCatalog } from '../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { RuleAction } from '../../../packages/contracts/generated/typescript/RuleAction'
import type { RuleCondition } from '../../../packages/contracts/generated/typescript/RuleCondition'
import type { RuleNode } from '../../../packages/contracts/generated/typescript/RuleNode'
import type { RuleOperator } from '../../../packages/contracts/generated/typescript/RuleOperator'
import type { RuleValue } from '../../../packages/contracts/generated/typescript/RuleValue'

/** One card of "What happens": a step told to someone who will not read the code. */
export interface FlowStep {
  key: string
  kind: 'condition' | 'each' | 'agent' | 'tool' | 'conversation' | 'value' | 'wait' | 'code'
  label: string
  title: string
  detail?: string
  agentId?: string
  /** How deep it sits below the conditions and repetitions that lead to it. */
  depth: number
  /** The side of the condition above that it starts, or that it comes once the steps above it, set further in, are over. */
  branch?: 'Then' | 'Otherwise' | 'Afterwards'
}

interface Names {
  agent: (id: string) => string
  catalog: HookRuleCatalog | null
}

const operators: Record<RuleOperator, string> = {
  equals: 'is',
  notEquals: 'is not',
  contains: 'contains',
  startsWith: 'starts with',
  endsWith: 'ends with',
  matches: 'matches',
  in: 'is one of',
  present: 'is present',
  absent: 'is absent',
  greaterThan: 'is more than',
  lessThan: 'is less than',
}

/** A formula joined to other words keeps its own order of operations. */
const grouped = (expression: string) => /[|&?]/.test(expression) ? `(${expression})` : expression

function words(value: RuleValue): string {
  if (value.type === 'formula')
    return grouped(value.expression)
  if (value.type === 'template')
    return `“${value.text}”`
  return typeof value.value === 'string' ? `“${value.value}”` : JSON.stringify(value.value)
}

export function conditionWords(condition: RuleCondition, nested = false): string {
  switch (condition.type) {
    case 'all':
    case 'any': {
      const joined = condition.conditions.map(entry => conditionWords(entry, nested || condition.conditions.length > 1)).join(condition.type === 'all' ? ' and ' : ' or ')
      return nested && condition.conditions.length > 1 ? `(${joined})` : joined
    }

    case 'not':
      return condition.condition.type === 'ruleConversationWorking'
        ? 'no conversation of this rule is still working'
        : `not (${conditionWords(condition.condition)})`
    case 'compare':
      return [words(condition.left), operators[condition.operator], condition.right && !['present', 'absent'].includes(condition.operator) ? words(condition.right) : ''].filter(Boolean).join(' ')
    case 'formula':
      return nested ? grouped(condition.expression) : condition.expression
    case 'authorIn':
      return `${words(condition.author)} is ${condition.people.length === 1 ? 'the person chosen' : `one of ${condition.people.length} people`}`
    case 'authorStartedConversation':
      return `${words(condition.author)} started the conversation ${words(condition.key)}`
    case 'conversationExists':
      return `a conversation exists for ${words(condition.key)}`
    case 'authorQuota':
      return `${words(condition.author)} triggered it fewer than ${condition.limit} times in ${condition.windowMinutes} minutes`
    case 'ruleConversationWorking':
      return 'a conversation of this rule is still working'
  }
}

export const sentence = (text: string) => text && text[0]!.toUpperCase() + text.slice(1)

/** Starts with a capital, unless it starts with a name of the rule: that one stays as it is written. */
function conditionTitle(condition: RuleCondition) {
  let first = condition
  while (first.type === 'all' || first.type === 'any') {
    if (!first.conditions.length)
      break
    first = first.conditions[0]!
  }

  const own = ['not', 'conversationExists', 'ruleConversationWorking'].includes(first.type)
  return own ? sentence(conditionWords(condition)) : conditionWords(condition)
}

export function toolName(tool: string) {
  return sentence(tool.replace(/[_-]+/g, ' ').trim())
}

function actionStep(action: RuleAction, { agent, catalog }: Names): Omit<FlowStep, 'key' | 'depth'> {
  switch (action.type) {
    case 'startAgent':
      return {
        kind: 'agent',
        label: `${agent(action.agentId)} does`,
        title: `Start a conversation${action.ifBound === 'steer' ? ', or continue the one of its key' : ''}${action.unlessRuleWorking ? ', unless one of this rule is still working' : ''}`,
        detail: words(action.prompt),
        agentId: action.agentId,
      }
    case 'callTool':
      return {
        kind: 'tool',
        label: catalog?.tools.find(tool => tool.instanceId === action.instanceId && tool.tool === action.tool)?.instanceName ?? 'Plugin',
        title: toolName(action.tool),
      }
    case 'steerConversation':
      return {
        kind: 'conversation',
        label: 'In the conversation',
        title: 'Send a message',
        detail: words(action.message),
      }
    case 'cancelConversation':
      return { kind: 'conversation', label: 'In the conversation', title: 'Stop its work' }
    case 'answerQuestion':
      return {
        kind: 'conversation',
        label: 'In the conversation',
        title: 'Answer its question',
        detail: words(action.answer),
      }
    case 'storeValue':
      return {
        kind: 'value',
        label: 'Remember',
        title: action.name,
        detail: words(action.value),
      }
    case 'wait':
      return { kind: 'wait', label: 'Wait', title: action.seconds.type === 'literal' ? waitWords(Number(action.seconds.value)) : words(action.seconds) }
  }
}

export function waitWords(seconds: number) {
  const [size, unit] = seconds % 86400 === 0 ? [86400, 'day'] : seconds % 3600 === 0 ? [3600, 'hour'] : seconds % 60 === 0 ? [60, 'minute'] : [1, 'second']
  const count = seconds / Number(size)
  return `${count} ${unit}${count === 1 ? '' : 's'}`
}

function treeSteps(nodes: RuleNode[], names: Names, depth: number, branch?: FlowStep['branch']): FlowStep[] {
  return nodes.flatMap((node, index): FlowStep[] => {
    const start = index === 0 ? branch : nodes[index - 1]!.type === 'action' ? undefined : 'Afterwards'
    const own = { key: node.id, depth, ...(start ? { branch: start } : {}) }
    if (node.type === 'if') {
      return [
        {
          ...own,
          kind: 'condition',
          label: 'Only if',
          title: conditionTitle(node.condition),
          detail: node.otherwise.length ? undefined : 'Otherwise, nothing happens here',
        },
        ...treeSteps(node.then, names, depth + 1, 'Then'),
        ...treeSteps(node.otherwise, names, depth + 1, 'Otherwise'),
      ]
    }

    if (node.type === 'forEach') {
      return [
        {
          ...own,
          kind: 'each',
          label: 'For each',
          title: `${node.itemName} of ${words(node.items)}`,
        },
        ...treeSteps(node.body, names, depth + 1),
      ]
    }

    const step = actionStep(node.action, names)
    return [{ ...own, ...step, ...(node.label ? { title: node.label, detail: [step.title, step.detail].filter(Boolean).join(' · ') } : {}) }]
  })
}

const calls = ['startAgent', 'callTool', 'steerConversation', 'answerQuestion', 'cancelConversation', 'storeValue', 'wait']

/** The helpers this JavaScript may call. In doubt it names too many: a missing one would hide what the rule can do. */
function namedCalls(code: string) {
  // Only whole lines of comment go: "//" also appears inside addresses.
  const source = code.replace(/^\s*\/\*[\s\S]*?\*\//gm, '').replace(/^\s*\/\/.*$/gm, '')
  const direct = Array.from(source.matchAll(/\bcairn\s*(?:\?\.|\.)\s*(\w+)/g), match => match[1]!)
  if (direct.length === Array.from(source.matchAll(/\bcairn\b/g)).length)
    return new Set(direct)

  // An indexed access can choose any helper at runtime, even through an alias.
  const aliases = new Set(['cairn'])
  for (const [, name, target] of source.matchAll(/(?<![\p{ID_Continue}$])([\p{ID_Continue}$]+)\s*=\s*([\p{ID_Continue}$]+)/gu)) {
    if (aliases.has(target!))
      aliases.add(name!)
  }

  for (const [, name] of source.matchAll(/(?<![\p{ID_Continue}$])([\p{ID_Continue}$]+)\s*(?:\?\.\s*)?\[/gu)) {
    if (aliases.has(name!))
      return new Set(calls)
  }

  // The helpers also travel under another name: any word that names one counts.
  return new Set(calls.filter(call => new RegExp(`\\b${call}\\b`).test(source)))
}

/** What JavaScript may do, read from the calls it names. Its own conditions stay in the code. */
function handlerSteps(definition: HookRuleDefinition, names: Names): FlowStep[] {
  const named = namedCalls(definition.code ?? '')
  const agentId = definition.handler!.startAgentId ?? definition.executionAgentId
  const tools = named.has('callTool') ? definition.handler!.tools : []
  const also = [
    ['steerConversation', 'send a message to a conversation'],
    ['answerQuestion', 'answer a question'],
    ['cancelConversation', 'stop a conversation'],
    ['storeValue', 'remember a value'],
    ['wait', 'wait'],
  ].filter(([call]) => named.has(call!)).map(([, text]) => text)

  return [
    {
      key: 'code',
      kind: 'code',
      label: 'Then',
      title: 'Its JavaScript decides',
      detail: also.length ? `It may also ${also.length > 1 ? `${also.slice(0, -1).join(', ')} or ${also.at(-1)}` : also[0]}` : 'Read the code for its conditions',
      depth: 0,
    },
    ...(named.has('startAgent')
      ? [{
          key: 'agent',
          kind: 'agent' as const,
          label: `${names.agent(agentId)} may`,
          title: 'Start a conversation',
          agentId,
          depth: 0,
        }]
      : []),
    ...tools.map((tool, index) => ({ key: `tool-${index}`, ...toolStep(tool, names), depth: 0 })),
  ]
}

function toolStep(tool: { instanceId: string, tool: string }, names: Names) {
  const { kind, label, title } = actionStep({ type: 'callTool', input: {}, ...tool }, names)
  return { kind, label: `${label} may`, title }
}

export function flowSteps(definition: HookRuleDefinition, names: Names): FlowStep[] {
  return definition.handler ? handlerSteps(definition, names) : treeSteps(definition.steps, names, 0)
}
