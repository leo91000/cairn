import type { DraftGenerationChange } from './workspace-drafts'
import { captureWorkspaceDraftScope, isDeletedConversationPath, validAccountDraftReturn } from './workspace-drafts'

export interface LegacyDraft {
  path: string
  text: string
}

interface StoredLegacyDraft extends LegacyDraft {
  expiresAt: number
  preservedThrough?: Record<string, number>
}

let incomingDraft: LegacyDraft | undefined
let pendingHandoff: string | undefined
const canonicalHandoffKey = 'cairn-legacy-draft-handoff'
const handoffHistoryKey = 'cairnLegacyDraftHandoffId'
const handoffPrefix = 'cairn-legacy-draft-handoff:'
const handoffLifetime = 5 * 60 * 1000
const handoffStorages = ['sessionStorage', 'localStorage'] as const
const fragmentKey = 'cairn_legacy_draft'
export const legacyDraftHandoffParam = 'cairn_legacy_draft_handoff'

function chatPath(path: string) {
  return /^(?:\/installations\/[\w-]+)?\/chats(?:\/[^/?#]+)?\/?$/.test(path)
}

export function validLegacyDraft(draft: unknown): draft is LegacyDraft {
  if (!draft || typeof draft !== 'object')
    return false

  const { path, text } = draft as Partial<LegacyDraft>
  return typeof path === 'string' && chatPath(path) && typeof text === 'string' && !!text && text.length <= 1_000_000
}

export function legacyDraftHandoffId(url: URL) {
  const id = url.searchParams.get(legacyDraftHandoffParam)
  return chatPath(url.pathname) && validAccountDraftReturn(id) ? id : undefined
}

function pruneExpiredHandoffs() {
  for (const storage of handoffStorages) {
    try {
      const drafts = globalThis[storage]
      for (let index = drafts.length - 1; index >= 0; index--) {
        const key = drafts.key(index)
        if (!key?.startsWith(handoffPrefix))
          continue

        const saved = JSON.parse(drafts.getItem(key) || 'null')
        if (!saved || !(saved.expiresAt > Date.now()))
          drafts.removeItem(key)
      }
    }
    catch {}
  }
}

function saveOpaqueHandoff(saved: string) {
  const id = crypto.randomUUID()
  for (const storage of handoffStorages) {
    try {
      globalThis[storage].setItem(handoffPrefix + id, saved)
      return id
    }
    catch {}
  }
}

export function captureLegacyDraft() {
  const url = new URL(window.location.href)
  const fragment = new URLSearchParams(url.hash.slice(1))
  const transferred = url.hash.startsWith(`#${fragmentKey}=`)
  const text = url.searchParams.get('draft') ?? (transferred ? fragment.get(fragmentKey) : null)
  const historyId: unknown = window.history.state?.[handoffHistoryKey]
  const hasMarker = url.searchParams.has(legacyDraftHandoffParam)
  pendingHandoff = hasMarker || text !== null || !chatPath(url.pathname)
    ? legacyDraftHandoffId(url)
    : validAccountDraftReturn(historyId) ? historyId : undefined

  pruneExpiredHandoffs()
  incomingDraft = undefined
  const draft = { path: url.pathname, text }
  if (validLegacyDraft(draft)) {
    pendingHandoff = saveOpaqueHandoff(JSON.stringify({ ...draft, expiresAt: Date.now() + handoffLifetime }))
    if (!pendingHandoff)
      incomingDraft = draft
  }

  if (text !== null || transferred || hasMarker) {
    url.searchParams.delete('draft')
    url.searchParams.delete(legacyDraftHandoffParam)
    if (transferred)
      url.hash = fragment.get('hash') || ''
    const state = window.history.state
    window.history.replaceState(pendingHandoff || historyId !== undefined
      ? { ...state, [handoffHistoryKey]: pendingHandoff }
      : state, '', url.href)
  }
}

export function legacyDraftForNavigation(target: URL) {
  if (!chatPath(target.pathname))
    return

  if (incomingDraft?.path === window.location.pathname)
    return { ...incomingDraft, path: target.pathname }

  if (pendingHandoff) {
    for (const storage of handoffStorages) {
      try {
        const saved = JSON.parse(globalThis[storage].getItem(handoffPrefix + pendingHandoff) || 'null')
        if (saved?.expiresAt > Date.now() && saved.accountId === undefined
          && validLegacyDraft(saved) && saved.path === window.location.pathname) {
          return { path: target.pathname, text: saved.text }
        }
      }
      catch {}
    }
  }
}

export function forwardLegacyDraft(target: URL, accountId?: string) {
  const draft = legacyDraftForNavigation(target)
  if (!draft || target.origin !== window.location.origin)
    return

  if (!accountId && pendingHandoff && target.pathname === window.location.pathname) {
    target.searchParams.set(legacyDraftHandoffParam, pendingHandoff)
    return pendingHandoff
  }

  const saved = JSON.stringify({ ...draft, accountId, expiresAt: Date.now() + handoffLifetime })
  if (accountId) {
    try {
      // Canonical navigation within this origin needs no URL marker when
      // the draft can stay in this tab's session storage.
      sessionStorage.setItem(canonicalHandoffKey, saved)
      clearLegacyDraft()
      return
    }
    catch {}
  }

  // Sign-in uses a single-use ID so another tab or unrelated navigation to
  // this chat cannot consume the draft, even when session storage is full.
  const id = saveOpaqueHandoff(saved)
  if (id) {
    clearLegacyDraft()
    target.searchParams.set(legacyDraftHandoffParam, id)
    return id
  }
}

export function legacyDraftSignInReturnPath(destination: URL) {
  if (chatPath(destination.pathname))
    destination.searchParams.delete('draft')

  const handoff = forwardLegacyDraft(destination)
  if (destination.origin === window.location.origin && destination.pathname === window.location.pathname) {
    if (handoff) {
      // Browser Back from the provider can reload this same history entry.
      pendingHandoff = handoff
      try {
        window.history.replaceState({ ...window.history.state, [handoffHistoryKey]: handoff }, '')
      }
      catch {}
    }

    if (pendingHandoff && !destination.searchParams.has(legacyDraftHandoffParam))
      destination.searchParams.set(legacyDraftHandoffParam, pendingHandoff)
  }

  return `${destination.pathname}${destination.search}${destination.hash}`
}

export function acceptLegacyDraft(draft: LegacyDraft, installationId?: string, installationSlug?: string) {
  if (!incomingDraft && draft.path === window.location.pathname && !isDeletedConversationPath(draft.path, installationId, installationSlug))
    incomingDraft = draft
}

function consumePendingHandoff() {
  const id = pendingHandoff
  pendingHandoff = undefined
  try {
    const state = window.history.state
    if (state?.[handoffHistoryKey] !== undefined)
      window.history.replaceState({ ...state, [handoffHistoryKey]: undefined }, '')
  }
  catch {}

  return id
}

export function restoreLegacyDraft(accountId: string, installationId?: string, installationSlug?: string) {
  const id = consumePendingHandoff()

  const key = id ? handoffPrefix + id : canonicalHandoffKey
  const storages = id ? handoffStorages : ['sessionStorage'] as const
  for (const storage of storages) {
    try {
      const raw = globalThis[storage].getItem(key)
      if (raw === null)
        continue

      globalThis[storage].removeItem(key)
      const saved = JSON.parse(raw)
      const signedOutAt = Number(captureWorkspaceDraftScope(accountId, '').generation) || 0
      if (saved?.expiresAt > Date.now() && afterSignOut(saved, accountId, signedOutAt)
        && (!saved.accountId || saved.accountId === accountId) && validLegacyDraft(saved)
        && !isDeletedConversationPath(saved.path, installationId, installationSlug)) {
        acceptLegacyDraft(saved, installationId, installationSlug)
      }

      return
    }
    catch {}
  }
}

export function clearLegacyDraft() {
  incomingDraft = undefined
  const id = consumePendingHandoff()
  if (id) {
    for (const storage of handoffStorages) {
      try {
        globalThis[storage].removeItem(handoffPrefix + id)
      }
      catch {}
    }
  }
}

function afterSignOut(saved: StoredLegacyDraft, accountId: string, signedOutAt: number) {
  return saved.expiresAt - handoffLifetime > signedOutAt || saved.preservedThrough?.[accountId] === signedOutAt
}

export function forgetLegacyAccountDrafts(
  accountId?: string,
  { preserveIncoming = false, generationChanges = [] }: { preserveIncoming?: boolean, generationChanges?: DraftGenerationChange[] } = {},
) {
  if (!preserveIncoming)
    clearLegacyDraft()
  for (const storage of handoffStorages) {
    try {
      const drafts = globalThis[storage]
      for (let index = drafts.length - 1; index >= 0; index--) {
        const key = drafts.key(index)
        if (!key || (key !== canonicalHandoffKey && !key.startsWith(handoffPrefix)))
          continue

        let owner: unknown
        try {
          const saved = JSON.parse(drafts.getItem(key) || 'null')
          owner = saved?.accountId
          // A signed-out page can load while another tab is at its provider.
          // Keep anonymous, unexpired sign-in handoffs until consumed or signed out explicitly.
          if (preserveIncoming && key.startsWith(handoffPrefix) && owner === undefined
            && saved?.expiresAt > Date.now() && validLegacyDraft(saved)) {
            if (key === handoffPrefix + pendingHandoff && saved.path === window.location.pathname && generationChanges.length) {
              // Preserve the active link through automatic cleanup only if it
              // was valid before that cleanup. A later sign-out still revokes it.
              const handoff = saved as StoredLegacyDraft
              const preservedThrough = { ...handoff.preservedThrough }
              for (const { accountId, before, after } of generationChanges) {
                if (afterSignOut(handoff, accountId, before))
                  preservedThrough[accountId] = after
              }

              try {
                drafts.setItem(key, JSON.stringify({ ...handoff, preservedThrough }))
              }
              catch {}
            }

            continue
          }
        }
        catch {}

        if (accountId === undefined || !owner || owner === accountId)
          drafts.removeItem(key)
      }
    }
    catch {}
  }
}

export function takeLegacyDraft(path: string, installationId?: string, installationSlug?: string) {
  const draft = incomingDraft
  incomingDraft = undefined
  if (!draft || draft.path !== path || isDeletedConversationPath(draft.path, installationId, installationSlug))
    return undefined
  return draft.text
}
