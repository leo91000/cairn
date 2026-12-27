import type { Deliverable } from '../../../packages/contracts/artifacts'
import { shallowRef } from 'vue'

/**
 * The conversation link this page shows, on the public page only. Its files are read
 * through that link, without an account, and are the only ones a message can open.
 */
export const sharedSource = shallowRef<{ url: string, files: Deliverable[] }>()

export function sharedFileUrl(source: { url: string }, id: string, action?: 'preview' | 'download') {
  return `${source.url}/artifacts/${encodeURIComponent(id)}${action ? `?${action}=1` : ''}`
}

/** A message names a file by its private address or through a conversation link; both end with its version. */
export function sharedFile(files: Deliverable[], link: string) {
  try {
    const url = new URL(link, window.location.href)
    const id = /\/(?:chats|runs|conversations)\/[\w-]+\/artifacts\/([\w-]+)$/.exec(url.pathname)?.[1]
    return id ? files.find(item => item.id === id) : undefined
  }
  catch {
    return undefined
  }
}
