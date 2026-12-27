import type { Provider } from '../../../packages/contracts/accounts'
import type { ChatFallback } from '../../../packages/contracts/generated/typescript/ChatFallback'
import type { CodingAgentModel } from '../../../packages/contracts/models'
import { providers } from '../../../packages/contracts/accounts'
import { STANDARD_SPEED } from '../../../packages/contracts/models'
import { findCatalogModel } from './model-selection'

/** The model a conversation runs on, or would with its next message. */
export interface ChosenModel {
  provider: Provider
  model: string
}

/**
 * What a conversation says while it runs on its agent's fallback: the model at work, why it left
 * the first one, and the name to go back to. One coding agent on both sides is told by its models.
 */
export function chatFallbackNotice(fallback: ChatFallback, current: ChosenModel, models: CodingAgentModel[] = []) {
  const same = fallback.provider === current.provider
  const label = providers[fallback.provider].label
  const modelName = (value: string) => findCatalogModel(models, fallback.provider, value)?.displayName || value
  const first = same ? modelName(fallback.model) : label
  const reasons = {
    usage: `${first} reached its usage limit.`,
    account: `No ${label} account was signed in and active.`,
    model: `No ${label} account offered ${fallback.model ? modelName(fallback.model) : 'its model'}.`,
  }
  return {
    title: `Continuing on ${same ? modelName(current.model) : providers[current.provider].label}`,
    reason: reasons[fallback.reason],
    first,
  }
}

/** Whether the next message already goes back to the first model. */
export function returnsToFirstModel(fallback: ChatFallback, current: ChosenModel, chosen: ChosenModel) {
  if (chosen.provider !== fallback.provider)
    return false
  return fallback.provider === current.provider
    ? chosen.model === fallback.model
    : !chosen.model || chosen.model === fallback.model
}

/**
 * Whether choices made before the move were for the model the conversation left: they go with it,
 * as for a queued message. A choice of another model or coding agent stays.
 */
export function leftWithFirstModel(fallback: ChatFallback, chosen: ChosenModel) {
  return chosen.provider === fallback.provider && (!chosen.model || chosen.model === fallback.model)
}

/** The last move seen in the open conversation. */
export interface SeenMove {
  chat: string
  at?: number
}

/**
 * What is seen after `current`, and whether it is a new move. The notice of a move leaves while a
 * queued message runs on another model, and comes back after it: that is still the same move.
 */
export function followMove(seen: SeenMove | null, current: SeenMove): { seen: SeenMove, moved: boolean } {
  if (seen?.chat !== current.chat)
    return { seen: current, moved: false }
  const moved = !!current.at && current.at !== seen.at
  return { seen: moved ? current : seen, moved }
}

/** The choices that send the next message to the first model, as it ran. */
export function firstModelSelection(fallback: ChatFallback) {
  return {
    provider: fallback.provider,
    model: fallback.model,
    reasoning: fallback.reasoning,
    // Left empty, the speed would be inherited from the fallback or the agent.
    speed: fallback.provider === 'codex' ? fallback.speed || STANDARD_SPEED : '',
  }
}
