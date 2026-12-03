interface WorkspaceDraft {
  text: string | null
  plan: string | null
}

const pendingDrafts = new Map<string, WorkspaceDraft>()
const returnPrefix = 'cairn-account-drafts:'
const lifetime = 5 * 60 * 1000
export const accountDraftReturnParam = 'cairn_account_drafts'

export function readWorkspaceDraft(key: string): WorkspaceDraft {
  const pending = pendingDrafts.get(key)
  if (pending)
    return pending
  try {
    return { text: sessionStorage.getItem(key), plan: sessionStorage.getItem(`${key}:plan`) }
  }
  catch { return { text: null, plan: null } }
}

export function saveWorkspaceDraft(key: string, text: string | null, plan: string | null) {
  try {
    if (text !== null)
      sessionStorage.setItem(key, text)
    if (plan !== null)
      sessionStorage.setItem(`${key}:plan`, plan)
    pendingDrafts.delete(key)
  }
  catch {
    // Keep edits available within this document even if both storage areas are unavailable.
    pendingDrafts.set(key, { text, plan })
  }
}

export function clearPendingWorkspaceDrafts() {
  pendingDrafts.clear()
}

export function validAccountDraftReturn(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/.test(value)
}

function removeExpiredReturns() {
  for (let index = localStorage.length - 1; index >= 0; index--) {
    const key = localStorage.key(index)
    if (!key?.startsWith(returnPrefix))
      continue
    try {
      const entry = JSON.parse(localStorage.getItem(key) || 'null')
      if (typeof entry?.expiresAt === 'number' && entry.expiresAt > Date.now())
        continue
    }
    catch {}

    localStorage.removeItem(key)
  }
}

// Put only an opaque ID on the Account link. Local storage stays on the installation
// origin, and the ID keeps other tabs from loading drafts during ordinary navigation.
export function stashAccountDrafts(accountId: string, installationId: string) {
  const entries = [...pendingDrafts].filter(([key]) => key.startsWith(`cairn-chat-draft:${installationId}:`))
  if (!entries.length)
    return

  try {
    removeExpiredReturns()
    const id = crypto.randomUUID()
    localStorage.setItem(`${returnPrefix}${id}`, JSON.stringify({
      accountId,
      installationId,
      expiresAt: Date.now() + lifetime,
      entries,
    }))
    return id
  }
  catch {}
}

export function restoreAccountDrafts(id: string | undefined, accountId: string, installationId: string) {
  try {
    removeExpiredReturns()
    if (!id)
      return

    const key = `${returnPrefix}${id}`
    const entry = JSON.parse(localStorage.getItem(key) || 'null')
    if (entry?.accountId !== accountId || entry.installationId !== installationId)
      return

    localStorage.removeItem(key)
    for (const [draftKey, draft] of entry.entries) {
      if (draftKey.startsWith(`cairn-chat-draft:${installationId}:`))
        saveWorkspaceDraft(draftKey, draft.text, draft.plan)
    }
  }
  catch {}
}
