interface WorkspaceDraft {
  text: string | null
  plan: string | null
}

interface DraftScope {
  accountId: string
  installationId: string
}

interface AccountDraftReturn extends DraftScope {
  expiresAt: number
  entries: [string, WorkspaceDraft][]
}

const pendingDrafts = new Map<string, { draft: WorkspaceDraft, sent: boolean }>()
const returnPrefix = 'cairn-account-drafts:'
const lifetime = 7 * 24 * 60 * 60 * 1000
export const accountDraftReturnParam = 'cairn_account_drafts'
let activeReturn: (DraftScope & { id: string }) | undefined

export function workspaceDraftKey(installationId: string, chatId: string | undefined, agentId: string, projectId: string) {
  const scope = installationId ? `${installationId}:` : ''
  return `cairn-chat-draft:${scope}${chatId || `new:${agentId}:${projectId}`}`
}

export function readWorkspaceDraft(key: string): WorkspaceDraft & { accountFallback?: true } {
  const pending = pendingDrafts.get(key)?.draft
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

export function migrateWorkspaceDraft(previousKey: string, key: string, scope: DraftScope) {
  if (previousKey === key || hasDraftContent(readWorkspaceDraft(key)))
    return

  const { text, plan } = readWorkspaceDraft(previousKey)
  if (hasDraftContent({ text, plan }))
    return saveWorkspaceDraft(key, text, plan, { scope, previousKey })
}

export function saveWorkspaceDraft(
  key: string,
  text: string | null,
  plan: string | null,
  { scope, previousKey, sent = false }: { scope?: DraftScope, previousKey?: string, sent?: boolean } = {},
) {
  const draft = { text, plan }
  let saved = false
  let quotaExceeded = false
  try {
    if (text !== null)
      sessionStorage.setItem(key, text)
    if (plan !== null)
      sessionStorage.setItem(`${key}:plan`, plan)
    pendingDrafts.delete(key)
    saved = true
  }
  catch (error) {
    quotaExceeded = error instanceof DOMException && error.name === 'QuotaExceededError'
    // Keep edits available within this document even if both storage areas are unavailable.
    pendingDrafts.set(key, { draft, sent })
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

  const backupScope = scope ?? activeReturn
  const batch = activeAccountDrafts(backupScope)
  const keepBackup = !saved && !sent && hasDraftContent(draft)
  let backedUp = false
  const hadBackup = batch?.entries.some(([draftKey]) => draftKey === key || draftKey === previousKey)
  if (backupScope && (hadBackup || (quotaExceeded && keepBackup))) {
    try {
      const entries = new Map(batch?.entries)
      entries.delete(key)
      if (previousKey)
        entries.delete(previousKey)
      if (keepBackup)
        entries.set(key, draft)

      if (entries.size) {
        persistAccountDrafts(backupScope, entries, batch ? activeReturn?.id : undefined)
      }
      else if (activeReturn) {
        localStorage.removeItem(`${returnPrefix}${activeReturn.id}`)
        activeReturn = undefined
      }

      backedUp = true
    }
    catch {}
  }

  // Keep the previous draft until the resolved key has a durable copy.
  if (previousKey && (saved || backedUp)) {
    try {
      sessionStorage.removeItem(previousKey)
      sessionStorage.removeItem(`${previousKey}:plan`)
    }
    catch {}
  }

  return activeReturn?.id
}

export function clearPendingWorkspaceDrafts() {
  pendingDrafts.clear()
  activeReturn = undefined
}

export function validAccountDraftReturn(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/.test(value)
}

function readAccountDraftBatch(key: string): Partial<AccountDraftReturn> | undefined {
  try {
    return JSON.parse(localStorage.getItem(key) || 'null') ?? undefined
  }
  catch {}
}

function storedAccountDrafts(key: string): AccountDraftReturn | undefined {
  const batch = readAccountDraftBatch(key)
  if (typeof batch?.expiresAt !== 'number' || batch.expiresAt <= Date.now() || typeof batch.accountId !== 'string' || typeof batch.installationId !== 'string' || !Array.isArray(batch.entries))
    return

  const prefix = `cairn-chat-draft:${batch.installationId}:`
  const entries: unknown[] = batch.entries
  if (entries.every(entry => Array.isArray(entry) && typeof entry[0] === 'string' && entry[0].startsWith(prefix) && entry[1])) {
    return {
      accountId: batch.accountId,
      installationId: batch.installationId,
      expiresAt: batch.expiresAt,
      entries: batch.entries,
    }
  }
}

function pruneAccountDrafts(keepKey?: string) {
  const now = Date.now()
  const others: { key: string, expiresAt: number }[] = []
  let removedExpired = false
  for (let index = localStorage.length - 1; index >= 0; index--) {
    const key = localStorage.key(index)
    if (!key?.startsWith(returnPrefix) || key === keepKey)
      continue
    const expiresAt = readAccountDraftBatch(key)?.expiresAt
    if (typeof expiresAt !== 'number')
      continue
    if (expiresAt <= now) {
      localStorage.removeItem(key)
      removedExpired = true
    }
    else {
      others.push({ key, expiresAt })
    }
  }

  return { others, removedExpired }
}

function writeAccountDrafts(key: string, batch: AccountDraftReturn) {
  const value = JSON.stringify(batch)
  let others: ReturnType<typeof pruneAccountDrafts>['others'] | undefined
  while (true) {
    try {
      localStorage.setItem(key, value)
      return
    }
    catch (error) {
      if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError')
        throw error

      if (!others) {
        const remaining = pruneAccountDrafts(key)
        others = remaining.others.sort((a, b) => b.expiresAt - a.expiresAt)
        if (remaining.removedExpired)
          continue
      }

      const oldest = others.pop()
      if (!oldest)
        throw error
      localStorage.removeItem(oldest.key)
    }
  }
}

function activeAccountDrafts(scope: DraftScope | undefined = activeReturn) {
  if (!activeReturn)
    return
  const batch = storedAccountDrafts(`${returnPrefix}${activeReturn.id}`)
  return batch && batch.accountId === scope?.accountId && batch.installationId === scope.installationId ? batch : undefined
}

export function activeAccountDraftReturnId() {
  return activeReturn?.id
}

function persistAccountDrafts(scope: DraftScope, entries: Map<string, WorkspaceDraft>, reuseId?: string) {
  const id = reuseId ?? crypto.randomUUID()
  const key = `${returnPrefix}${id}`
  if (!reuseId)
    pruneAccountDrafts(key)

  const { accountId, installationId } = scope
  writeAccountDrafts(key, {
    accountId,
    installationId,
    expiresAt: Date.now() + lifetime,
    entries: [...entries],
  })
  activeReturn = { id, accountId, installationId }
  return id
}

// The opaque ID keeps backups on the installation origin and separate between tabs.
export function stashAccountDrafts(accountId: string, installationId: string) {
  const scope = { accountId, installationId }
  const current = activeAccountDrafts(scope)
  const entries = new Map(current?.entries)
  for (const [key, { draft, sent }] of pendingDrafts) {
    if (!sent && key.startsWith(`cairn-chat-draft:${installationId}:`) && hasDraftContent(draft))
      entries.set(key, draft)
  }

  if (!entries.size)
    return
  try {
    return persistAccountDrafts(scope, entries, current ? activeReturn?.id : undefined)
  }
  catch {}
}

export function restoreAccountDrafts(id: string | undefined, accountId: string, installationId: string) {
  try {
    const batch = id && storedAccountDrafts(`${returnPrefix}${id}`)
    if (batch && id && batch.accountId === accountId && batch.installationId === installationId)
      activeReturn = { id, accountId, installationId }
    pruneAccountDrafts()
  }
  catch {}
}
