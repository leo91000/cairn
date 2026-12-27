import type { Deliverable } from '../../../packages/contracts/artifacts'
import { shallowRef } from 'vue'

/**
 * The conversation link this page shows, on the public page only. Its files are read
 * through that link, without an account, and are the only ones a message can open.
 */
export const sharedSource = shallowRef<{ url: string, files: Deliverable[] }>()

/** Stands for the conversation of every shared file: its own identifier is not published. */
export const SHARED_CHAT = 'shared'

export function sharedFileUrl(source: { url: string }, id: string, action?: 'preview' | 'download') {
  return `${source.url}/artifacts/${encodeURIComponent(id)}${action ? `?${action}=1` : ''}`
}

/**
 * The file a message names, by its private address or through a conversation link; both end
 * with its version. A private address, or one of this link, names a file even when the link
 * does not publish it: the page then says so.
 */
export function sharedFile(source: { url: string, files: Deliverable[] }, link: string): string | undefined {
  try {
    const url = new URL(link, window.location.href)
    const [, scope, id] = /\/(chats|runs|conversations)\/[\w-]+\/artifacts\/([\w-]+)$/.exec(url.pathname) ?? []
    const { hostname } = window.location
    const here = url.hostname === hostname || url.hostname.endsWith(`.${hostname}`)
    const own = url.href.startsWith(`${source.url}/artifacts/`)
    return own || source.files.some(item => item.id === id) || (here && scope !== 'conversations') ? id : undefined
  }
  catch {
    return undefined
  }
}
