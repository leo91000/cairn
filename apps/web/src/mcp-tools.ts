import type { Agent } from '../../../packages/contracts/generated/typescript/Agent'
import type { McpTool, McpView } from '../../../packages/contracts/mcp'
import { MAIN_AGENT_ID } from '../../../packages/contracts/constants'
import { relative } from './api'

// How the MCP pages read a connection: its state, its tools and the agents that may call it.
// Android follows the same rules (McpModel.kt).

/** What a tool says it does, from the server's annotations; null when it says nothing. */
export type ToolEffect = 'read' | 'write' | 'destructive'

export function toolEffect(tool: McpTool): ToolEffect | null {
  const hints = tool.annotations
  if (!hints || (hints.readOnlyHint === undefined && hints.destructiveHint === undefined))
    return null
  if (hints.readOnlyHint)
    return 'read'
  // MCP: a tool that is not read-only is destructive unless it says otherwise.
  return hints.destructiveHint === false ? 'write' : 'destructive'
}

export interface ToolGroup {
  key: string
  label: string
  tools: McpTool[]
}

function words(name: string) {
  return name.split(/[_\-.\s/]+/).filter(Boolean).map(part => part.toLowerCase())
}

function label(key: string) {
  return key ? key[0]!.toUpperCase() + key.slice(1) : 'Other'
}

/**
 * Groups a catalogue by the word after the prefix every tool shares (`acme_blog_get` and
 * `acme_blog_delete` make « Blog »). A family needs at least two tools.
 */
export function groupTools(tools: McpTool[]): ToolGroup[] {
  if (tools.length < 4)
    return [{ key: '', label: 'Tools', tools }]

  const split = tools.map(tool => words(tool.name))
  let shared = 0
  while (split.every(parts => parts.length > shared + 1 && parts[shared] === split[0]![shared]))
    shared++

  const groups = new Map<string, McpTool[]>()
  tools.forEach((tool, index) => {
    const key = split[index]![shared] ?? ''
    groups.set(key, [...(groups.get(key) ?? []), tool])
  })
  const other: McpTool[] = []
  const result: ToolGroup[] = []
  for (const [key, members] of groups) {
    if (!key || members.length < 2)
      other.push(...members)
    else
      result.push({ key, label: label(key), tools: members })
  }

  if (result.length < 2)
    return [{ key: '', label: 'Tools', tools }]
  result.sort((a, b) => a.label.localeCompare(b.label))
  if (other.length)
    result.push({ key: '', label: 'Other', tools: other })
  return result
}

/** The most tools a connection can enable one by one; « all tools » has no limit. */
export const MAX_PICKED_TOOLS = 500

/** Whether agents may call this tool, given the connection's selection. */
export function toolEnabled(connection: Pick<McpView, 'enabledTools'>, name: string) {
  return connection.enabledTools === null || connection.enabledTools.includes(name)
}

export function enabledToolCount(connection: Pick<McpView, 'enabledTools' | 'tools'>) {
  return connection.tools.filter(tool => toolEnabled(connection, tool.name)).length
}

export interface AgentAccess {
  agent: Agent
  /** Tools this agent may call; null for every tool the connection enables. */
  tools: string[] | null
  /** The main agent always reaches every connection. */
  fixed: boolean
}

export function agentsWithAccess(agents: Agent[], connection: Pick<McpView, 'id' | 'enabled' | 'enabledTools' | 'tools'>): AgentAccess[] {
  if (!connection.enabled)
    return []
  return agents.flatMap((agent) => {
    const fixed = agent.id === MAIN_AGENT_ID
    if (!fixed && agent.access.mcps !== null && !agent.access.mcps.includes(connection.id))
      return []
    const selection = fixed ? undefined : agent.access.mcpTools[connection.id]
    // Tools the server no longer lists do not count.
    const tools = selection ? selection.filter(name => toolEnabled(connection, name) && connection.tools.some(tool => tool.name === name)) : null
    return [{ agent, tools, fixed }]
  })
}

export type ConnectionHealth = 'error' | 'sign-in' | 'credentials' | 'untested' | 'connected' | 'off'

type HealthFields = Pick<McpView, 'enabled' | 'state' | 'auth' | 'signedIn' | 'hasToken'>

export function connectionHealth(connection: HealthFields): ConnectionHealth {
  if (!connection.enabled)
    return 'off'
  if (connection.auth === 'bearer' && !connection.hasToken)
    return 'credentials'
  if (connection.state === 'error')
    return 'error'
  if (connection.auth === 'oauth' && (connection.state === 'needs-auth' || connection.signedIn === false))
    return 'sign-in'
  // A rejected token, or a server that started asking for credentials: OAuth sign-in cannot fix it.
  if (connection.state === 'needs-auth')
    return 'credentials'
  return connection.state === 'connected' ? 'connected' : 'untested'
}

/** Connections that cannot serve agents until someone acts. */
export function needsAttention(connection: HealthFields) {
  return ['error', 'sign-in', 'credentials', 'untested'].includes(connectionHealth(connection))
}

export type ConnectionFix = 'sign-in' | 'replace-token' | 'choose-sign-in' | 'oauth-settings' | 'network-settings' | 'server-settings'

const fixLabels: Record<ConnectionFix, string> = {
  'sign-in': 'Sign in',
  'replace-token': 'Replace token',
  'choose-sign-in': 'Choose sign-in',
  'oauth-settings': 'OAuth settings',
  'network-settings': 'Network settings',
  'server-settings': 'Edit server URL',
}

export function fixLabel(fix: ConnectionFix | null) {
  return fix ? fixLabels[fix] : ''
}

export function fixSection(fix: ConnectionFix | null) {
  if (fix === 'network-settings')
    return 'network'
  if (fix === 'server-settings')
    return 'server'
  return 'sign-in'
}

export function afterCredentialRemoval(connection: McpView, revision: number): McpView {
  return {
    ...connection,
    revision,
    state: 'untested',
    checkedAt: null,
    error: '',
    signedIn: false,
    hasToken: false,
    hasClientSecret: false,
    envKeys: [],
  }
}

export function oauthSettingsRequired(connection: Pick<McpView, 'auth' | 'error'>) {
  return connection.auth === 'oauth' && (connection.error.startsWith('The provider rejected Cairn\'s OAuth client metadata.')
    || connection.error.startsWith('The OAuth issuer changed.')
    || connection.error === 'Enter the Client ID from your Slack app under OAuth settings.'
    || connection.error === 'Enter the Slack user scopes approved for your app under OAuth settings.')
}

export function isSlackMcpEndpoint(url: string) {
  try {
    return new URL(url).href === 'https://mcp.slack.com/mcp'
  }
  catch {
    return false
  }
}

/** The action that repairs a connection, besides testing it again. */
export function connectionFix(connection: HealthFields & Pick<McpView, 'transport' | 'error'>): ConnectionFix | null {
  const health = connectionHealth(connection)
  if (connection.transport === 'stdio' || health === 'off')
    return null
  if (connection.error === 'Private network access is disabled for this connection.')
    return 'network-settings'
  if (connection.error === 'The endpoint redirects. Configure its final URL.')
    return 'server-settings'
  if (oauthSettingsRequired(connection))
    return 'oauth-settings'

  if (connection.error === 'The MCP server refused access.') {
    if (connection.auth === 'oauth')
      return connection.signedIn === false ? 'sign-in' : 'oauth-settings'
    if (connection.auth === 'bearer')
      return 'replace-token'
    if (connection.auth === 'none')
      return 'choose-sign-in'
  }

  if (connection.auth === 'oauth' && (connection.signedIn === false
    || (connection.signedIn == null && connection.state !== 'connected'))) {
    return 'sign-in'
  }

  if (!['sign-in', 'credentials'].includes(health))
    return null
  if (connection.auth === 'oauth')
    return 'sign-in'
  if (connection.auth === 'bearer')
    return 'replace-token'
  return health === 'credentials' ? 'choose-sign-in' : null
}

export function credentialsReason(connection: Pick<McpView, 'auth' | 'hasToken'>) {
  if (connection.auth !== 'bearer')
    return 'The server now asks for credentials. Choose how Cairn signs in.'
  return connection.hasToken
    ? 'The server rejected the saved token. Replace it so agents can call its tools.'
    : 'Add an API token so agents can call the server’s tools.'
}

/** Host and path, or the command line, as the list shows them. */
export function endpointLabel(connection: Pick<McpView, 'transport' | 'url' | 'command' | 'args'>) {
  if (connection.transport === 'stdio')
    return [connection.command, ...connection.args].join(' ')
  return connection.url.replace(/^https:\/\//, '')
}

/** « Checked 3h ago », « Checked just now ». */
export function checkedLabel(at: number) {
  const when = relative(at)
  return `Checked ${when === 'Just now' ? 'just now' : when}`
}
