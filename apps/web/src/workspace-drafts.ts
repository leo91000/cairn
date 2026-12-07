interface WorkspaceDraft {
  text: string | null
  plan: string | null
  updatedAt?: number
  sent?: boolean
  rev?: string
  snapshots?: SnapshotEntry[]
  inherited?: InheritedWorkingDraft[]
}

interface SnapshotEntry {
  id: string
  key: string
}

interface InheritedWorkingDraft {
  batchId: string
  key: string
  rev: string
}

interface DraftScope {
  accountId: string
  installationId: string
  installationSlug?: string
  generation?: string
}

interface DraftBatch {
  expiresAt: number
  entries: [string, WorkspaceDraft][]
  inherited?: InheritedWorkingDraft[]
}

interface WorkingDrafts {
  scope: DraftScope
  id: string
  owned: boolean
  inherited?: Map<string, InheritedWorkingDraft[]>
}

interface DeletedConversation {
  installationId: string
  installationSlug?: string
  ids: string[]
}

interface DraftTombstone extends DeletedConversation {
  expiresAt: number
}

interface RecoveryBackup {
  storageKey: string
  key: string
  rev?: string
  text: string | null
  plan: string | null
  updatedAt?: number
}

type DraftCleanup = { deleted: DeletedConversation } | { accountId: string }

const cleanupListeners = new Set<(matches: (key: string) => boolean) => void>()
const pendingDrafts = new Map<string, WorkspaceDraft>()
const recoveryBackups = new Map<string, Map<string, RecoveryBackup>>()
const draftPrefix = 'cairn-chat-draft:'
const metaPrefix = 'cairn-chat-draft-meta:'
const snapshotPrefix = 'cairn-account-drafts:'
const workingPrefix = 'cairn-working-drafts:'
const transferPrefix = 'cairn-draft-transfer:'
const legacyHandoffKey = 'cairn-legacy-draft-handoff'
const legacyHandoffPrefix = 'cairn-legacy-draft-handoff:'
const generationPrefix = 'cairn-draft-generation:'
const accountSessionKey = 'cairn-draft-session'
const logoutCookiePrefix = 'cairn_draft_generation_'
const deletionPrefix = 'cairn-draft-deleted:'
const lifetime = 7 * 24 * 60 * 60 * 1000
const maxTombstones = 512
export const accountDraftReturnParam = 'cairn_account_drafts'
let working: WorkingDrafts | undefined
let lastEditAt = 0
let channel: BroadcastChannel | undefined

function accountPrefix(accountId: string) {
  return accountId ? `account:${encodeURIComponent(accountId)}:` : 'local::'
}

function logoutCookies() {
  try {
    return (document.cookie || '').split(';').map(part => part.trim())
  }
  catch { return [] }
}

function accountGeneration(accountId: string) {
  if (!accountId)
    return '-'

  const name = `${logoutCookiePrefix}${encodeURIComponent(accountId)}=`
  const shared = logoutCookies().find(part => part.startsWith(name))?.slice(name.length)
  let local = 0
  try {
    local = Number(localStorage.getItem(generationPrefix + encodeURIComponent(accountId))) || 0
  }
  catch {}

  const latest = Math.max(local, Number(shared) || 0)
  return latest ? String(latest) : validAccountDraftReturn(shared) ? shared : '-'
}

export function captureWorkspaceDraftScope(accountId: string, installationId: string, installationSlug?: string): DraftScope {
  return {
    accountId,
    installationId,
    ...(installationSlug ? { installationSlug } : {}),
    generation: accountGeneration(accountId),
  }
}

export function workspaceDraftStorageScope(scope: DraftScope) {
  const generation = scope.generation ?? accountGeneration(scope.accountId)
  return `${accountPrefix(scope.accountId)}${generation}:${encodeURIComponent(scope.installationId)}:`
}

export function rotateDraftGeneration(accountId: string, beaconOrigin?: string) {
  const generation = Math.max(Date.now(), (Number(accountGeneration(accountId)) || 0) + 1)
  try {
    writeWithDraftEviction(generationPrefix + encodeURIComponent(accountId), String(generation), {
      evictTombstones: true,
      allowRecoveryEviction: true,
    })
  }
  catch {}

  if (!accountId)
    return
  try {
    const origin = new URL(beaconOrigin ?? window.location.origin)
    const secure = origin.protocol === 'https:' ? '; Secure' : ''
    const name = logoutCookiePrefix + encodeURIComponent(accountId)
    // The cookie also covers storage quota failures. Subdomain deployments
    // share it between the central Beacon and its installation origins.
    const domain = beaconOrigin ? `; Domain=${origin.hostname}` : ''
    document.cookie = `${name}=${generation}${domain}; Path=/; SameSite=Lax; Max-Age=31536000${secure}`
  }
  catch {}
}

export function rememberDraftAccount(accountId: string) {
  try {
    localStorage.setItem(accountSessionKey, accountPrefix(accountId) + accountGeneration(accountId))
  }
  catch {}
}

export function workspaceDraftPrefix(scope: DraftScope) {
  return draftPrefix + workspaceDraftStorageScope(scope)
}

export function workspaceDraftKey(scope: DraftScope, chatId: string | undefined, agentId: string, projectId: string) {
  return workspaceDraftPrefix(scope) + (chatId ? encodeURIComponent(chatId) : `new:${encodeURIComponent(agentId)}:${encodeURIComponent(projectId)}`)
}

export function legacyWorkspaceDraftPrefix(installationId: string) {
  return `${draftPrefix}${installationId}:`
}

function storageKeys(storage: Storage) {
  return Array.from({ length: storage.length }, (_, index) => storage.key(index)!).filter(Boolean)
}

function draftTimestampKey(key: string) {
  return metaPrefix + key.slice(draftPrefix.length)
}

function readSessionDraft(key: string): WorkspaceDraft {
  try {
    const raw = sessionStorage.getItem(draftTimestampKey(key))
    const [timestamp, status, revPart] = raw?.split(':', 3) ?? []
    const parsed = raw?.startsWith('{')
      ? JSON.parse(raw) as Partial<WorkspaceDraft>
      : {
          updatedAt: timestamp === undefined ? undefined : Number(timestamp),
          sent: status === 'sent',
          rev: status === 'sent' ? revPart : status,
        }
    const inherited = parseInheritedWorkingDrafts(parsed.inherited)
    const rev = validDraftRev(parsed.rev) ? parsed.rev : undefined
    const text = sessionStorage.getItem(key)
    const plan = sessionStorage.getItem(`${key}:plan`)
    if (text !== null && plan === null)
      return { text: null, plan: null }
    return {
      text,
      plan,
      updatedAt: parsed.updatedAt,
      sent: parsed.sent,
      snapshots: parsed.snapshots,
      ...(rev ? { rev } : {}),
      ...(inherited?.length ? { inherited } : {}),
    }
  }
  catch { return { text: null, plan: null } }
}

function removeSessionDraftFields(key: string) {
  try {
    sessionStorage.removeItem(key)
    sessionStorage.removeItem(`${key}:plan`)
    sessionStorage.removeItem(draftTimestampKey(key))
  }
  catch {}
}

function writeSessionDraft(key: string, {
  text,
  plan,
  updatedAt,
  sent,
  rev,
  snapshots,
  inherited,
}: WorkspaceDraft) {
  const metadata = snapshots?.length || inherited?.length
    ? JSON.stringify({
        updatedAt,
        sent,
        ...(rev ? { rev } : {}),
        ...(snapshots?.length ? { snapshots } : {}),
        ...(inherited?.length ? { inherited } : {}),
      })
    : updatedAt === undefined
      ? null
      : `${updatedAt}${sent ? ':sent' : ''}${rev ? `:${rev}` : ''}`
  const fields = [
    [key, text],
    [`${key}:plan`, plan],
    [draftTimestampKey(key), metadata],
  ] as const
  const previous = fields.map(([field]) => [field, sessionStorage.getItem(field)] as const)
  try {
    for (const [field, value] of fields) {
      if (value === null)
        sessionStorage.removeItem(field)
      else
        sessionStorage.setItem(field, value)
    }
  }
  catch (error) {
    for (const [field] of previous) {
      try {
        sessionStorage.removeItem(field)
      }
      catch {}
    }

    for (const [field, value] of previous) {
      if (value !== null) {
        try {
          sessionStorage.setItem(field, value)
        }
        catch {}
      }
    }

    throw error
  }
}

function forgetSessionDraft(key: string) {
  pendingDrafts.delete(key)
  recoveryBackups.delete(key)
  removeSessionDraftFields(key)
}

function activeRecoveryBackupKeys() {
  const keys = new Set<string>()
  for (const backups of recoveryBackups.values()) {
    for (const key of backups.keys())
      keys.add(key)
  }

  return [...keys]
}

export function activeAccountDraftReturnId(scope: DraftScope) {
  const prefix = batchKey(snapshotPrefix, scope, '')
  for (const backups of recoveryBackups.values()) {
    for (const storageKey of backups.keys()) {
      if (!storageKey.startsWith(prefix))
        continue
      const id = storageKey.slice(prefix.length)
      if (validAccountDraftReturn(id))
        return id
    }
  }
}

function retireRecoveryBackup(backup: RecoveryBackup, keepPlan: boolean) {
  try {
    const nextRev = keepPlan ? crypto.randomUUID() : undefined
    let matched = false
    updateDraftBatch(backup.storageKey, (candidate, entry) => {
      const hit = candidate === backup.key
        && (backup.rev
          ? entry?.rev === backup.rev
          : entry?.updatedAt === backup.updatedAt && entry?.text === backup.text && entry?.plan === backup.plan)
      if (hit)
        matched = true
      return hit
    }, keepPlan
      ? entry => ({
        text: '',
        plan: 'true',
        updatedAt: entry.updatedAt,
        rev: nextRev!,
      })
      : undefined)
    if (matched && keepPlan && nextRev) {
      backup.rev = nextRev
      backup.text = ''
      backup.plan = 'true'
    }

    return matched
  }
  catch {
    return false
  }
}

export function validAccountDraftReturn(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/.test(value)
}

function newDraftRev() {
  const bytes = new Uint8Array(9)
  crypto.getRandomValues(bytes)
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}

function validDraftRev(value: unknown): value is string {
  return validAccountDraftReturn(value) || (typeof value === 'string' && /^[\w-]{12}$/.test(value))
}

function batchKey(prefix: string, scope: DraftScope, id: string) {
  return prefix + workspaceDraftStorageScope(scope) + id
}

function isDraftBatchKey(key: string) {
  return key.startsWith(snapshotPrefix) || key.startsWith(workingPrefix)
}

function parseInheritedWorkingDrafts(value: unknown): InheritedWorkingDraft[] | undefined {
  if (!Array.isArray(value))
    return undefined

  const parsed: InheritedWorkingDraft[] = []
  for (const entry of value) {
    if (entry && typeof entry === 'object'
      && validAccountDraftReturn((entry as Partial<InheritedWorkingDraft>).batchId)
      && typeof (entry as Partial<InheritedWorkingDraft>).key === 'string'
      && validDraftRev((entry as Partial<InheritedWorkingDraft>).rev)) {
      parsed.push({
        batchId: (entry as InheritedWorkingDraft).batchId,
        key: (entry as InheritedWorkingDraft).key,
        rev: (entry as InheritedWorkingDraft).rev,
      })
    }
  }

  return parsed.length ? parsed : undefined
}

function mergeInheritedWorkingDrafts(...groups: (InheritedWorkingDraft[] | undefined)[]) {
  const merged = new Map<string, InheritedWorkingDraft>()
  for (const group of groups) {
    for (const entry of group ?? [])
      merged.set(`${entry.batchId}:${entry.key}:${entry.rev}`, entry)
  }

  const entries = [...merged.values()]
  return entries.length ? entries : undefined
}

function collectLiveBatchRevisions(scope: DraftScope, excludeWorkingBatchId?: string) {
  const live = new Map<string, string>()
  const scopeWorkingPrefix = batchKey(workingPrefix, scope, '')
  const scopeSnapshotPrefix = batchKey(snapshotPrefix, scope, '')
  let keys: string[]
  try {
    keys = storageKeys(localStorage)
  }
  catch {
    return null
  }

  for (const storageKey of keys) {
    const isWorking = storageKey.startsWith(scopeWorkingPrefix)
    const isSnapshot = !isWorking && storageKey.startsWith(scopeSnapshotPrefix)
    if (!isWorking && !isSnapshot)
      continue

    const batchId = storageKey.slice((isWorking ? scopeWorkingPrefix : scopeSnapshotPrefix).length)
    if (!validAccountDraftReturn(batchId))
      continue
    if (isWorking && batchId === excludeWorkingBatchId)
      continue

    let raw: string | null
    try {
      raw = localStorage.getItem(storageKey)
    }
    catch {
      return null
    }

    if (raw === null)
      continue
    try {
      const parsed = JSON.parse(raw)
      if (typeof parsed?.expiresAt !== 'number' || parsed.expiresAt <= Date.now() || !Array.isArray(parsed.entries))
        continue
      for (const entry of parsed.entries) {
        if (!Array.isArray(entry) || typeof entry[0] !== 'string' || !entry[1])
          continue
        const rev = (entry[1] as Partial<WorkspaceDraft>).rev
        if (!validDraftRev(rev))
          continue
        const revisionKey = `${entry[0]}:${rev}`
        if (isWorking || !live.has(revisionKey))
          live.set(revisionKey, isWorking ? batchId : '')
      }
    }
    catch {}
  }

  return live
}

function liveInheritedWorkingDrafts(
  inherited: InheritedWorkingDraft[] | undefined,
  liveRevisions: Map<string, string> | null,
) {
  if (!inherited?.length)
    return undefined
  if (liveRevisions === null)
    return inherited

  const live: InheritedWorkingDraft[] = []
  const seen = new Set<string>()
  for (const link of inherited) {
    const revisionKey = `${link.key}:${link.rev}`
    const holderBatchId = liveRevisions.get(revisionKey)
    if (holderBatchId === undefined || seen.has(revisionKey))
      continue
    seen.add(revisionKey)
    live.push(holderBatchId ? { ...link, batchId: holderBatchId } : link)
  }

  return live.length ? live : undefined
}

function readBatch(key: string): DraftBatch | undefined {
  try {
    const batch = JSON.parse(localStorage.getItem(key) || 'null')
    if (typeof batch?.expiresAt === 'number' && Array.isArray(batch.entries)) {
      return {
        expiresAt: batch.expiresAt,
        entries: batch.entries,
        inherited: parseInheritedWorkingDrafts(batch.inherited),
      }
    }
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

function pruneDraftBatches(keepKeys: Iterable<string> = []) {
  const keep = new Set(keepKeys)
  const others: { key: string, expiresAt: number }[] = []
  for (const key of storageKeys(localStorage)) {
    if (!isDraftBatchKey(key) || keep.has(key))
      continue
    const expiresAt = readBatch(key)?.expiresAt
    if (expiresAt === undefined || expiresAt <= Date.now())
      localStorage.removeItem(key)
    else
      others.push({ key, expiresAt })
  }

  return others
}

function writeBatch(
  key: string,
  entries: Map<string, WorkspaceDraft>,
  inherited?: InheritedWorkingDraft[],
  preserveKeys?: string[],
) {
  const value = JSON.stringify({
    expiresAt: Date.now() + lifetime,
    entries: [...entries],
    ...(inherited?.length ? { inherited } : {}),
  })
  writeWithDraftEviction(key, value, { preserveKeys })
}

function writeWithDraftEviction(
  key: string,
  value: string,
  {
    evictTombstones = false,
    preserveKeys = [],
    allowRecoveryEviction = false,
  }: {
    evictTombstones?: boolean
    preserveKeys?: string[]
    allowRecoveryEviction?: boolean
  } = {},
) {
  try {
    localStorage.setItem(key, value)
  }
  catch (error) {
    if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError')
      throw error

    const rank = (candidateKey: string) => candidateKey.startsWith(workingPrefix) ? 1 : 0
    const oldestFirst = (a: { expiresAt: number }, b: { expiresAt: number }) => a.expiresAt - b.expiresAt
    const protectedKeys = allowRecoveryEviction ? [key, ...preserveKeys] : [key, ...preserveKeys, ...activeRecoveryBackupKeys()]
    const candidates = pruneDraftBatches(protectedKeys).sort((a, b) => rank(a.key) - rank(b.key) || oldestFirst(a, b))
    if (evictTombstones) {
      for (const { key: candidate, draft } of storedTombstones(true, key).sort((a, b) => oldestFirst(a.draft, b.draft)))
        candidates.push({ key: candidate, expiresAt: draft.expiresAt })
    }

    const removed: Array<[string, string]> = []
    for (const candidate of [...candidates, undefined]) {
      try {
        localStorage.setItem(key, value)
        return
      }
      catch (writeError) {
        if (!(writeError instanceof DOMException) || writeError.name !== 'QuotaExceededError' || !candidate) {
          for (let index = removed.length - 1; index >= 0; index--) {
            try {
              localStorage.setItem(removed[index]![0], removed[index]![1])
            }
            catch {}
          }

          throw writeError
        }

        const existing = localStorage.getItem(candidate.key)
        if (existing !== null)
          removed.push([candidate.key, existing])
        localStorage.removeItem(candidate.key)
      }
    }
  }
}

function workingEntries() {
  return working ? readEntries(workingPrefix, working.scope, working.id) : new Map<string, WorkspaceDraft>()
}

function writeWorkingDrafts(scope: DraftScope, entries: Map<string, WorkspaceDraft>, preserveKeys?: string[]) {
  const current = working && workspaceDraftStorageScope(working.scope) === workspaceDraftStorageScope(scope) ? working : undefined
  if (!entries.size) {
    if (current?.owned)
      localStorage.removeItem(batchKey(workingPrefix, scope, current.id))
    working = undefined
    return
  }

  // A duplicated history entry may still read the old copy. The first write in
  // this document gets a fresh ID before any later edits can reuse it, and
  // keeps each draft's exact inherited revisions so Send never erases an
  // independent edit made in the original tab after duplication.
  const normalized = new Map<string, WorkspaceDraft>()
  let liveRevisions: Map<string, string> | null | undefined
  for (const [entryKey, entry] of entries) {
    const candidateInherited = mergeInheritedWorkingDrafts(
      entry.inherited,
      !current?.owned ? current?.inherited?.get(entryKey) : undefined,
    )
    if (candidateInherited?.length && liveRevisions === undefined)
      liveRevisions = collectLiveBatchRevisions(scope, current?.owned ? current.id : undefined)
    const inherited = liveInheritedWorkingDrafts(candidateInherited, liveRevisions ?? null)
    const { inherited: _previousInherited, ...rest } = entry
    normalized.set(entryKey, {
      ...rest,
      rev: entry.rev || crypto.randomUUID(),
      ...(inherited?.length ? { inherited } : {}),
    })
  }

  const id = current?.owned ? current.id : crypto.randomUUID()
  writeBatch(batchKey(workingPrefix, scope, id), normalized, undefined, preserveKeys)
  working = {
    scope,
    id,
    owned: true,
  }
}

function readDraftRecord(key: string, entries = workingEntries()) {
  if (revokedScope(key.slice(draftPrefix.length)) || deletedConversations().some(deleted => conversationDraftMatches(key, deleted))) {
    forgetSessionDraft(key)
    return { text: null, plan: null }
  }

  const pending = pendingDrafts.get(key)
  if (pending)
    return pending

  const saved = readSessionDraft(key)
  const fallback = entries.get(key)
  const hasSaved = saved.text !== null || saved.plan !== null || saved.updatedAt !== undefined
  if (fallback && (!hasSaved || (fallback.updatedAt ?? 0) > (saved.updatedAt ?? 0)))
    return fallback
  if (hasSaved)
    return saved

  const [kind, account, generation, installation, ...target] = key.slice(draftPrefix.length).split(':')
  if (kind !== 'account' || !account || !installation || !target.length)
    return saved

  const legacyKey = legacyWorkspaceDraftPrefix(decodeURIComponent(installation)) + target.map(decodeURIComponent).join(':')
  if (legacyDraftsRevoked()) {
    forgetSessionDraft(legacyKey)
    return saved
  }

  const legacy = readSessionDraft(legacyKey)
  if (legacy.text !== null || legacy.plan !== null) {
    const scope = { accountId: decodeURIComponent(account), installationId: decodeURIComponent(installation), generation }
    storeDraft(key, { ...legacy, updatedAt: legacy.updatedAt ?? 0 }, scope, entries, { previousKey: legacyKey })
    return legacy
  }

  return saved
}

export function readWorkspaceDraft(key: string) {
  const { text, plan } = readDraftRecord(key)
  return { text, plan }
}

function hasDraftContent(draft: WorkspaceDraft) {
  return !!draft.text || draft.plan === 'true'
}

function mergeSnapshotEntries(...groups: (SnapshotEntry[] | undefined)[]) {
  const entries = new Map<string, SnapshotEntry>()
  for (const group of groups) {
    for (const entry of group ?? [])
      entries.set(`${entry.id}:${entry.key}`, entry)
  }

  return entries.size ? [...entries.values()] : undefined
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

export function reconcileConversationDraft(slugKey: string, key: string, scope: DraftScope) {
  if (slugKey === key)
    return

  // Read both aliases before taking the working batch. Reading can adopt a
  // merge-base draft into that batch if sessionStorage is full.
  const previous = readDraftRecord(slugKey)
  const destination = readDraftRecord(key)
  const entries = workingEntries()
  const newer = (previous.updatedAt ?? 0) > (destination.updatedAt ?? 0)
  const hasPrevious = previous.text !== null || previous.plan !== null || previous.updatedAt !== undefined
  const hasDestination = destination.text !== null || destination.plan !== null || destination.updatedAt !== undefined
  if (newer || (hasPrevious && !hasDestination) || previous.snapshots?.length || previous.inherited?.length) {
    const winner = newer || !hasDestination ? previous : destination
    const snapshots = mergeSnapshotEntries(previous.snapshots, destination.snapshots)
    const inherited = mergeInheritedWorkingDrafts(previous.inherited, destination.inherited)
    storeDraft(key, {
      ...winner,
      snapshots,
      ...(inherited?.length ? { inherited } : {}),
    }, scope, entries, { previousKey: slugKey })
    return
  }

  if (entries.delete(slugKey)) {
    try {
      writeWorkingDrafts(scope, entries, activeRecoveryBackupKeys())
    }
    catch {}
  }

  forgetSessionDraft(slugKey)
}

export function saveWorkspaceDraft(
  key: string,
  text: string | null,
  plan: string | null,
  {
    scope,
    previousKey,
    sent = false,
  }: {
    scope: DraftScope
    previousKey?: string
    sent?: boolean
  },
) {
  const prefix = workspaceDraftPrefix(scope)
  if (!key.startsWith(prefix) || (previousKey && !previousKey.startsWith(prefix))
    || revokedScope(key.slice(draftPrefix.length))
    || deletedConversations().some(deleted => conversationDraftMatches(key, deleted))) {
    return
  }

  // Keep the edit newer than the existing drafts when the wall clock changes.
  const current = readDraftRecord(key)
  const previous = previousKey ? readDraftRecord(previousKey) : undefined
  const savedAt = current.updatedAt ?? 0
  const previousAt = previous?.updatedAt ?? 0
  lastEditAt = Math.max(Date.now(), lastEditAt + 1, savedAt + 1, previousAt + 1)
  const inherited = mergeInheritedWorkingDrafts(current.inherited, previous?.inherited)
  const draftSent = sent && plan !== 'true'
  const draft: WorkspaceDraft = {
    text,
    plan,
    updatedAt: lastEditAt,
    sent: draftSent,
    ...(!draftSent && hasDraftContent({ text, plan }) ? { rev: newDraftRev() } : {}),
    snapshots: mergeSnapshotEntries(current.snapshots, previous?.snapshots),
    ...(inherited?.length ? { inherited } : {}),
  }
  if (!previousKey && (sent || !hasDraftContent(draft))) {
    updateSnapshotEntries(scope, draft.snapshots, undefined, sent ? current : undefined)
    if (sent) {
      for (const backup of recoveryBackups.get(key)?.values() ?? [])
        retireRecoveryBackup(backup, plan === 'true')
    }

    draft.snapshots = undefined
  }
  else if (!previousKey && text?.trim() === '' && plan === 'true') {
    updateSnapshotEntries(scope, draft.snapshots, snapshot => ({ ...snapshot, text: '', plan: 'true' }))
  }

  storeDraft(key, draft, scope, workingEntries(), { previousKey })
}

export function prepareWorkspaceDraftSend(scope: DraftScope, originKey: string, revision: { text: string, plan: boolean }, chatId?: string, slug?: string | null) {
  const keys = new Set<string>()
  if (chatId)
    keys.add(workspaceDraftKey(scope, chatId, '', ''))
  if (slug)
    keys.add(workspaceDraftKey(scope, slug, '', ''))
  if (originKey)
    keys.add(originKey)

  const matchesSubmission = (draft: WorkspaceDraft) =>
    (draft.text ?? '') === revision.text && (draft.plan === 'true') === revision.plan
  const submitted = new Map<string, WorkspaceDraft>()
  for (const key of keys) {
    const draft = readDraftRecord(key)
    const sameText = (draft.text ?? '') === revision.text
    const samePlan = (draft.plan === 'true') === revision.plan
    if (key === originKey ? sameText && samePlan : hasDraftContent(draft) && (!sameText || samePlan))
      submitted.set(key, draft)
  }

  const workingId = activeWorkingDraftId()
  const workingTargets: Array<{
    batchId: string
    key: string
    draft: WorkspaceDraft
    keepPlan: boolean
  }> = []
  const seenTargets = new Set<string>()
  const addTarget = (batchId: string, key: string, draft: WorkspaceDraft, keepPlan: boolean) => {
    const targetId = `${batchId}:${key}:${draft.rev ?? ''}`
    if (seenTargets.has(targetId))
      return
    seenTargets.add(targetId)
    workingTargets.push({
      batchId,
      key,
      draft,
      keepPlan,
    })
  }

  let activeEntries: Map<string, WorkspaceDraft> | undefined
  let activeBatch: DraftBatch | undefined
  if (workingId) {
    activeBatch = readBatch(batchKey(workingPrefix, scope, workingId))
    if (activeBatch && activeBatch.expiresAt > Date.now()) {
      activeEntries = new Map<string, WorkspaceDraft>()
      for (const entry of activeBatch.entries) {
        if (Array.isArray(entry) && typeof entry[0] === 'string' && entry[1])
          activeEntries.set(entry[0], entry[1])
      }

      for (const [key, original] of submitted) {
        const stored = activeEntries.get(key)
        if (stored && stored.updatedAt === original.updatedAt && stored.text === original.text && stored.plan === original.plan)
          addTarget(workingId, key, stored, original.plan === 'true')
      }
    }
  }

  const batchCache = new Map<string, Map<string, WorkspaceDraft>>()
  const loadWorkingBatch = (batchId: string) => {
    let entries = batchCache.get(batchId)
    if (!entries) {
      entries = new Map<string, WorkspaceDraft>()
      const batch = readBatch(batchKey(workingPrefix, scope, batchId))
      if (batch && batch.expiresAt > Date.now()) {
        for (const entry of batch.entries) {
          if (Array.isArray(entry) && typeof entry[0] === 'string' && entry[1])
            entries.set(entry[0], entry[1])
        }
      }

      batchCache.set(batchId, entries)
    }

    return entries
  }

  const retiredRevisions = new Map<string, { keepPlan: boolean, revs: Set<string> }>()
  const trackRetiredRevision = (key: string, rev: string | undefined, keepPlan: boolean) => {
    if (!rev)
      return
    let tracked = retiredRevisions.get(key)
    if (!tracked) {
      tracked = { keepPlan, revs: new Set() }
      retiredRevisions.set(key, tracked)
    }
    else if (keepPlan) {
      tracked.keepPlan = true
    }

    tracked.revs.add(rev)
  }

  const recoveryTargets: Array<{ draftKey: string, backup: RecoveryBackup, keepPlan: boolean }> = []
  for (const [key, original] of submitted) {
    for (const backup of recoveryBackups.get(key)?.values() ?? [])
      recoveryTargets.push({ draftKey: key, backup, keepPlan: original.plan === 'true' })

    const activeMatch = activeEntries?.get(key)
    const activeRev = activeMatch
      && activeMatch.updatedAt === original.updatedAt
      && activeMatch.text === original.text
      && activeMatch.plan === original.plan
      ? activeMatch.rev
      : undefined
    const submittedRev = original.rev ?? activeRev
    for (const aliasKey of keys)
      trackRetiredRevision(aliasKey, submittedRev, original.plan === 'true')

    const inherited = mergeInheritedWorkingDrafts(
      original.inherited,
      activeEntries?.get(key)?.inherited,
      working && working.id === workingId ? working.inherited?.get(key) : undefined,
      activeBatch?.inherited?.filter(entry => entry.key === key),
    ) ?? []
    for (const { batchId, key: inheritedKey, rev } of inherited) {
      trackRetiredRevision(inheritedKey, rev, original.plan === 'true')
      if (batchId === workingId && inheritedKey === key)
        continue

      const stored = loadWorkingBatch(batchId).get(inheritedKey)
      if (stored && stored.rev === rev)
        addTarget(batchId, inheritedKey, stored, original.plan === 'true')
    }
  }

  const snapshotTargets: Array<{
    storageKey: string
    key: string
    rev: string
    keepPlan: boolean
  }> = []
  if (retiredRevisions.size) {
    try {
      const scopeSnapshotPrefix = batchKey(snapshotPrefix, scope, '')
      for (const storageKey of storageKeys(localStorage)) {
        if (!storageKey.startsWith(scopeSnapshotPrefix))
          continue
        const batchId = storageKey.slice(scopeSnapshotPrefix.length)
        if (!validAccountDraftReturn(batchId))
          continue
        const batch = readBatch(storageKey)
        if (!batch || batch.expiresAt <= Date.now())
          continue
        for (const entry of batch.entries) {
          if (!Array.isArray(entry) || typeof entry[0] !== 'string' || !entry[1])
            continue
          const tracked = retiredRevisions.get(entry[0])
          if (tracked && entry[1].rev && tracked.revs.has(entry[1].rev)) {
            snapshotTargets.push({
              storageKey,
              key: entry[0],
              rev: entry[1].rev,
              keepPlan: tracked.keepPlan,
            })
          }
        }
      }
    }
    catch {}
  }

  return () => {
    if (revokedScope(workspaceDraftStorageScope(scope)))
      return

    const deleted = deletedConversations()
    for (const [key, original] of submitted) {
      if (deleted.some(conversation => conversationDraftMatches(key, conversation)))
        continue

      const current = readDraftRecord(key)
      const unchanged = matchesSubmission(current)
        || (current.updatedAt === original.updatedAt && current.text === original.text && current.plan === original.plan)
      const cleared: WorkspaceDraft = {
        text: '',
        plan: current.plan,
        updatedAt: current.updatedAt ?? 0,
        sent: current.plan !== 'true',
      }
      // Only consume the content this revision recovered. A different edit in a
      // second tab can still carry references to the original Account draft.
      updateSnapshotEntries(scope, mergeSnapshotEntries(original.snapshots, unchanged ? current.snapshots : undefined), undefined, original)
      if (unchanged) {
        // A newer edit under another alias can still win when the route
        // resolves to the conversation UUID.
        storeDraft(key, cleared, scope, workingEntries())
      }
    }

    for (const {
      batchId,
      key,
      draft,
      keepPlan,
    } of workingTargets) {
      if (deleted.some(conversation => conversationDraftMatches(key, conversation)))
        continue
      try {
        // Retire only exact inherited revisions across this tab's forked
        // history batches while leaving independent edits in other tabs intact.
        updateDraftBatch(batchKey(workingPrefix, scope, batchId), (candidate, entry) =>
          candidate === key && entry?.rev === draft.rev && entry?.updatedAt === draft.updatedAt && entry?.text === draft.text && entry?.plan === draft.plan, keepPlan
          ? entry => ({
            text: '',
            plan: 'true',
            updatedAt: entry.updatedAt,
            rev: crypto.randomUUID(),
          })
          : undefined)
      }
      catch {}
    }

    for (const { draftKey, backup, keepPlan } of recoveryTargets) {
      if (deleted.some(conversation => conversationDraftMatches(backup.key, conversation)))
        continue
      const matched = retireRecoveryBackup(backup, keepPlan)
      if (matched && !keepPlan) {
        const backups = recoveryBackups.get(draftKey)
        backups?.delete(backup.storageKey)
        if (backups?.size === 0)
          recoveryBackups.delete(draftKey)
      }
    }

    for (const {
      storageKey,
      key,
      rev,
      keepPlan,
    } of snapshotTargets) {
      if (deleted.some(conversation => conversationDraftMatches(key, conversation)))
        continue
      try {
        // Retire exact-revision copies in Account snapshots that already existed
        // when Send began, while preserving unlinked future snapshots and edits.
        updateDraftBatch(storageKey, (candidate, entry) =>
          candidate === key && entry?.rev === rev, keepPlan
          ? entry => ({
            text: '',
            plan: 'true',
            updatedAt: entry.updatedAt,
            rev: newDraftRev(),
          })
          : undefined)
      }
      catch {}
    }

    if (retiredRevisions.size) {
      try {
        const scopeWorkingPrefix = batchKey(workingPrefix, scope, '')
        for (const storageKey of storageKeys(localStorage)) {
          if (!storageKey.startsWith(scopeWorkingPrefix))
            continue
          const batchId = storageKey.slice(scopeWorkingPrefix.length)
          if (!validAccountDraftReturn(batchId))
            continue

          for (const [key, { keepPlan, revs }] of retiredRevisions) {
            if (deleted.some(conversation => conversationDraftMatches(key, conversation)))
              continue
            try {
              // Also retire exact-revision unchanged copies carried into sibling
              // working forks before or during Send, without touching independent edits.
              updateDraftBatch(storageKey, (candidate, entry) =>
                candidate === key && !!entry?.rev && revs.has(entry.rev), keepPlan
                ? entry => ({
                  text: '',
                  plan: 'true',
                  updatedAt: entry.updatedAt,
                  rev: newDraftRev(),
                })
                : undefined)
            }
            catch {}
          }
        }
      }
      catch {}
    }
  }
}

function storeDraft(
  key: string,
  draft: WorkspaceDraft,
  scope: DraftScope,
  entries: Map<string, WorkspaceDraft>,
  { previousKey, allowEmptyBackup = false }: { previousKey?: string, allowEmptyBackup?: boolean } = {},
) {
  const current = working && workspaceDraftStorageScope(working.scope) === workspaceDraftStorageScope(scope) ? working : undefined
  const previousEntry = entries.get(key)
  const previousKeyEntry = previousKey ? entries.get(previousKey) : undefined
  const inherited = mergeInheritedWorkingDrafts(
    draft.inherited,
    previousEntry?.inherited,
    previousKeyEntry?.inherited,
    !current?.owned ? current?.inherited?.get(key) : undefined,
    previousKey && !current?.owned ? current?.inherited?.get(previousKey) : undefined,
  )
  const nextDraft: WorkspaceDraft = inherited?.length ? { ...draft, inherited } : draft

  let saved = false
  let quotaExceeded = false
  try {
    writeSessionDraft(key, nextDraft)
    pendingDrafts.delete(key)
    recoveryBackups.delete(key)
    saved = true
  }
  catch (error) {
    quotaExceeded = error instanceof DOMException && error.name === 'QuotaExceededError'
    pendingDrafts.set(key, nextDraft)
  }

  const hadBackup = entries.delete(key) || (previousKey !== undefined && entries.has(previousKey))
  const needsBackup = quotaExceeded && !nextDraft.sent && (allowEmptyBackup || hasDraftContent(nextDraft))
  if (hadBackup || needsBackup) {
    if (needsBackup)
      entries.set(key, { ...nextDraft, rev: nextDraft.rev || crypto.randomUUID() })
    if (previousKey)
      entries.delete(previousKey)

    try {
      writeWorkingDrafts(scope, entries, activeRecoveryBackupKeys())
      pendingDrafts.delete(key)
      recoveryBackups.delete(key)
      saved = true
    }
    catch {}
  }

  if (quotaExceeded && (saved || nextDraft.sent || !hasDraftContent(nextDraft))) {
    removeSessionDraftFields(key)
    recoveryBackups.delete(key)
  }

  if (previousKey) {
    if (saved || (quotaExceeded && (nextDraft.sent || !hasDraftContent(nextDraft)))) {
      recoveryBackups.delete(previousKey)
    }
    else {
      const movedBackups = recoveryBackups.get(previousKey)
      if (movedBackups) {
        const merged = recoveryBackups.get(key) ?? new Map<string, RecoveryBackup>()
        for (const [backupKey, backup] of movedBackups)
          merged.set(backupKey, backup)
        recoveryBackups.set(key, merged)
        recoveryBackups.delete(previousKey)
      }
    }
  }

  if (previousKey && saved)
    forgetSessionDraft(previousKey)
  return saved
}

export function importWorkspaceDrafts(scope: DraftScope, drafts: Map<string, WorkspaceDraft>) {
  const deleted = deletedConversations()
  for (const [key, draft] of drafts) {
    if (deleted.some(conversation => conversationDraftMatches(key, conversation)))
      continue

    const saved = readSessionDraft(key)
    const entries = workingEntries()
    // Any destination revision, including an explicit clear, takes precedence.
    if (saved.text !== null || saved.plan !== null || entries.has(key) || pendingDrafts.has(key))
      continue

    if (!storeDraft(key, draft, scope, entries, { allowEmptyBackup: true })) {
      pendingDrafts.delete(key)
      return false
    }
  }

  return true
}

export function clearPendingWorkspaceDrafts() {
  pendingDrafts.clear()
  recoveryBackups.clear()
  working = undefined
}

export function activeWorkingDraftId() {
  return working?.id
}

export function activeWorkingDraftScope() {
  return working ? workspaceDraftStorageScope(working.scope) : undefined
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

export function workspaceSessionDraftTimestamp(key: string) {
  const { updatedAt } = readSessionDraft(key)
  if (updatedAt !== undefined && Number.isSafeInteger(updatedAt) && updatedAt >= 0)
    return updatedAt
}

export function stashAccountDrafts(accountId: string, installationId: string, { linkToWorkspace = false } = {}) {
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
      writeBatch(batchKey(snapshotPrefix, scope, id), entries, undefined, activeRecoveryBackupKeys())
      if (linkToWorkspace)
        restoreAccountDrafts(id, activeWorkingDraftId(), scope)

      return id
    }
  }
  catch {}
}

export function restoreAccountDrafts(id: string | undefined, workingId: string | undefined, scope: DraftScope) {
  try {
    reconcileWorkspaceDrafts()
    pruneDraftBatches()
    const savedBatch = validAccountDraftReturn(workingId) ? readBatch(batchKey(workingPrefix, scope, workingId)) : undefined
    const savedWorking = readEntries(workingPrefix, scope, workingId)
    const fallback = new Map(savedWorking)
    // Stashing from the live workspace must link the snapshot on the same
    // working record already referenced by that workspace's history entry.
    const owned = working?.id === workingId && working?.owned === true
    let inherited: Map<string, InheritedWorkingDraft[]> | undefined
    if (owned) {
      inherited = working?.inherited
    }
    else if (workingId) {
      inherited = new Map<string, InheritedWorkingDraft[]>()
      for (const entry of savedBatch?.inherited ?? [])
        inherited.set(entry.key, mergeInheritedWorkingDrafts(inherited.get(entry.key), [entry])!)
      for (const [entryKey, entry] of savedWorking) {
        const lineage = mergeInheritedWorkingDrafts(
          inherited.get(entryKey),
          entry.inherited,
          entry.rev ? [{ batchId: workingId, key: entryKey, rev: entry.rev }] : undefined,
        )
        if (lineage?.length)
          inherited.set(entryKey, lineage)
      }

      if (!inherited.size)
        inherited = undefined
    }

    working = fallback.size && workingId
      ? {
          scope,
          id: workingId,
          owned,
          inherited,
        }
      : undefined
    const snapshot = readEntries(snapshotPrefix, scope, id)
    for (const [key, draft] of snapshot) {
      const current = readDraftRecord(key, fallback)
      const winner = current.updatedAt === undefined || (draft.updatedAt ?? 0) > current.updatedAt ? draft : current
      if (id && !winner.sent && hasDraftContent(winner)) {
        const snapshots = mergeSnapshotEntries(winner.snapshots, draft.snapshots, [{ id, key }])
        if (winner !== fallback.get(key) || snapshots?.length !== winner.snapshots?.length)
          fallback.set(key, { ...winner, snapshots })
      }
    }

    const remaining = new Map<string, WorkspaceDraft>()
    for (const [key, draft] of fallback) {
      const entryInherited = mergeInheritedWorkingDrafts(
        draft.inherited,
        !owned ? inherited?.get(key) : undefined,
      )
      const sessionDraft: WorkspaceDraft = entryInherited?.length ? { ...draft, inherited: entryInherited } : draft
      try {
        const saved = readSessionDraft(key)
        if (saved.updatedAt === undefined || (sessionDraft.updatedAt ?? 0) > saved.updatedAt
          || (sessionDraft.updatedAt === saved.updatedAt
            && (sessionDraft.snapshots?.length !== saved.snapshots?.length
              || sessionDraft.inherited?.length !== saved.inherited?.length
              || sessionDraft.rev !== saved.rev))) {
          writeSessionDraft(key, sessionDraft)
          pendingDrafts.delete(key)
        }

        recoveryBackups.delete(key)
      }
      catch {
        remaining.set(key, draft)
        pendingDrafts.set(key, sessionDraft)
      }
    }

    // Reloading a history entry with the same linked drafts must not fork a
    // second working batch that could outlive Send in another history entry.
    const snapshotStorageKey = validAccountDraftReturn(id) ? batchKey(snapshotPrefix, scope, id) : undefined
    const workingStorageKey = !owned && validAccountDraftReturn(workingId) ? batchKey(workingPrefix, scope, workingId) : undefined
    const preserveKeys = [
      ...(snapshotStorageKey ? [snapshotStorageKey] : []),
      ...(workingStorageKey ? [workingStorageKey] : []),
    ]
    let persisted = true
    if (remaining.size !== savedWorking.size || [...remaining].some(([key, draft]) => draft !== savedWorking.get(key))) {
      try {
        writeWorkingDrafts(scope, remaining, [...new Set([...preserveKeys, ...activeRecoveryBackupKeys()])])
      }
      catch {
        persisted = false
      }
    }

    if (persisted) {
      for (const key of remaining.keys()) {
        pendingDrafts.delete(key)
        recoveryBackups.delete(key)
        removeSessionDraftFields(key)
      }
    }
    else if (preserveKeys.length) {
      for (const key of remaining.keys()) {
        const backups = recoveryBackups.get(key) ?? new Map<string, RecoveryBackup>()
        const snapDraft = snapshot.get(key)
        if (snapshotStorageKey && snapDraft) {
          backups.set(snapshotStorageKey, {
            storageKey: snapshotStorageKey,
            key,
            rev: snapDraft.rev,
            text: snapDraft.text,
            plan: snapDraft.plan,
            updatedAt: snapDraft.updatedAt,
          })
        }

        const workDraft = savedWorking.get(key)
        if (workingStorageKey && workDraft) {
          backups.set(workingStorageKey, {
            storageKey: workingStorageKey,
            key,
            rev: workDraft.rev,
            text: workDraft.text,
            plan: workDraft.plan,
            updatedAt: workDraft.updatedAt,
          })
        }

        if (backups.size)
          recoveryBackups.set(key, backups)
      }
    }

    return persisted
  }
  catch { return false }
}

function conversationDraftTarget(key: string) {
  const raw = key.slice(draftPrefix.length)
  const parts = raw.split(':')
  const target = parts[0] === 'account' || parts[0] === 'local' ? parts.slice(3) : parts
  if (target.length === 2 && target[1])
    return target
}

function conversationDraftMatches(key: string, { installationId, ids }: DeletedConversation) {
  const target = key.startsWith(draftPrefix) && conversationDraftTarget(key)
  return !!target && target[0] === encodeURIComponent(installationId) && ids.some(id => target[1] === encodeURIComponent(id))
}

function legacySessionDraft(key: string) {
  const scope = key.slice(draftPrefix.length)
  return !scope.startsWith('account:') && !scope.startsWith('local:')
}

export function legacyDraftsRevoked() {
  if (logoutCookies().some(cookie => cookie.startsWith(logoutCookiePrefix)))
    return true
  try {
    return storageKeys(localStorage).some(key => key.startsWith(generationPrefix))
  }
  catch { return false }
}

function storedTombstones(prune = false, keepKey?: string) {
  const tombstones: { key: string, draft: DraftTombstone }[] = []
  try {
    for (const key of storageKeys(localStorage)) {
      if (!key.startsWith(deletionPrefix) || key === keepKey)
        continue

      let draft: DraftTombstone | undefined
      try {
        draft = JSON.parse(localStorage.getItem(key) || 'null')
      }
      catch {}

      if (draft && draft.expiresAt > Date.now() && typeof draft.installationId === 'string' && Array.isArray(draft.ids))
        tombstones.push({ key, draft })
      else if (prune)
        localStorage.removeItem(key)
    }

    if (prune && tombstones.length > maxTombstones) {
      tombstones.sort((a, b) => b.draft.expiresAt - a.draft.expiresAt)
      for (const { key } of tombstones.splice(maxTombstones))
        localStorage.removeItem(key)
    }
  }
  catch {}

  return tombstones
}

function deletedConversations(prune = false) {
  return storedTombstones(prune).map(({ draft }) => draft)
}

function updateDraftBatch(
  key: string,
  matches: (key: string, draft: WorkspaceDraft) => boolean,
  replace?: (draft: WorkspaceDraft) => WorkspaceDraft,
) {
  const batch = readBatch(key)
  if (!batch)
    return

  let changed = false
  const entries = batch.entries.flatMap((entry) => {
    if (!Array.isArray(entry) || !matches(entry[0], entry[1]))
      return [entry]

    changed = true
    return replace ? [[entry[0], replace(entry[1])]] : []
  })
  if (entries.length === 0)
    localStorage.removeItem(key)
  else if (changed)
    localStorage.setItem(key, JSON.stringify({ ...batch, entries }))
}

function updateSnapshotEntries(
  scope: DraftScope,
  entries: SnapshotEntry[] | undefined,
  replace?: (draft: WorkspaceDraft) => WorkspaceDraft,
  revision?: WorkspaceDraft,
) {
  const prefix = workspaceDraftPrefix(scope)
  for (const { id, key } of entries ?? []) {
    if (validAccountDraftReturn(id) && key.startsWith(prefix)) {
      try {
        updateDraftBatch(batchKey(snapshotPrefix, scope, id), (candidate, draft) =>
          candidate === key && (!revision || (draft?.text === revision.text && (draft.plan === 'true') === (revision.plan === 'true'))), replace)
      }
      catch {}
    }
  }
}

function removeDraftBatchEntries(matches: (key: string) => boolean) {
  try {
    for (const key of storageKeys(localStorage)) {
      if (isDraftBatchKey(key))
        updateDraftBatch(key, matches)
    }
  }
  catch {}
}

function removeTransferDrafts(key: string, matches: (key: string) => boolean) {
  const batch = JSON.parse(localStorage.getItem(key) || 'null')
  if (!batch)
    return

  const drafts = Object.entries(batch.drafts ?? {})
  const remaining = drafts.filter(([field]) => !matches(field.endsWith(':plan') ? field.slice(0, -5) : field))
  const chat = typeof batch.legacyDraft?.path === 'string'
    ? /^\/chats\/([^/?#]+)\/?$/.exec(batch.legacyDraft.path)?.[1]
    : undefined
  const deletedLegacy = chat && typeof batch.id === 'string' && matches(legacyWorkspaceDraftPrefix(batch.id) + chat)
  const legacyDraft = deletedLegacy ? undefined : batch.legacyDraft

  if (!remaining.length && !legacyDraft && !batch.conversationText) {
    localStorage.removeItem(key)
  }
  else if (remaining.length !== drafts.length || deletedLegacy) {
    const timestamps = batch.timestamps && Object.fromEntries(Object.entries(batch.timestamps).filter(([draftKey]) => !matches(draftKey)))
    localStorage.setItem(key, JSON.stringify({
      ...batch,
      drafts: Object.fromEntries(remaining),
      timestamps,
      legacyDraft,
    }))
  }
}

function legacyHandoffTarget(path: unknown): { installation?: string, chatId: string } | undefined {
  if (typeof path !== 'string')
    return undefined
  const match = /^(?:\/installations\/([\w-]+))?\/chats\/([^/?#]+)\/?$/.exec(path)
  return match?.[2] ? { installation: match[1], chatId: match[2] } : undefined
}

function legacyHandoffMatchesInstallation(
  target: { installation?: string },
  installationId: string,
  installationSlug?: string,
) {
  if (target.installation) {
    return target.installation === installationId
      || (!!installationSlug && target.installation === installationSlug)
  }

  return typeof window === 'undefined' || !/^\/installations\//.test(window.location.pathname)
}

export function isDeletedConversationPath(path: string, installationId?: string, installationSlug?: string) {
  const target = legacyHandoffTarget(path)
  if (!target)
    return false
  return deletedConversations(true).some((deleted) => {
    if (target.installation) {
      const matchesTarget = target.installation === deleted.installationId
        || (!!deleted.installationSlug && target.installation === deleted.installationSlug)
        || (!!installationId && !!installationSlug && deleted.installationId === installationId && target.installation === installationSlug)
      if (!matchesTarget)
        return false
    }
    else if (installationId && deleted.installationId !== installationId) {
      return false
    }

    return deleted.ids.some(id => target.chatId === id || target.chatId === encodeURIComponent(id))
  })
}

function removeDeletedLegacyHandoffs(deleted: DeletedConversation) {
  const matchesId = (chatId: string) => deleted.ids.some(id => chatId === id || chatId === encodeURIComponent(id))
  for (const storageName of ['sessionStorage', 'localStorage'] as const) {
    try {
      const storage = globalThis[storageName]
      for (const key of storageKeys(storage)) {
        if (key !== legacyHandoffKey && !key.startsWith(legacyHandoffPrefix))
          continue
        try {
          const saved = JSON.parse(storage.getItem(key) || 'null')
          const target = legacyHandoffTarget(saved?.path)
          if (target && legacyHandoffMatchesInstallation(target, deleted.installationId, deleted.installationSlug) && matchesId(target.chatId))
            storage.removeItem(key)
        }
        catch {}
      }
    }
    catch {}
  }
}

function clearDrafts(matches: (key: string) => boolean, matchesScope?: (scope: string) => boolean, deleted?: DeletedConversation) {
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
        try {
          removeTransferDrafts(key, matches)
        }
        catch {}
      }
    }
  }
  catch {}

  if (!matchesScope)
    removeDraftBatchEntries(matches)
  if (deleted)
    removeDeletedLegacyHandoffs(deleted)

  for (const listener of cleanupListeners)
    listener(matches)
}

function revokedScope(scope: string) {
  const [kind, account, generation] = scope.split(':')
  if (kind !== 'account' || !account)
    return false
  try {
    return generation !== accountGeneration(decodeURIComponent(account))
  }
  catch { return true }
}

export function reconcileWorkspaceDrafts() {
  const revokeLegacy = legacyDraftsRevoked()
  clearDrafts(key => revokedScope(key.slice(draftPrefix.length)) || (revokeLegacy && legacySessionDraft(key)), revokedScope)
  const deleted = deletedConversations(true)
  if (deleted.length) {
    clearDrafts(key => deleted.some(conversation => conversationDraftMatches(key, conversation)))
    for (const conversation of deleted)
      removeDeletedLegacyHandoffs(conversation)
  }
}

function storedBatchDraftKeys(scope: DraftScope) {
  const keys: string[] = []
  const scopePrefix = workspaceDraftStorageScope(scope)
  const draftScopePrefix = workspaceDraftPrefix(scope)
  const legacyScopePrefix = legacyWorkspaceDraftPrefix(scope.installationId)
  try {
    for (const storageKey of storageKeys(localStorage)) {
      if (storageKey.startsWith(snapshotPrefix + scopePrefix) || storageKey.startsWith(workingPrefix + scopePrefix)) {
        const batch = readBatch(storageKey)
        if (!batch || batch.expiresAt <= Date.now())
          continue
        for (const entry of batch.entries) {
          if (Array.isArray(entry) && typeof entry[0] === 'string' && entry[0].startsWith(draftScopePrefix))
            keys.push(entry[0])
        }
      }
      else if (storageKey.startsWith(transferPrefix + scopePrefix)) {
        try {
          const batch = JSON.parse(localStorage.getItem(storageKey) || 'null')
          if (!batch || (typeof batch.expiresAt === 'number' && batch.expiresAt <= Date.now()))
            continue
          for (const field of Object.keys(batch.drafts ?? {})) {
            const key = field.endsWith(':plan') ? field.slice(0, -5) : field
            if (key.startsWith(draftScopePrefix) || key.startsWith(legacyScopePrefix))
              keys.push(key)
          }

          const legacyChat = typeof batch.legacyDraft?.path === 'string'
            ? /^\/chats\/([^/?#]+)\/?$/.exec(batch.legacyDraft.path)?.[1]
            : undefined
          if (legacyChat)
            keys.push(`${draftScopePrefix}${legacyChat}`)
        }
        catch {}
      }
    }
  }
  catch {}

  for (const storageName of ['sessionStorage', 'localStorage'] as const) {
    try {
      const storage = globalThis[storageName]
      for (const storageKey of storageKeys(storage)) {
        if (storageKey !== legacyHandoffKey && !storageKey.startsWith(legacyHandoffPrefix))
          continue
        try {
          const saved = JSON.parse(storage.getItem(storageKey) || 'null')
          if (!saved || !(saved.expiresAt > Date.now()))
            continue
          const target = legacyHandoffTarget(saved.path)
          if (target && legacyHandoffMatchesInstallation(target, scope.installationId, scope.installationSlug))
            keys.push(`${draftScopePrefix}${target.chatId}`)
        }
        catch {}
      }
    }
    catch {}
  }

  return keys
}

export async function reconcileMissingConversationDrafts(
  scope: DraftScope,
  chats: readonly { id: string, slug?: string | null }[],
  confirmDeleted: (id: string) => Promise<boolean>,
  signal: AbortSignal,
) {
  const prefix = workspaceDraftPrefix(scope)
  const legacyPrefix = legacyWorkspaceDraftPrefix(scope.installationId)
  const listed = new Set(chats.flatMap(({ id, slug }) => slug ? [id, slug] : [id]))
  const absent = new Set<string>()
  for (const key of [...sessionDraftKeys(), ...pendingDrafts.keys(), ...workingEntries().keys(), ...storedBatchDraftKeys(scope)]) {
    if (!key.startsWith(prefix) && !key.startsWith(legacyPrefix))
      continue

    const target = conversationDraftTarget(key)
    // Both UUIDs and the readable slugs are URL path segments. A new draft
    // has an agent and project in its key instead of a conversation target.
    const id = target?.[1]
    if (id && /^[\w-]+$/.test(id) && !listed.has(id))
      absent.add(id)
  }

  for (const id of absent) {
    if (signal.aborted || revokedScope(workspaceDraftStorageScope(scope)))
      return

    if (await confirmDeleted(id) && !signal.aborted && !revokedScope(workspaceDraftStorageScope(scope))) {
      applyCleanup({
        deleted: {
          installationId: scope.installationId,
          ...(scope.installationSlug ? { installationSlug: scope.installationSlug } : {}),
          ids: [id],
        },
      })
    }
  }
}

function applyCleanup(cleanup: DraftCleanup) {
  if ('deleted' in cleanup) {
    clearDrafts(key => conversationDraftMatches(key, cleanup.deleted), undefined, cleanup.deleted)
  }
  else {
    const prefix = accountPrefix(cleanup.accountId)
    clearDrafts(key => legacySessionDraft(key) || (!!cleanup.accountId && key.startsWith(draftPrefix + prefix)), scope => !!cleanup.accountId && scope.startsWith(prefix))
  }
}

export function listenForDraftCleanup() {
  if (typeof BroadcastChannel !== 'undefined') {
    channel = new BroadcastChannel('cairn-draft-cleanup')
    channel.onmessage = event => applyCleanup(event.data)
  }

  globalThis.window?.addEventListener('storage', (event) => {
    if (event.storageArea === localStorage && (event.key === null || event.key.startsWith(generationPrefix) || event.key.startsWith(deletionPrefix)))
      reconcileWorkspaceDrafts()
  })
}

export function onDraftCleanup(listener: (matches: (key: string) => boolean) => void) {
  cleanupListeners.add(listener)
  return () => {
    cleanupListeners.delete(listener)
  }
}

export function forgetConversationDrafts(installationId: string, chatId: string, slug?: string | null, installationSlug?: string) {
  const cleanup = {
    deleted: {
      installationId,
      ...(installationSlug ? { installationSlug } : {}),
      ids: slug ? [chatId, slug] : [chatId],
    },
  }
  applyCleanup(cleanup)
  try {
    const key = `${deletionPrefix + encodeURIComponent(installationId)}:${encodeURIComponent(chatId)}`
    writeWithDraftEviction(key, JSON.stringify({ ...cleanup.deleted, expiresAt: Date.now() + lifetime }), { evictTombstones: true })
    deletedConversations(true)
  }
  catch {}

  channel?.postMessage(cleanup)
}

export function forgetAccountDrafts(accountId: string) {
  const cleanup = { accountId }
  applyCleanup(cleanup)
  channel?.postMessage(cleanup)
}

export interface DraftGenerationChange {
  accountId: string
  before: number
  after: number
}

export function forgetUnauthenticatedWorkspaceDrafts(accountId?: string, beaconOrigin?: string) {
  const accounts = new Set(accountId ? [accountId] : [])

  function collect(scope: string) {
    const [kind, owner] = scope.split(':')
    if (kind === 'account' && owner && !revokedScope(scope)) {
      try {
        accounts.add(decodeURIComponent(owner))
      }
      catch {}
    }
  }

  const sessionKeys = [...sessionDraftKeys(), ...pendingDrafts.keys()]
  for (const key of sessionKeys)
    collect(key.slice(draftPrefix.length))

  try {
    collect(localStorage.getItem(accountSessionKey) ?? '')
    localStorage.removeItem(accountSessionKey)
    for (const key of storageKeys(localStorage)) {
      if (isDraftBatchKey(key) || key.startsWith(transferPrefix)) {
        collect(key.slice(key.indexOf(':') + 1))
      }
      else if (key.startsWith('cairn-current-installation:')) {
        // Account pages opened before this client recorded the draft session
        // can still invalidate first-generation drafts on installation origins.
        const owner = key.slice('cairn-current-installation:'.length)
        if (owner && accountGeneration(owner) === '-')
          accounts.add(owner)
      }
    }
  }
  catch {}

  if (!accounts.size && sessionKeys.some(legacySessionDraft))
    rotateDraftGeneration('')
  const changes: DraftGenerationChange[] = []
  for (const owner of accounts) {
    const before = Number(accountGeneration(owner)) || 0
    rotateDraftGeneration(owner, beaconOrigin)
    changes.push({ accountId: owner, before, after: Number(accountGeneration(owner)) || 0 })
  }

  // Old Account snapshots and transfer mailboxes used the opaque ID alone.
  const beaconDraftScope = (scope: string) => !scope.startsWith('local:')
  clearDrafts(key => beaconDraftScope(key.slice(draftPrefix.length)), beaconDraftScope)
  for (const owner of accounts)
    channel?.postMessage({ accountId: owner })

  return changes
}
