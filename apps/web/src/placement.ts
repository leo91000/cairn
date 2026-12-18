import type { ConversationPlacement as Placement } from '../../../packages/contracts/generated/typescript/ConversationPlacement'
import { getConversationPlacement } from '../../../packages/contracts/generated/getConversationPlacement'
import { api } from './api'

export type { ConversationPlacement as Placement } from '../../../packages/contracts/generated/typescript/ConversationPlacement'

// Desktop and phone chips share only the request in flight, never a stale result.
const pending = new Map<string, Promise<Placement>>()
export function loadPlacement(chatId: string) {
  let request = pending.get(chatId)
  if (!request) {
    request = getConversationPlacement(api, { chatId })
    pending.set(chatId, request)
    request.finally(() => pending.delete(chatId)).catch(() => {})
  }

  return request
}
