interface WorkspaceDraft {
  text: string | null
  plan: string | null
  updatedAt?: number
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
const draftPrefix = 'cairn-chat-draft:'
const returnPrefix = 'cairn-account-drafts:'
const lifetime = 7 * 24 * 60 * 60 * 1000
export const accountDraftReturnParam = 'cairn_account_drafts'
let activeReturn: (DraftScope & { id: string }) | undefined
let lastEditAt = 0

export function workspaceDraftKey(installationId: string, chatId: string | undefined, agentId: string, projectId: string) {
  const scope = installationId ? `${installationId}:` : ''
  return `${draftPrefix}${scope}${chatId || `new:${agentId}:${projectId}`}`
}

function readWorkspaceDraftRecord(key: string): WorkspaceDraft & { accountFallback?: true } {
  const saved = pendingDrafts.get(key)?.draft ?? readSessionDraft(key)
  const fallback = activeAccountDrafts()?.entries.find(([draftKey]) => draftKey === key)?.[1]
  if (fallback && (!saved.updatedAt || (fallback.updatedAt ?? 0) > saved.updatedAt))
    return { ...fallback, accountFallback: true }
  return saved
}

export function readWorkspaceDraft(key: string) {
  const { text, plan, accountFallback } = readWorkspaceDraftRecord(key)
  return accountFallback ? { text, plan, accountFallback } : { text, plan }
}

function draftTimestampKey(key: string) {
  // Keep freshness metadata outside the legacy draft-transfer key prefix.
  return `cairn-chat-draft-meta:${key.slice(draftPrefix.length)}`
}

function readSessionDraft(key: string): WorkspaceDraft {
  try {
    return {
      text: sessionStorage.getItem(key),
      plan: sessionStorage.getItem(`${key}:plan`),
      updatedAt: Number(sessionStorage.getItem(draftTimestampKey(key))) || undefined,
    }
  }
  catch { return { text: null, plan: null } }
}

function writeSessionDraft(key: string, { text, plan, updatedAt }: WorkspaceDraft) {
  const fields = [
    [key, text],
    [`${key}:plan`, plan],
    [draftTimestampKey(key), updatedAt === undefined ? null : String(updatedAt)],
  ] as const
  for (const [field, value] of fields) {
    if (value === null)
      sessionStorage.removeItem(field)
    else
      sessionStorage.setItem(field, value)
  }
}

export function restoreWorkspaceDraft(key: string) {
  const draft = readWorkspaceDraftRecord(key)
  if (draft.accountFallback) {
    // Other tabs can still need the same opaque backup after this session copy succeeds.
    try {
      writeSessionDraft(key, draft)
    }
    catch {}
  }

  return draft
}

function hasDraftContent(draft: WorkspaceDraft) {
  return !!draft.text || draft.plan === 'true'
}

export function migrateWorkspaceDraft(previousKey: string, key: string, scope: DraftScope, draftEdited = false) {
  if (previousKey === key)
    return

  const previous = readWorkspaceDraftRecord(previousKey)
  const destination = readWorkspaceDraftRecord(key)
  const newer = (previous.updatedAt ?? 0) > (destination.updatedAt ?? 0)
  if (draftEdited || newer || (hasDraftContent(previous) && !hasDraftContent(destination) && !destination.updatedAt))
    return saveWorkspaceDraft(key, previous.text, previous.plan, { scope, previousKey })
}

export function saveWorkspaceDraft(
  key: string,
  text: string | null,
  plan: string | null,
  { scope, previousKey, sent = false }: { scope?: DraftScope, previousKey?: string, sent?: boolean } = {},
) {
  // A reload can follow a clock change, so the existing copy bounds the next edit.
  const savedAt = readWorkspaceDraftRecord(key).updatedAt ?? 0
  const previousAt = previousKey ? readWorkspaceDraftRecord(previousKey).updatedAt ?? 0 : 0
  lastEditAt = Math.max(Date.now(), lastEditAt + 1, savedAt + 1, previousAt + 1)
  const draft = { text, plan, updatedAt: lastEditAt }
  let saved = false
  let quotaExceeded = false
  try {
    writeSessionDraft(key, draft)
    pendingDrafts.delete(key)
    saved = true
  }
  catch (error) {
    quotaExceeded = error instanceof DOMException && error.name === 'QuotaExceededError'
    // Keep edits available within this document even if both storage areas are unavailable.
    pendingDrafts.set(key, { draft, sent })
    // A failed write of a default value must not leave a stale value for reload.
    try {
      if (!text)
        sessionStorage.removeItem(key)
      if (plan !== 'true')
        sessionStorage.removeItem(`${key}:plan`)
    }
    catch {}
  }

  const keepDraft = !sent && hasDraftContent(draft)
  if (!keepDraft)
    forgetDraftBackups(new Set([key]))
  const backupScope = scope ?? activeReturn
  const batch = activeAccountDrafts(backupScope)
  const needsBackup = quotaExceeded && keepDraft
  const hadBackup = batch?.entries.some(([draftKey]) => draftKey === key || draftKey === previousKey)
  let backedUp = false
  if (backupScope && (hadBackup || needsBackup)) {
    try {
      const entries = new Map(batch?.entries)
      entries.delete(key)
      if (previousKey)
        entries.delete(previousKey)
      if (keepDraft)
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
  if (previousKey && (saved || backedUp))
    forgetSessionDraft(previousKey)

  return activeReturn?.id
}

function forgetSessionDraft(key: string) {
  pendingDrafts.delete(key)
  try {
    sessionStorage.removeItem(key)
    sessionStorage.removeItem(`${key}:plan`)
    sessionStorage.removeItem(draftTimestampKey(key))
  }
  catch {}
}

function forgetDraftBackups(draftKeys: ReadonlySet<string>) {
  try {
    const storageKeys = Array.from({ length: localStorage.length }, (_, index) => localStorage.key(index))
    for (const key of storageKeys) {
      if (!key?.startsWith(returnPrefix))
        continue
      const batch = readAccountDraftBatch(key)
      if (!Array.isArray(batch?.entries))
        continue
      const entries = batch.entries.filter(entry => !Array.isArray(entry) || !draftKeys.has(entry[0]))
      if (entries.length === batch.entries.length)
        continue

      if (entries.length) {
        localStorage.setItem(key, JSON.stringify({ ...batch, entries }))
      }
      else {
        localStorage.removeItem(key)
        if (key === `${returnPrefix}${activeReturn?.id}`)
          activeReturn = undefined
      }
    }
  }
  catch {}
}

export function forgetConversationDrafts(installationId: string, chatId: string, slug?: string | null) {
  const keys = new Set([chatId, slug || chatId].map(id => workspaceDraftKey(installationId, id, '', '')))
  for (const key of keys)
    forgetSessionDraft(key)
  forgetDraftBackups(keys)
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

  const prefix = `${draftPrefix}${batch.installationId}:`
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
    if (!sent && key.startsWith(`${draftPrefix}${installationId}:`) && hasDraftContent(draft))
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
