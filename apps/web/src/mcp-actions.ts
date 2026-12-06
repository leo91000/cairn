import type { McpInput, McpView } from '../../../packages/contracts/mcp'
import { onBeforeUnmount, watch } from 'vue'
import { useRouter } from 'vue-router'
import { beginMcpConnection } from '../../../packages/contracts/generated/beginMcpConnection'
import { testMcpAtRevision } from '../../../packages/contracts/generated/testMcpAtRevision'
import {
  api,
  ApiError,
  fenceMcpRefresh,
  notify,
  redirect,
  refreshMcps,
  rememberMcpView,
  state,
} from './api'
import { beaconOrigin } from './beacon-location'

export interface PendingMcpCreate {
  endpoint: string
  input: McpInput & { creationId: string }
  rejected?: boolean
}

const uncheckedCreates = new Set<string>()
const pendingCreates = new Map<string, Map<string, PendingMcpCreate>>()

watch(() => [mcpCreateCheckKey(), state.authenticated, state.signingOut] as const, ([scope, authenticated, signingOut]) => {
  for (const key of pendingCreates.keys()) {
    if (!authenticated || signingOut || key !== scope)
      pendingCreates.delete(key)
  }
}, { flush: 'sync' })

export function pendingMcpCreates(scope: string) {
  let creates = pendingCreates.get(scope)
  if (!creates) {
    creates = new Map()
    pendingCreates.set(scope, creates)
  }

  return creates
}

export function mcpCreateCheckKey() {
  return `cairn:mcp-creation-check:${JSON.stringify([state.installationId, state.accountId])}`
}

export function captureMcpScope() {
  const key = mcpCreateCheckKey()
  const csrf = state.csrf
  return () => mcpCreateCheckKey() === key && state.csrf === csrf
    && state.authenticated && state.installationRole === 'owner' && !state.signingOut
}

export function useCurrentMcpPage() {
  const router = useRouter()
  const path = router.currentRoute.value.path
  let mounted = true
  onBeforeUnmount(() => mounted = false)
  return () => mounted && router.currentRoute.value.path === path
}

export function mcpCreateNeedsCheck(key: string) {
  if (uncheckedCreates.has(key))
    return true
  try {
    return sessionStorage.getItem(key) === '1'
  }
  catch {
    return false
  }
}

export function setMcpCreateNeedsCheck(key: string, value: boolean) {
  if (value)
    uncheckedCreates.add(key)
  else
    uncheckedCreates.delete(key)
  // Only a marker is saved. Unfinished request payloads stay in memory.
  try {
    if (value)
      sessionStorage.setItem(key, '1')
    else
      sessionStorage.removeItem(key)
  }
  catch {}
}

/** Where providers send people back after OAuth: one URL per installation. */
export function mcpCallbackUrl() {
  return state.mcps.find(item => item.callbackUrl)?.callbackUrl
    ?? (state.installationId
      ? `${beaconOrigin}/installations/${encodeURIComponent(state.installationId)}/mcps/callback`
      : '')
}

/** Tests a connection, refreshes the list and says what it found. */
export async function testConnection(id: string, revision: number): Promise<McpView> {
  const sameScope = captureMcpScope()
  let result: McpView
  try {
    result = await testMcpAtRevision(api, { id, revision })
  }
  catch (error) {
    if (sameScope() && error instanceof ApiError && error.status === 409)
      void refreshMcps().catch(() => {})
    throw error
  }

  if (!sameScope())
    return result
  if (result.id === id)
    rememberMcpView(result)
  else if (state.mcps.some(item => item.id === id))
    fenceMcpRefresh()

  try {
    await refreshMcps()
  }
  catch (error) {
    if (error instanceof Error && error.name === 'AbortError')
      throw error
  }

  if (!sameScope() || !state.mcps.some(item => item.id === id))
    return result
  notify(result.state === 'connected' ? `${result.tools.length} ${result.tools.length === 1 ? 'tool' : 'tools'} available` : result.error || 'Connection failed')
  return result
}

/** Leaves for the provider's sign-in page; the callback returns to this connection. */
export async function signIn(id: string, revision: number, stillOnPage: () => boolean) {
  const sameScope = captureMcpScope()
  const current = () => state.mcps.find(item => item.id === id)
  const original = current()
  let observed = !!original
  let invalidated = false
  const stop = watch([current, () => current()?.revision], ([item]) => {
    invalidated ||= item ? item.revision > revision : observed
    observed ||= !!item
  }, { immediate: true, flush: 'sync' })
  let result
  try {
    result = await beginMcpConnection(api, { id, native: false, revision })
  }
  catch (error) {
    if (sameScope())
      void refreshMcps().catch(() => {})
    throw error
  }
  finally {
    stop()
  }

  if (!sameScope())
    return false
  if (!stillOnPage() || invalidated) {
    void refreshMcps().catch(() => {})
    return false
  }

  const item = current()
  if (item && item === original && item.revision === revision) {
    fenceMcpRefresh()
    item.state = 'needs-auth'
  }

  redirect(result.url)
  return true
}

export const oauthMessages: Record<string, string> = {
  connected: 'MCP connected',
  denied: 'Authorization was cancelled',
  failed: 'Authorization failed. Review the connection and try again.',
  expired: 'Authorization expired. Connect again from this page.',
}
