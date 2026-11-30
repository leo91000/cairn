import type { McpView } from '../../../packages/contracts/mcp'
import { beginMcpConnection } from '../../../packages/contracts/generated/beginMcpConnection'
import { testMcp } from '../../../packages/contracts/generated/testMcp'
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

export class MissingRevisionTest extends Error {
  constructor() {
    super('Connection saved. Select Test to check it on this installation.')
  }
}

/** Previous managers omit signedIn and use the original direct action routes. */
export function mcpActionRevision(connection: Pick<McpView, 'signedIn' | 'revision'>) {
  return connection.signedIn == null ? undefined : connection.revision
}

/** Where providers send people back after OAuth: one URL per installation. */
export function mcpCallbackUrl() {
  return state.mcps.find(item => item.callbackUrl)?.callbackUrl
    ?? (state.installationId
      ? `${beaconOrigin}/installations/${encodeURIComponent(state.installationId)}/mcps/callback`
      : '')
}

/** Tests a connection, refreshes the list and says what it found. */
export async function testConnection(id: string, revision?: number): Promise<McpView> {
  const installation = state.installationId
  const account = state.accountId
  let result: McpView
  try {
    result = revision === undefined
      ? await testMcp(api, { id })
      : await testMcpAtRevision(api, { id, revision })
  }
  catch (error) {
    if (revision !== undefined && error instanceof ApiError && error.status === 404 && error.message === 'Not found')
      throw new MissingRevisionTest()
    throw error
  }

  if (state.installationId === installation && state.accountId === account
    && state.authenticated && state.installationRole === 'owner' && !state.signingOut) {
    if (result.id === id)
      rememberMcpView(result)
    else
      fenceMcpRefresh()
  }

  try {
    await refreshMcps()
  }
  catch (error) {
    if (revision === undefined || (error instanceof Error && error.name === 'AbortError'))
      throw error
  }

  notify(result.state === 'connected' ? `${result.tools.length} ${result.tools.length === 1 ? 'tool' : 'tools'} available` : result.error || 'Connection failed')
  return result
}

/** Leaves for the provider's sign-in page; the callback returns to this connection. */
export async function signIn(id: string, revision?: number) {
  let result
  try {
    result = await beginMcpConnection(api, { id, native: false, ...(revision === undefined ? {} : { revision }) })
  }
  catch (error) {
    if (revision !== undefined && error instanceof ApiError && error.status === 400 && error.message.startsWith('unknown field `revision`'))
      throw new Error('Connection saved. Select Sign in from the connection page.')
    throw error
  }

  fenceMcpRefresh()
  const item = state.mcps.find(entry => entry.id === id)
  if (item)
    item.state = 'needs-auth'
  redirect(result.url)
}

export const oauthMessages: Record<string, string> = {
  connected: 'MCP connected',
  denied: 'Authorization was cancelled',
  failed: 'Authorization failed. Review the connection and try again.',
  expired: 'Authorization expired. Connect again from this page.',
}
