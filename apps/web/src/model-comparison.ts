import type { Provider } from '../../../packages/contracts/accounts'
import type { Agent } from '../../../packages/contracts/contracts'
import type { ComparisonCandidate } from '../../../packages/contracts/generated/typescript/ComparisonCandidate'
import type { ComparisonResult } from '../../../packages/contracts/generated/typescript/ComparisonResult'
import type { CodingAgentModel } from '../../../packages/contracts/models'
import { providers } from '../../../packages/contracts/accounts'
import { findCatalogModel } from './model-selection'
import { resumeSelectionSpeed } from './speeds'

export interface ComparisonChoice {
  provider: Provider
  model: string
  reasoning: string
  speed: string
}

export function inheritedChoice(agent: Pick<Agent, 'provider' | 'model' | 'reasoning' | 'speed' | 'codingAgentDefaults'>, provider: Provider) {
  const defaults = agent.codingAgentDefaults?.[provider]
  const profile = agent.provider === provider ? agent : undefined
  return {
    model: profile?.model || defaults?.model || '',
    reasoning: profile?.reasoning || defaults?.reasoning || '',
    speed: profile?.speed || defaults?.speed || '',
  }
}

// The ordinary composer can follow a default. A comparison pins what the picker shows.
export function pinChoice(choice: ComparisonChoice, inherited: Omit<ComparisonChoice, 'provider'>, models: CodingAgentModel[]): ComparisonCandidate {
  const { provider } = choice
  const model = choice.model || inherited.model || models.find(item => item.isDefault && !item.hidden)?.model || ''
  const selected = findCatalogModel(models, provider, model)
  const reasoning = choice.reasoning || (!choice.model && inherited.reasoning) || selected?.defaultReasoningEffort || ''
  const speed = resumeSelectionSpeed(provider, selected, choice.speed, inherited.speed)
  return {
    provider,
    model,
    reasoning,
    speed,
  }
}

export function choiceLabel(candidate: ComparisonCandidate) {
  return [providers[candidate.provider as Provider]?.label ?? candidate.provider, candidate.model, candidate.reasoning, candidate.speed].filter(Boolean).join(' · ')
}

export function testPlan(commands: string) {
  const tests = commands.split('\n').map(line => line.trim()).filter(Boolean)
  const error = tests.length > 8
    ? 'Enter up to eight commands.'
    : tests.some(test => Array.from(test).length > 500) ? 'Each command can have up to 500 characters.' : ''
  return { tests, error }
}

// Preserve pending retries and scroll position across navigation to a candidate and back.
export const comparisonRetryReceipts = new Map<string, string>()
export const comparisonPositions = new Map<string, number>()

export const comparisonStates: Record<string, string> = {
  queued: 'Queued',
  running: 'Working',
  waiting: 'Waiting',
  question: 'Needs an answer',
  failed: 'Execution failed',
  stopped: 'Stopped',
  paused: 'Paused',
  deleted: 'Deleted',
  missing: 'No report',
  invalid: 'Invalid report',
  complete: 'Complete',
  blocked: 'Blocked',
}

export function inProgress(candidate: ComparisonResult) {
  return ['queued', 'running', 'waiting', 'question'].includes(candidate.state)
}

// A missing report is not evidence that the workspace was unchanged.
export function fileChanges(candidates: Pick<ComparisonResult, 'added' | 'removed' | 'files'>[]) {
  const [a, b] = candidates
  if (!a || !b || candidates.some(item => item.added == null || item.removed == null))
    return
  const left = new Set(a.files)
  const right = new Set(b.files)
  return [
    { label: 'Both', files: [...left].filter(file => right.has(file)) },
    { label: 'A only', files: [...left].filter(file => !right.has(file)) },
    { label: 'B only', files: [...right].filter(file => !left.has(file)) },
  ]
}

// A lost acknowledgement must survive reopening the dialog or reloading this tab.
// Keep only a digest and a UUID in session storage, never the task or commands.
export async function comparisonAttempt(input: object, scope: string) {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(JSON.stringify(input)))
  const key = `cairn-model-comparison:${scope}:${Array.from(new Uint8Array(digest)).join('.')}`
  let requestId: string = crypto.randomUUID()
  try {
    requestId = sessionStorage.getItem(key) || requestId
    sessionStorage.setItem(key, requestId)
  }
  catch { /* The dialog still reuses the same request while it is open. */ }

  return {
    requestId,
    confirmed() {
      try {
        sessionStorage.removeItem(key)
      }
      catch {}
    },
  }
}
