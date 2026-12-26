import type { HookRuleCatalog } from '../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleTrial } from '../../../packages/contracts/generated/typescript/HookRuleTrial'
import type { HookRuleTrialAction } from '../../../packages/contracts/generated/typescript/HookRuleTrialAction'
import type { IconName } from './icons'
import {
  Circle,
  CircleCheck,
  CirclePause,
  CircleX,
} from './icons'
import { sentence, toolName, waitWords } from './rule-flow'

interface Names {
  agent: (id: string) => string
  catalog: HookRuleCatalog | null
}

const words = (value: unknown) => typeof value === 'string' ? value : JSON.stringify(value)

function listed(input: unknown) {
  if (typeof input !== 'object' || !input)
    return words(input)
  return Object.entries(input).map(([name, value]) => `${name}: ${words(value)}`).join('\n')
}

/** What an action would do, and with which words once they are known. */
export function trialAction(action: HookRuleTrialAction, { agent, catalog }: Names): { title: string, detail?: string } {
  const input = action.input
  switch (action.kind) {
    case 'startAgent':
      return {
        title: `Start a conversation with ${agent(action.agentId ?? '')}${input.ifBound === 'steer' ? ', or continue the one of its key' : ''}`,
        detail: input.prompt,
      }
    case 'callTool': {
      const plugin = catalog?.tools.find(tool => tool.instanceId === action.instanceId && tool.tool === action.tool)?.instanceName
      return { title: `${toolName(action.tool ?? '')} with ${plugin ?? 'a plugin'}`, detail: listed(input) }
    }

    case 'steerConversation':
      return { title: 'Send a message to a conversation', detail: input.message }
    case 'cancelConversation':
      return { title: 'Stop the work of a conversation' }
    case 'answerQuestion':
      return { title: 'Answer the question of a conversation', detail: words(input.answer) }
    case 'storeValue':
      return { title: 'Remember a value', detail: words(input) }
    case 'wait':
      return { title: `Wait ${waitWords(Number(input))}` }
  }

  return { title: sentence(action.kind) }
}

const telling = ['title', 'subject', 'text', 'content', 'body', 'message', 'name', 'branch', 'tag', 'label', 'snippet', 'emoji']

/** The words that tell an event from another one of its hook. */
export function eventWords(payload: unknown): string {
  if (typeof payload !== 'object' || !payload)
    return ''

  const fields = payload as Record<string, unknown>
  const text = telling.map(name => fields[name]).find(value => typeof value === 'string' && value.trim())
    ?? Object.values(fields).find(value => typeof value === 'string' && value.trim())
  return typeof text === 'string' ? text.trim().replace(/\s+/g, ' ').slice(0, 200) : ''
}

// The installation stops a trial there, though the rule would go on.
const MOST_ACTIONS = 50
const cut = (trial: HookRuleTrial) => trial.actions.length >= MOST_ACTIONS

/** What an event would lead to after the actions told, once open. */
export function trialRest(trial: HookRuleTrial): string {
  if (!trial.continues)
    return ''
  if (trial.outcome === 'unknown')
    return 'The rule first looks up a conversation, or a result that nothing gives before it runs.'
  return cut(trial) ? `Only its first ${MOST_ACTIONS} actions are shown.` : 'What follows depends on the real result.'
}

export function trialOutcome(trial: HookRuleTrial, names: Names): { icon: IconName, tone: string, text: string } {
  switch (trial.outcome) {
    case 'failed':
      return { icon: CircleX, tone: 'text-danger', text: 'It would fail' }
    case 'overlap':
      return { icon: CirclePause, tone: 'text-muted', text: 'It would skip it: a conversation of this rule is still working' }
    case 'acts':
      return { icon: CircleCheck, tone: 'text-success', text: `${trial.actions.map(action => trialAction(action, names).title).join(', then ')}${trial.continues && !cut(trial) ? ', then it depends on the result' : ''}` }
    case 'unknown':
      return { icon: Circle, tone: 'text-muted', text: 'It depends on something not known here' }
    default:
      return { icon: Circle, tone: 'text-muted', text: 'It would do nothing' }
  }
}
