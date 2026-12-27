import type { Deliverable } from '../../../packages/contracts/artifacts'
import type { SharedConversation } from '../../../packages/contracts/generated/typescript/SharedConversation'
import type { SharedFile } from '../../../packages/contracts/generated/typescript/SharedFile'
import type { SharedMessage } from '../../../packages/contracts/generated/typescript/SharedMessage'
import { SHARED_CHAT } from './shared-source'

/** Why a conversation link shows no conversation. */
export type SharedFailure = 'gone' | 'offline' | 'busy' | 'failed'

export class SharedReadError extends Error {
  constructor(readonly reason: SharedFailure) { super(reason) }
}

function failure(status: number): SharedFailure {
  if (status === 404)
    return 'gone'
  // The installation is away, stopped answering or left midway.
  if ([502, 503, 504].includes(status))
    return 'offline'
  return status === 429 ? 'busy' : 'failed'
}

async function read<T>(url: string, parameters: Record<string, string>, signal?: AbortSignal): Promise<T | undefined> {
  const response = await fetch(`${url}?${new URLSearchParams({ data: '1', ...parameters })}`, { signal, credentials: 'omit' })
  if (!response.ok)
    throw new SharedReadError(failure(response.status))
  // An installation from before this page answers with its own document.
  if (!response.headers.get('content-type')?.startsWith('application/json'))
    return undefined
  return await response.json() as T
}

/** The latest page, or the one before a cursor; nothing from an installation without this page's data. */
export function readSharedConversation(url: string, before?: number | null, signal?: AbortSignal) {
  return read<SharedConversation>(url, before == null ? {} : { before: String(before) }, signal)
}

/** A message with its next section appended. */
export async function continueSharedMessage(url: string, message: SharedMessage): Promise<SharedMessage> {
  const next = await read<SharedMessage>(url, { message: message.id, offset: String(message.nextOffset) })
  if (!next)
    throw new SharedReadError('failed')
  return { ...message, text: message.text + next.text, nextOffset: next.nextOffset }
}

/** A published file as Cairn's viewers know one. Its own address is the conversation link's. */
export function sharedDeliverable({ file, answer, ...item }: SharedFile): Deliverable {
  return {
    ...item,
    chatId: SHARED_CHAT,
    messageId: String(answer),
    key: String(file),
    group: '',
    url: '',
  }
}
