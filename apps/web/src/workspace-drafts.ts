interface WorkspaceDraft {
  text: string | null
  plan: string | null
  updatedAt?: number
  sent?: boolean
}

interface DraftScope {
  accountId: string
  installationId: string
  generation?: string
}

interface DraftBatch {
  expiresAt: number
  entries: [string, WorkspaceDraft][]
}

interface WorkingDrafts {
  scope: DraftScope
  id: string
  owned: boolean
}

interface DeletedConversation {
  installationId: string
  ids: string[]
}

type DraftCleanup = { deleted: DeletedConversation } | { accountId: string }

const cleanupListeners = new Set<(matches: (key: string) => boolean) => void>()
const pendingDrafts = new Map<string, WorkspaceDraft>()
const draftPrefix = 'cairn-chat-draft:'
const metaPrefix = 'cairn-chat-draft-meta:'
const snapshotPrefix = 'cairn-account-drafts:'
const workingPrefix = 'cairn-working-drafts:'
const transferPrefix = 'cairn-draft-transfer:'
const logoutCookiePrefix = 'cairn_draft_generation_'
const lifetime = 7 * 24 * 60 * 60 * 1000
export const accountDraftReturnParam = 'cairn_account_drafts'
let working: WorkingDrafts | undefined
let lastEditAt = 0
let channel: BroadcastChannel | undefined

function accountPrefix(accountId: string) {
  return accountId ? `account:${encodeURIComponent(accountId)}:` : 'local::'
}

function accountGeneration(accountId: string) {
  const name = `${logoutCookiePrefix}${encodeURIComponent(accountId)}=`
  const value = typeof document === 'undefined'
    ? undefined
    : document.cookie?.split(';').map(part => part.trim()).find(part => part.startsWith(name))?.slice(name.length)
  return validAccountDraftReturn(value) ? value : '-'
}

export function captureWorkspaceDraftScope(accountId: string, installationId: string): DraftScope {
  return { accountId, installationId, generation: accountGeneration(accountId) }
}

export function workspaceDraftStorageScope(scope: DraftScope) {
  const generation = scope.generation ?? accountGeneration(scope.accountId)
  return `${accountPrefix(scope.accountId)}${generation}:${encodeURIComponent(scope.installationId)}:`
}

export function rotateDraftGeneration(accountId: string, beaconOrigin: string) {
  if (!accountId)
    return
  try {
    const origin = new URL(beaconOrigin)
    const secure = origin.protocol === 'https:' ? '; Secure' : ''
    const name = logoutCookiePrefix + encodeURIComponent(accountId)
    // Beacon and its installation subdomains share this revocation marker.
    document.cookie = `${name}=${crypto.randomUUID()}; Domain=${origin.hostname}; Path=/; SameSite=Lax; Max-Age=31536000${secure}`
  }
  catch {}
}

export function workspaceDraftPrefix(scope: DraftScope) {
  return draftPrefix + workspaceDraftStorageScope(scope)
}

export function workspaceDraftKey(scope: DraftScope, chatId: string | undefined, agentId: string, projectId: string) {
  return workspaceDraftPrefix(scope) + (chatId ? encodeURIComponent(chatId) : `new:${encodeURIComponent(agentId)}:${encodeURIComponent(projectId)}`)
}

function storageKeys(storage: Storage) {
  return Array.from({ length: storage.length }, (_, index) => storage.key(index)!).filter(Boolean)
}

function draftTimestampKey(key: string) {
  return metaPrefix + key.slice(draftPrefix.length)
}

function readSessionDraft(key: string): WorkspaceDraft {
  try {
    const metadata = sessionStorage.getItem(draftTimestampKey(key))?.split(':')
    return {
      text: sessionStorage.getItem(key),
      plan: sessionStorage.getItem(`${key}:plan`),
      updatedAt: Number(metadata?.[0]) || undefined,
      sent: metadata?.[1] === 'sent',
    }
  }
  catch { return { text: null, plan: null } }
}

function writeSessionDraft(key: string, {
  text,
  plan,
  updatedAt,
  sent,
}: WorkspaceDraft) {
  const fields = [
    [key, text],
    [`${key}:plan`, plan],
    [draftTimestampKey(key), updatedAt === undefined ? null : `${updatedAt}${sent ? ':sent' : ''}`],
  ] as const
  for (const [field, value] of fields) {
    if (value === null)
      sessionStorage.removeItem(field)
    else
      sessionStorage.setItem(field, value)
  }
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

export function validAccountDraftReturn(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/.test(value)
}

function batchKey(prefix: string, scope: DraftScope, id: string) {
  return prefix + workspaceDraftStorageScope(scope) + id
}

function isDraftBatchKey(key: string) {
  return key.startsWith(snapshotPrefix) || key.startsWith(workingPrefix)
}

function readBatch(key: string): DraftBatch | undefined {
  try {
    const batch = JSON.parse(localStorage.getItem(key) || 'null')
    if (typeof batch?.expiresAt === 'number' && Array.isArray(batch.entries))
      return batch
  }
  catch {}
}

function readEntries(prefix: string, scope: DraftScope, id: string | undefined) {
  const entries = new Map<string, WorkspaceDraft>()
  if (validAccountDraftReturn(id)) {
    const batch = readBatch(batchKey(prefix, scope, id))
    if (batch && batch.expiresAt > Date.now()) {
      const prefix = workspaceDraftPrefix(scope)
      for (const entry of batch.entries) {
        if (!Array.isArray(entry))
          continue
        const [key, draft] = entry
        if (typeof key === 'string' && key.startsWith(prefix) && draft)
          entries.set(key, draft)
      }
    }
  }

  return entries
}

function pruneDraftBatches(keepKey?: string) {
  const others: { key: string, expiresAt: number }[] = []
  for (const key of storageKeys(localStorage)) {
    if (!isDraftBatchKey(key) || key === keepKey)
      continue
    const expiresAt = readBatch(key)?.expiresAt
    if (expiresAt === undefined || expiresAt <= Date.now())
      localStorage.removeItem(key)
    else
      others.push({ key, expiresAt })
  }

  return others
}

function writeBatch(key: string, entries: Map<string, WorkspaceDraft>) {
  const value = JSON.stringify({ expiresAt: Date.now() + lifetime, entries: [...entries] })
  try {
    localStorage.setItem(key, value)
  }
  catch (error) {
    if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError')
      throw error

    const oldestFirst = pruneDraftBatches(key).sort((a, b) => a.expiresAt - b.expiresAt)
    for (const candidate of [...oldestFirst, undefined]) {
      try {
        localStorage.setItem(key, value)
        return
      }
      catch (error) {
        if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError' || !candidate)
          throw error
        localStorage.removeItem(candidate.key)
      }
    }
  }
}

function workingEntries() {
  return working ? readEntries(workingPrefix, working.scope, working.id) : new Map<string, WorkspaceDraft>()
}

function writeWorkingDrafts(scope: DraftScope, entries: Map<string, WorkspaceDraft>) {
  const current = working && workspaceDraftStorageScope(working.scope) === workspaceDraftStorageScope(scope) ? working : undefined
  if (!entries.size) {
    if (current?.owned)
      localStorage.removeItem(batchKey(workingPrefix, scope, current.id))
    working = undefined
    return
  }

  // A duplicated history entry may still read the old copy. The first write in
  // this document gets a fresh ID before any later edits can reuse it.
  const id = current?.owned ? current.id : crypto.randomUUID()
  writeBatch(batchKey(workingPrefix, scope, id), entries)
  working = { scope, id, owned: true }
}

function readDraftRecord(key: string, entries = workingEntries()) {
  const pending = pendingDrafts.get(key)
  if (pending)
    return pending

  const saved = readSessionDraft(key)
  const fallback = entries.get(key)
  return fallback && (fallback.updatedAt ?? 0) > (saved.updatedAt ?? 0) ? fallback : saved
}

export function readWorkspaceDraft(key: string) {
  const { text, plan } = readDraftRecord(key)
  return { text, plan }
}

function hasDraftContent(draft: WorkspaceDraft) {
  return !!draft.text || draft.plan === 'true'
}

export function migrateWorkspaceDraft(previousKey: string, key: string, scope: DraftScope, draftEdited = false) {
  if (previousKey === key)
    return

  const previous = readDraftRecord(previousKey)
  const destination = readDraftRecord(key)
  const newer = (previous.updatedAt ?? 0) > (destination.updatedAt ?? 0)
  if (draftEdited || newer || (hasDraftContent(previous) && !hasDraftContent(destination) && !destination.updatedAt))
    saveWorkspaceDraft(key, previous.text, previous.plan, { scope, previousKey, sent: previous.sent })
}

export function saveWorkspaceDraft(
  key: string,
  text: string | null,
  plan: string | null,
  { scope, previousKey, sent = false }: { scope: DraftScope, previousKey?: string, sent?: boolean },
) {
  const prefix = workspaceDraftPrefix(scope)
  if (!key.startsWith(prefix) || (previousKey && !previousKey.startsWith(prefix))
    || (scope.generation !== undefined && scope.generation !== accountGeneration(scope.accountId))) {
    return
  }

  const entries = workingEntries()
  // Keep the edit newer than the existing drafts when the wall clock changes.
  const savedAt = readDraftRecord(key, entries).updatedAt ?? 0
  const previousAt = previousKey ? readDraftRecord(previousKey, entries).updatedAt ?? 0 : 0
  lastEditAt = Math.max(Date.now(), lastEditAt + 1, savedAt + 1, previousAt + 1)
  const draft = {
    text,
    plan,
    updatedAt: lastEditAt,
    sent,
  }
  let saved = false
  let quotaExceeded = false
  try {
    writeSessionDraft(key, draft)
    pendingDrafts.delete(key)
    saved = true
  }
  catch (error) {
    quotaExceeded = error instanceof DOMException && error.name === 'QuotaExceededError'
    forgetSessionDraft(key)
    pendingDrafts.set(key, draft)
  }

  const hadBackup = entries.delete(key) || (previousKey !== undefined && entries.has(previousKey))
  const needsBackup = quotaExceeded && !sent && hasDraftContent(draft)
  if (hadBackup || needsBackup) {
    if (needsBackup)
      entries.set(key, draft)
    if (previousKey)
      entries.delete(previousKey)

    try {
      writeWorkingDrafts(scope, entries)
      saved = true
    }
    catch {}
  }

  if (previousKey && saved)
    forgetSessionDraft(previousKey)
}

export function clearPendingWorkspaceDrafts() {
  pendingDrafts.clear()
  working = undefined
}

export function activeWorkingDraftId() {
  return working?.id
}

function sessionDraftKeys() {
  try {
    return storageKeys(sessionStorage).flatMap((key) => {
      if (key.startsWith(draftPrefix))
        return [key.endsWith(':plan') ? key.slice(0, -5) : key]
      if (key.startsWith(metaPrefix))
        return [draftPrefix + key.slice(metaPrefix.length)]
      return []
    })
  }
  catch { return [] }
}

export function stashAccountDrafts(accountId: string, installationId: string) {
  const scope = { accountId, installationId }
  const prefix = workspaceDraftPrefix(scope)
  try {
    const fallback = workingEntries()
    const keys = new Set([...sessionDraftKeys(), ...fallback.keys(), ...pendingDrafts.keys()])
    const entries = new Map<string, WorkspaceDraft>()
    for (const key of keys) {
      if (!key.startsWith(prefix))
        continue
      const draft = readDraftRecord(key, fallback)
      if (!draft.sent && hasDraftContent(draft))
        entries.set(key, draft)
    }

    if (entries.size) {
      pruneDraftBatches()
      const id = crypto.randomUUID()
      writeBatch(batchKey(snapshotPrefix, scope, id), entries)
      return id
    }
  }
  catch {}
}

export function restoreAccountDrafts(id: string | undefined, workingId: string | undefined, scope: DraftScope) {
  try {
    pruneDraftBatches()
    const fallback = readEntries(workingPrefix, scope, workingId)
    working = fallback.size && workingId ? { scope, id: workingId, owned: false } : undefined
    const snapshot = readEntries(snapshotPrefix, scope, id)
    for (const [key, draft] of snapshot) {
      const current = readDraftRecord(key, fallback)
      if (!current.updatedAt || (draft.updatedAt ?? 0) > current.updatedAt)
        fallback.set(key, draft)
    }

    const remaining = new Map<string, WorkspaceDraft>()
    for (const [key, draft] of fallback) {
      try {
        const saved = readSessionDraft(key)
        if (!saved.updatedAt || (draft.updatedAt ?? 0) > saved.updatedAt)
          writeSessionDraft(key, draft)
      }
      catch {
        forgetSessionDraft(key)
        remaining.set(key, draft)
        pendingDrafts.set(key, draft)
      }
    }

    if (snapshot.size || remaining.size !== fallback.size)
      writeWorkingDrafts(scope, remaining)
    return true
  }
  catch { return false }
}

function conversationDraftMatches(key: string, { installationId, ids }: DeletedConversation) {
  if (!key.startsWith(draftPrefix))
    return false

  const raw = key.slice(draftPrefix.length)
  const parts = raw.split(':')
  const target = parts[0] === 'account' || parts[0] === 'local' ? parts.slice(3) : parts
  return target.length === 2 && target[0] === encodeURIComponent(installationId) && ids.some(id => target[1] === encodeURIComponent(id))
}

function clearDrafts(matches: (key: string) => boolean, matchesScope?: (scope: string) => boolean) {
  try {
    for (const key of new Set([...sessionDraftKeys(), ...pendingDrafts.keys()])) {
      if (matches(key))
        forgetSessionDraft(key)
    }
  }
  catch {}

  try {
    for (const key of storageKeys(localStorage)) {
      if (!isDraftBatchKey(key) && !key.startsWith(transferPrefix))
        continue
      if (matchesScope) {
        if (matchesScope(key.slice(key.indexOf(':') + 1)))
          localStorage.removeItem(key)
        continue
      }

      if (key.startsWith(transferPrefix)) {
        const batch = JSON.parse(localStorage.getItem(key) || 'null')
        for (const draftKey of Object.keys(batch?.drafts ?? {})) {
          const base = draftKey.endsWith(':plan') ? draftKey.slice(0, -5) : draftKey
          if (matches(base)) {
            // A transfer is a single-use handoff. A deleted conversation
            // invalidates its outstanding mailbox before it can restore a draft.
            localStorage.removeItem(key)
            break
          }
        }

        continue
      }

      const batch = readBatch(key)
      if (!batch)
        continue
      const entries = batch.entries.filter(entry => Array.isArray(entry) && !matches(entry[0]))
      if (entries.length === 0)
        localStorage.removeItem(key)
      else if (entries.length !== batch.entries.length)
        localStorage.setItem(key, JSON.stringify({ ...batch, entries }))
    }
  }
  catch {}

  for (const listener of cleanupListeners)
    listener(matches)
}

export function forgetRevokedAccountDrafts() {
  const revoked = (scope: string) => {
    const [kind, account, generation] = scope.split(':')
    if (kind !== 'account' || !account)
      return false
    try {
      return generation !== accountGeneration(decodeURIComponent(account))
    }
    catch { return true }
  }

  clearDrafts(key => revoked(key.slice(draftPrefix.length)), revoked)
}

function applyCleanup(cleanup: DraftCleanup) {
  if ('deleted' in cleanup) {
    clearDrafts(key => conversationDraftMatches(key, cleanup.deleted))
  }
  else {
    const prefix = accountPrefix(cleanup.accountId)
    clearDrafts(key => key.startsWith(draftPrefix + prefix), scope => scope.startsWith(prefix))
  }
}

export function listenForDraftCleanup() {
  if (typeof BroadcastChannel !== 'undefined') {
    channel = new BroadcastChannel('cairn-draft-cleanup')
    channel.onmessage = event => applyCleanup(event.data)
  }
}

export function onDraftCleanup(listener: (matches: (key: string) => boolean) => void) {
  cleanupListeners.add(listener)
  return () => {
    cleanupListeners.delete(listener)
  }
}

export function forgetConversationDrafts(installationId: string, chatId: string, slug?: string | null) {
  const cleanup = { deleted: { installationId, ids: slug ? [chatId, slug] : [chatId] } }
  applyCleanup(cleanup)
  channel?.postMessage(cleanup)
}

export function forgetAccountDrafts(accountId: string) {
  if (accountId) {
    const cleanup = { accountId }
    applyCleanup(cleanup)
    channel?.postMessage(cleanup)
  }
}
