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
  // Merged catalogs can retain a default that not all accounts offer.
  const offered = selected?.supportedReasoningEfforts.some(option => option.reasoningEffort === selected.defaultReasoningEffort)
  const reasoning = choice.reasoning || (!choice.model && inherited.reasoning) || (offered && selected?.defaultReasoningEffort) || ''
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

// Preserve scroll position across navigation to a candidate and back.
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

// If tab storage is unavailable, retain pending requests across in-app navigation.
const memoryReceipts = new Map<string, string>()

function comparisonReceipt(key: string) {
  function pending() {
    try {
      return sessionStorage.getItem(key) || memoryReceipts.get(key)
    }
    catch {
      return memoryReceipts.get(key)
    }
  }

  function begin() {
    const previous = pending()
    if (previous)
      return previous

    const requestId = crypto.randomUUID()
    try {
      sessionStorage.setItem(key, requestId)
    }
    catch {
      if (memoryReceipts.size >= 64)
        memoryReceipts.delete(memoryReceipts.keys().next().value!)
      memoryReceipts.set(key, requestId)
    }

    return requestId
  }

  function clear(requestId?: string) {
    if (requestId && pending() !== requestId)
      return
    memoryReceipts.delete(key)
    try {
      sessionStorage.removeItem(key)
    }
    catch {}
  }

  return { pending, begin, clear }
}

export function comparisonRetryReceipt(scope: string, candidateId: string) {
  return comparisonReceipt(`cairn-model-comparison-retry:${scope}:${candidateId}`)
}

// Keep only a digest and a UUID in session storage, never the task or commands.
export async function comparisonAttempt(input: object, scope: string) {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(JSON.stringify(input)))
  const receipt = comparisonReceipt(`cairn-model-comparison:${scope}:${Array.from(new Uint8Array(digest)).join('.')}`)
  const requestId = receipt.begin()
  return {
    requestId,
    confirmed() {
      receipt.clear(requestId)
    },
  }
}
