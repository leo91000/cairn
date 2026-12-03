interface WorkspaceDraft {
  text: string | null
  plan: string | null
}

interface AccountDraftReturn {
  accountId: string
  installationId: string
  expiresAt: number
  entries: [string, WorkspaceDraft][]
}

const pendingDrafts = new Map<string, WorkspaceDraft>()
const returnPrefix = 'cairn-account-drafts:'
const lifetime = 7 * 24 * 60 * 60 * 1000
const maxReturns = 8
export const accountDraftReturnParam = 'cairn_account_drafts'
let activeReturn: { id: string, accountId: string, installationId: string } | undefined

export function readWorkspaceDraft(key: string): WorkspaceDraft & { accountFallback?: true } {
  const pending = pendingDrafts.get(key)
  const fallback = activeAccountDrafts()?.entries.find(([draftKey]) => draftKey === key)?.[1]
  if (fallback)
    return { ...(pending ?? fallback), accountFallback: true }
  if (pending)
    return pending
  try {
    return { text: sessionStorage.getItem(key), plan: sessionStorage.getItem(`${key}:plan`) }
  }
  catch { return { text: null, plan: null } }
}

function hasDraftContent(draft: WorkspaceDraft) {
  return !!draft.text || draft.plan === 'true'
}

export function saveWorkspaceDraft(key: string, text: string | null, plan: string | null, { previousKey, sent = false }: { previousKey?: string, sent?: boolean } = {}) {
  const draft = { text, plan }
  let saved = false
  try {
    if (text !== null)
      sessionStorage.setItem(key, text)
    if (plan !== null)
      sessionStorage.setItem(`${key}:plan`, plan)
    pendingDrafts.delete(key)
    saved = true
  }
  catch {
    // Keep edits available within this document even if both storage areas are unavailable.
    pendingDrafts.set(key, draft)
    // A failed write of a default value must not leave a stale value for reload.
    try {
      if (text === '')
        sessionStorage.removeItem(key)
      if (plan === 'false')
        sessionStorage.removeItem(`${key}:plan`)
    }
    catch {}
  }

  if (previousKey)
    pendingDrafts.delete(previousKey)

  const batch = activeAccountDrafts()
  const sameDraft = ([draftKey]: [string, WorkspaceDraft]) => draftKey === key || draftKey === previousKey
  let backedUp = false
  if (activeReturn && batch?.entries.some(sameDraft)) {
    try {
      const storageKey = `${returnPrefix}${activeReturn.id}`
      batch.entries = batch.entries.filter(entry => !sameDraft(entry))
      if (!saved && !sent && hasDraftContent(draft))
        batch.entries.push([key, draft])

      if (batch.entries.length) {
        localStorage.setItem(storageKey, JSON.stringify(batch))
      }
      else {
        localStorage.removeItem(storageKey)
        activeReturn = undefined
      }

      backedUp = true
    }
    catch {}
  }

  // A slug can resolve to its UUID after the composer has already accepted input.
  if (previousKey && (saved || backedUp)) {
    try {
      sessionStorage.removeItem(previousKey)
      sessionStorage.removeItem(`${previousKey}:plan`)
    }
    catch {}
  }
}

export function clearPendingWorkspaceDrafts() {
  pendingDrafts.clear()
  activeReturn = undefined
}

export function validAccountDraftReturn(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/.test(value)
}

function storedAccountDrafts(key: string): AccountDraftReturn | undefined {
  try {
    const batch = JSON.parse(localStorage.getItem(key) || 'null')
    if (typeof batch?.expiresAt !== 'number' || batch.expiresAt <= Date.now() || typeof batch.installationId !== 'string' || !Array.isArray(batch.entries))
      return

    const prefix = `cairn-chat-draft:${batch.installationId}:`
    const entries: unknown[] = batch.entries
    if (entries.every(entry => Array.isArray(entry) && typeof entry[0] === 'string' && entry[0].startsWith(prefix) && entry[1]))
      return batch
  }
  catch {}
}

function pruneAccountDrafts(keepId?: string) {
  const others: { key: string, expiresAt: number }[] = []
  for (let index = localStorage.length - 1; index >= 0; index--) {
    const key = localStorage.key(index)
    if (!key?.startsWith(returnPrefix) || key === `${returnPrefix}${keepId}`)
      continue
    const batch = storedAccountDrafts(key)
    if (batch)
      others.push({ key, expiresAt: batch.expiresAt })
    else
      localStorage.removeItem(key)
  }

  others.sort((a, b) => b.expiresAt - a.expiresAt)
  for (const { key } of others.slice(keepId ? maxReturns - 1 : maxReturns))
    localStorage.removeItem(key)
}

function activeAccountDrafts() {
  if (!activeReturn)
    return
  const batch = storedAccountDrafts(`${returnPrefix}${activeReturn.id}`)
  return batch?.accountId === activeReturn.accountId && batch.installationId === activeReturn.installationId ? batch : undefined
}

export function activeAccountDraftReturnId() {
  return activeReturn?.id
}

// Put only an opaque ID on the Account link. Local storage stays on the installation
// origin, and the ID keeps other tabs from loading drafts during ordinary navigation.
export function stashAccountDrafts(accountId: string, installationId: string) {
  const current = activeAccountDrafts()
  const reuse = current?.accountId === accountId && current.installationId === installationId
  const entries = new Map(reuse ? current.entries : [])
  for (const [key, draft] of pendingDrafts) {
    if (key.startsWith(`cairn-chat-draft:${installationId}:`) && hasDraftContent(draft))
      entries.set(key, draft)
  }

  if (!entries.size)
    return
  try {
    pruneAccountDrafts()
    const id = (reuse && activeReturn?.id) || crypto.randomUUID()
    localStorage.setItem(`${returnPrefix}${id}`, JSON.stringify({
      accountId,
      installationId,
      expiresAt: Date.now() + lifetime,
      entries: [...entries],
    }))
    activeReturn = { id, accountId, installationId }
    pruneAccountDrafts(id)
    return id
  }
  catch {}
}

export function restoreAccountDrafts(id: string | undefined, accountId: string, installationId: string) {
  try {
    const batch = id && storedAccountDrafts(`${returnPrefix}${id}`)
    if (batch && id && batch.accountId === accountId && batch.installationId === installationId) {
      activeReturn = { id, accountId, installationId }
      pruneAccountDrafts(id)
    }
    else {
      pruneAccountDrafts()
    }
  }
  catch {}
}
