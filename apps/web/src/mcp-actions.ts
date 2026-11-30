import type { McpView } from '../../../packages/contracts/mcp'
import { beginMcpConnection } from '../../../packages/contracts/generated/beginMcpConnection'
import { testMcp } from '../../../packages/contracts/generated/testMcp'
import { testMcpAtRevision } from '../../../packages/contracts/generated/testMcpAtRevision'
import {
  api,
  notify,
  redirect,
  refreshMcps,
  state,
} from './api'
import { beaconOrigin } from './beacon-location'

const OAUTH_RETURN = 'cairn.mcp.oauth-return'

/** Where providers send people back after OAuth: one URL per installation. */
export function mcpCallbackUrl() {
  return state.mcps.find(item => item.callbackUrl)?.callbackUrl
    ?? (state.installationId
      ? `${beaconOrigin}/installations/${encodeURIComponent(state.installationId)}/mcps/callback`
      : '')
}

/** Tests a connection, refreshes the list and says what it found. */
export async function testConnection(id: string, revision?: number): Promise<McpView> {
  const result = revision === undefined
    ? await testMcp(api, { id })
    : await testMcpAtRevision(api, { id, revision })
  await refreshMcps()
  notify(result.state === 'connected' ? `${result.tools.length} ${result.tools.length === 1 ? 'tool' : 'tools'} available` : result.error || 'Connection failed')
  return result
}

/** Leaves for the provider's sign-in page; the callback returns to this connection. */
export async function signIn(id: string) {
  const result = await beginMcpConnection(api, { id, native: false })
  const item = state.mcps.find(entry => entry.id === id)
  if (item)
    item.state = 'needs-auth'
  try {
    sessionStorage.setItem(OAUTH_RETURN, id)
  }
  catch {}

  redirect(result.url)
}

/** The connection whose sign-in just completed in this tab, once. */
export function takeOAuthReturn() {
  try {
    const id = sessionStorage.getItem(OAUTH_RETURN)
    sessionStorage.removeItem(OAUTH_RETURN)
    return id
  }
  catch {
    return null
  }
}

export const oauthMessages: Record<string, string> = {
  connected: 'MCP connected',
  denied: 'Authorization was cancelled',
  failed: 'Authorization failed. Review the connection and try again.',
  expired: 'Authorization expired. Connect again from this page.',
}
