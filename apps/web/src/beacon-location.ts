import { legacyDraftHandoffId, legacyDraftHandoffParam } from './legacy-draft-location'
import { settingsPage } from './settings-paths'
import {
  accountDraftReturnParam,
  activeAccountDraftReturnId,
  stashAccountDrafts,
  validAccountDraftReturn,
} from './workspace-drafts'

// Server-injected configuration avoids assuming a production hostname in the browser.
const root = typeof document !== 'undefined' ? document.getElementById('app') : null
export const beaconOrigin = root?.getAttribute?.('data-beacon-origin') || (typeof window !== 'undefined' ? window.location?.origin || '' : '')
export const installationSubdomains = root?.getAttribute?.('data-beacon-subdomains') === 'true'
export const installationHost = (() => {
  if (!installationSubdomains || typeof window === 'undefined')
    return ''
  const central = new URL(beaconOrigin)
  const suffix = `.${central.hostname}`
  const host = window.location.hostname
  if (!host.endsWith(suffix) || window.location.port !== central.port)
    return ''
  const slug = host.slice(0, -suffix.length)
  return /^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(slug) ? slug : ''
})()
export const centralAccount = !installationHost

export function installationUrl(slug: string, path = '/') {
  const url = new URL(beaconOrigin)
  if (installationSubdomains) {
    url.hostname = `${slug}.${url.hostname}`
    const destination = new URL(path, url)
    if (destination.origin !== url.origin || destination.username || destination.password)
      throw new Error('Invalid installation path')
    return destination.href
  }

  return new URL(`/installations/${encodeURIComponent(slug)}${path}`, url).href
}

export const workspaceReturnParam = 'cairn_workspace_return'
export const workspaceKeyboardReturnParam = 'cairn_workspace_keyboard'
export const workspaceKeyboardDestination = 'destination'
export const accountKeyboardFocusParam = 'cairn_account_focus'
const workspaceReturnStoragePrefix = 'cairn-workspace-return:'
let lastWorkspacePath = '/'

export function accountSettingsLocation(keyboard: boolean) {
  return {
    path: '/settings/account',
    query: keyboard ? { [accountKeyboardFocusParam]: '1' } : {},
  }
}

export function markWorkspaceKeyboardReturn(destination: URL) {
  destination.searchParams.set(workspaceKeyboardReturnParam, '1')
}

export function isWorkspaceKeyboardReturn(value: unknown) {
  return value === '1'
}

function workspaceReturnStorageKey(accountId?: string, installationId?: string) {
  return `${workspaceReturnStoragePrefix}${accountId || 'local'}:${installationId || 'local'}`
}

const workspaceSelectors = new Set(['agent', 'bookmark', 'instance', 'mission', 'project', 'question', 'rule', 'section', 'source', 'task'])

/** Return links can cross origins and appear in request logs. Keep only navigation state. */
export function sanitizeWorkspaceReturnUrl(url: URL) {
  const safe = new URL(url)
  for (const [key, value] of url.searchParams) {
    const selector = workspaceSelectors.has(key) && /^[\w-]+$/.test(value)
    const flag = (key === 'schedule' || key === 'oauthSettings') && value === '1'
    if (!selector && !flag)
      safe.searchParams.delete(key, value)
  }

  if (!/^#[\w-]+$/.test(safe.hash))
    safe.hash = ''
  return safe
}

function sanitizedPath(url: URL) {
  const safe = sanitizeWorkspaceReturnUrl(url)
  return `${safe.pathname}${safe.search}${safe.hash}`
}

function normalizeWorkspacePath(path: string | null | undefined): string | undefined {
  if (!path || !path.startsWith('/') || path.startsWith('//'))
    return undefined
  try {
    const origin = typeof window !== 'undefined' ? window.location.origin : 'https://cairn.invalid'
    const parsed = new URL(path, origin)
    if (parsed.origin !== origin || parsed.username || parsed.password || settingsPage(parsed.pathname))
      return undefined
    return sanitizedPath(parsed)
  }
  catch {
    return undefined
  }
}

export function rememberWorkspacePath(path: string, accountId?: string, installationId?: string) {
  const safe = normalizeWorkspacePath(path) ?? '/'
  lastWorkspacePath = safe
  try {
    sessionStorage.setItem(workspaceReturnStorageKey(accountId, installationId), safe)
    clearWorkspaceReturnFallback()
    return true
  }
  catch {}

  try {
    const state = window.history.state
    window.history.replaceState({
      ...(state && typeof state === 'object' ? state : {}),
      cairnWorkspaceReturn: {
        accountId: accountId || 'local',
        installationId: installationId || 'local',
        path: safe,
      },
    }, '')
  }
  catch {}

  return false
}

export function storedWorkspacePath(accountId?: string, installationId?: string): string | undefined {
  try {
    const entry = window.history.state?.cairnWorkspaceReturn
    if (entry?.accountId === (accountId || 'local') && entry.installationId === (installationId || 'local') && typeof entry.path === 'string')
      return normalizeWorkspacePath(entry.path)
  }
  catch {}

  try {
    return normalizeWorkspacePath(sessionStorage.getItem(workspaceReturnStorageKey(accountId, installationId)))
  }
  catch {}
}

export function clearStoredWorkspacePath(accountId?: string, installationId?: string) {
  lastWorkspacePath = '/'
  try {
    sessionStorage.removeItem(workspaceReturnStorageKey(accountId, installationId))
  }
  catch {}

  clearWorkspaceReturnFallback()
}

function clearWorkspaceReturnFallback() {
  try {
    const state = window.history.state
    if (state && typeof state === 'object' && 'cairnWorkspaceReturn' in state) {
      const { cairnWorkspaceReturn, ...rest } = state
      window.history.replaceState(rest, '')
    }
  }
  catch {}
}

export function consumeWorkspaceReturnPath(): string | undefined {
  if (typeof window === 'undefined')
    return undefined
  const url = new URL(window.location.href)
  const raw = url.searchParams.get(workspaceReturnParam)
  if (!raw)
    return undefined
  try {
    const parsed = new URL(raw, window.location.origin)
    if (parsed.origin !== window.location.origin || parsed.username || parsed.password || settingsPage(parsed.pathname))
      return undefined
    return sanitizedPath(parsed)
  }
  catch {
    return undefined
  }
}

export function installationReturnPath(slug: string, candidate: string | null): string | undefined {
  if (!candidate)
    return undefined
  try {
    const expectedOrigin = new URL(installationUrl(slug)).origin
    const parsed = new URL(candidate, beaconOrigin)
    if (parsed.origin !== expectedOrigin || parsed.username || parsed.password)
      return undefined
    return sanitizedPath(parsed)
  }
  catch {
    return undefined
  }
}

export function forwardWorkspaceReturn(destination: URL, slug: string): URL {
  const params = new URL(window.location.href).searchParams
  if (settingsPage(destination.pathname)) {
    const returnPath = installationReturnPath(slug, params.get('workspace_return') ?? params.get('return_to'))
      ?? normalizeWorkspacePath(destination.searchParams.get(workspaceReturnParam))
    destination.searchParams.delete(workspaceReturnParam)
    if (returnPath && !settingsPage(new URL(returnPath, destination.origin).pathname))
      destination.searchParams.set(workspaceReturnParam, returnPath)
  }

  const draftReturn = params.get(accountDraftReturnParam)
  if (installationSubdomains && destination.origin === new URL(installationUrl(slug)).origin && validAccountDraftReturn(draftReturn))
    destination.searchParams.set(accountDraftReturnParam, draftReturn)
  return destination
}

export function accountSettingsUrl(slug: string, confirm = false, accountId?: string, installationId?: string, keyboard = false) {
  const url = new URL(`/installations/${encodeURIComponent(slug)}/settings/account`, beaconOrigin)
  const current = new URL(window.location.href)
  url.searchParams.set('return_to', current.pathname === '/settings/account' ? installationUrl(slug, '/settings') : sanitizeWorkspaceReturnUrl(current).href)
  const returnTarget = lastWorkspacePath !== '/' ? lastWorkspacePath : (storedWorkspacePath(accountId, installationId) ?? '/')
  url.searchParams.set('workspace_return', installationUrl(slug, returnTarget))
  if (installationHost === slug && accountId && installationId) {
    const draftReturn = stashAccountDrafts(accountId, installationId, { linkToWorkspace: true })
      ?? activeAccountDraftReturnId({ accountId, installationId })
    if (draftReturn) {
      url.searchParams.set(accountDraftReturnParam, draftReturn)
      try {
        // Browser Back can reload this entry without following the Account return link.
        // WebKit can also reload it without the serialized history state.
        current.searchParams.set(accountDraftReturnParam, draftReturn)
        window.history.replaceState({ ...window.history.state, cairnDraftReturnId: draftReturn }, '', current.href)
      }
      catch {}
    }
  }

  if (confirm)
    url.searchParams.set('confirm_identity', '1')
  if (keyboard)
    url.searchParams.set(accountKeyboardFocusParam, '1')
  return url.href
}

export function workspaceReturn(value: string | null, installations: Array<{ id: string, slug?: string }>) {
  if (!value)
    return undefined
  try {
    const url = new URL(value, beaconOrigin)
    if (url.username || url.password)
      return undefined
    const central = new URL(beaconOrigin)
    if (url.origin === central.origin) {
      const key = /^\/installations\/([\w-]+)(?:\/|$)/.exec(url.pathname)?.[1]
      return key && installations.some(item => item.id === key || item.slug === key) ? sanitizeWorkspaceReturnUrl(url).href : undefined
    }

    if (!installationSubdomains || !installations.some(item => item.slug && new URL(installationUrl(item.slug)).origin === url.origin))
      return

    const safe = sanitizeWorkspaceReturnUrl(url)
    const legacyHandoff = legacyDraftHandoffId(url)
    if (legacyHandoff)
      safe.searchParams.set(legacyDraftHandoffParam, legacyHandoff)
    return safe.href
  }
  catch { return undefined }
}

export function accountWorkspaceDestination(
  installation: { slug?: string } | null,
  installations: Array<{ id: string, slug?: string }>,
  workspace: string | null,
  returnTo: string | null,
  draftReturn: string | null = null,
) {
  const destination = workspaceReturn(workspace, installations)
    ?? workspaceReturn(returnTo, installations)
    ?? (installation?.slug ? installationUrl(installation.slug) : undefined)
  if (!destination || !installation?.slug || !validAccountDraftReturn(draftReturn))
    return destination

  const target = new URL(destination)
  const home = new URL(installationUrl(installation.slug))
  if (target.origin === home.origin && target.pathname.startsWith(home.pathname))
    target.searchParams.set(accountDraftReturnParam, draftReturn)
  return target.href
}

export function captureAccountDraftReturn() {
  const url = new URL(window.location.href)
  if (!installationHost && (installationSubdomains || !/^\/installations\/[\w-]+(?:\/|$)/.test(url.pathname)))
    return

  // The Account route carries the snapshot for the outgoing link.
  if (url.pathname.endsWith('/settings/account'))
    return

  const urlId = url.searchParams.get(accountDraftReturnParam)
  const state = window.history.state
  const historyId = state?.cairnDraftReturnId
  const id = validAccountDraftReturn(urlId) ? urlId : validAccountDraftReturn(historyId) ? historyId : undefined
  if (urlId !== null) {
    url.searchParams.delete(accountDraftReturnParam)
    window.history.replaceState(state, '', url.href)
  }

  return id
}

export function rememberAccountDraftReturn(id?: string) {
  try {
    if (window.history.state?.cairnDraftReturnId !== id)
      window.history.replaceState({ ...window.history.state, cairnDraftReturnId: id }, '')
  }
  catch {}
}

export function sharedPreference(name: string) {
  const prefix = `${encodeURIComponent(name)}=`
  const value = document.cookie.split(';').map(part => part.trim()).find(part => part.startsWith(prefix))?.slice(prefix.length)
  try {
    return value ? decodeURIComponent(value) : undefined
  }
  catch { return undefined }
}

export function rememberPreference(name: string, value: string) {
  if (!installationSubdomains)
    return
  const root = new URL(beaconOrigin)
  const secure = root.protocol === 'https:' ? '; Secure' : ''
  document.cookie = `${encodeURIComponent(name)}=${encodeURIComponent(value)}; Domain=${root.hostname}; Path=/; SameSite=Lax; Max-Age=31536000${secure}`
}

const workingDraftWindowPrefix = 'cairn-working-drafts:'

function readTabWorkingDrafts(): Record<string, string> | undefined {
  try {
    if (typeof window === 'undefined')
      return undefined
    const raw = window.name || ''
    if (!raw)
      return {}
    if (!raw.startsWith(workingDraftWindowPrefix))
      return undefined
    const parsed = JSON.parse(raw.slice(workingDraftWindowPrefix.length))
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed))
      return {}
    const result: Record<string, string> = {}
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === 'string' && validAccountDraftReturn(value))
        result[key] = value
    }

    return result
  }
  catch {
    return undefined
  }
}

function writeTabWorkingDrafts(map: Record<string, string>) {
  try {
    if (typeof window === 'undefined')
      return
    const current = window.name || ''
    if (current && !current.startsWith(workingDraftWindowPrefix))
      return
    const entries = Object.entries(map).slice(-16)
    window.name = entries.length ? workingDraftWindowPrefix + JSON.stringify(Object.fromEntries(entries)) : ''
  }
  catch {}
}

export function tabWorkingDraftId(scopeKey: string): string | undefined {
  return readTabWorkingDrafts()?.[scopeKey]
}

export function rememberTabWorkingDraft(scopeKey: string, id: string | undefined) {
  const map = readTabWorkingDrafts()
  if (!map)
    return
  if (id && validAccountDraftReturn(id)) {
    delete map[scopeKey]
    map[scopeKey] = id
  }
  else {
    delete map[scopeKey]
  }

  writeTabWorkingDrafts(map)
}

export function clearTabWorkingDrafts() {
  writeTabWorkingDrafts({})
}

export function rememberWorkingDraft(id: string | undefined, scopeKey?: string) {
  try {
    if (window.history.state?.cairnWorkingDraftId !== id)
      window.history.replaceState({ ...window.history.state, cairnWorkingDraftId: id }, '')
  }
  catch {}

  if (scopeKey)
    rememberTabWorkingDraft(scopeKey, id)
}
