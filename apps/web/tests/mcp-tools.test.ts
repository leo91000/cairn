import type { Agent } from '../../../packages/contracts/generated/typescript/Agent'
import type { McpTool } from '../../../packages/contracts/mcp'
import { expect, it } from 'vitest'
import { MAIN_AGENT_ID } from '../../../packages/contracts/constants'
import {
  agentsWithAccess,
  connectionFix,
  connectionHealth,
  enabledToolCount,
  endpointLabel,
  groupTools,
  toolEffect,
} from '../src/mcp-tools'

function tool(name: string, annotations?: McpTool['annotations']): McpTool {
  return {
    name,
    title: null,
    description: null,
    inputSchema: {},
    annotations,
  }
}

it('reads tool effects from MCP annotations', () => {
  expect(toolEffect(tool('a'))).toBeNull()
  expect(toolEffect(tool('a', { openWorldHint: true }))).toBeNull()
  expect(toolEffect(tool('a', { readOnlyHint: true }))).toBe('read')
  expect(toolEffect(tool('a', { readOnlyHint: false }))).toBe('destructive')
  expect(toolEffect(tool('a', { readOnlyHint: false, destructiveHint: false }))).toBe('write')
})

it('groups a large catalogue by the word after the shared prefix', () => {
  const names = [
    'acme_blog_get_posts',
    'acme_blog_delete_post',
    'acme_events_list',
    'acme_events_register',
    'acme_events_cancel',
    'acme_files_list',
    'acme_files_move',
    'acme_faq',
  ]
  expect(groupTools(names.map(name => tool(name))).map(group => [group.label, group.tools.length])).toEqual([
    ['Blog', 2],
    ['Events', 3],
    ['Files', 2],
    ['Other', 1],
  ])
  expect(groupTools(names.slice(0, 3).map(name => tool(name)))).toEqual([{ key: '', label: 'Tools', tools: names.slice(0, 3).map(name => tool(name)) }])
  expect(groupTools(['users_list', 'users_create', 'issues_get', 'issues_update'].map(name => tool(name))).map(group => group.label)).toEqual(['Issues', 'Users'])
  const separators = ['_', '-', 'x_get', 'x_list', 'y_get', 'y_list', 'misc'].map(name => tool(name))
  expect(groupTools(separators).map(group => [group.label, group.tools.length])).toEqual([['X', 2], ['Y', 2], ['Other', 3]])
})

function agent(id: string, mcps: string[] | null, mcpTools: Record<string, string[]> = {}) {
  return { id, name: id, access: { mcps, mcpTools } } as unknown as Agent
}

it('lists the agents a connection serves and the tools each may call', () => {
  const connection = {
    id: 'docs',
    enabled: true,
    enabledTools: ['read', 'write'],
    tools: ['read', 'write', 'delete'].map(name => tool(name)),
  }
  const agents = [
    agent(MAIN_AGENT_ID, []),
    agent('everything', null),
    agent('reader', ['docs'], { docs: ['read', 'delete', 'removed'] }),
    agent('elsewhere', ['other']),
  ]
  expect(agentsWithAccess(agents, connection).map(entry => [entry.agent.id, entry.tools, entry.fixed])).toEqual([
    [MAIN_AGENT_ID, null, true],
    ['everything', null, false],
    ['reader', ['read'], false],
  ])
  expect(agentsWithAccess(agents, { ...connection, enabled: false })).toEqual([])
  // With every tool enabled, a tool the server no longer lists is not counted.
  expect(agentsWithAccess([agent('reader', ['docs'], { docs: ['read', 'removed'] })], { ...connection, enabledTools: null })[0]!.tools).toEqual(['read'])
  expect(enabledToolCount(connection)).toBe(2)
})

it('names connection health and endpoints the way the list shows them', () => {
  const health = (fields: Partial<Parameters<typeof connectionHealth>[0]>) => connectionHealth({
    enabled: true,
    state: 'untested',
    auth: 'none',
    signedIn: false,
    hasToken: true,
    ...fields,
  })
  expect(health({ enabled: false, state: 'error' })).toBe('off')
  expect(health({ auth: 'oauth' })).toBe('sign-in')
  // Saving resets the state; a signed-in connection only needs a new test.
  expect(health({ auth: 'oauth', signedIn: true })).toBe('untested')
  expect(health({ auth: 'oauth', signedIn: undefined })).toBe('untested')
  expect(health({ auth: 'oauth', signedIn: undefined, state: 'needs-auth' })).toBe('sign-in')
  expect(health({ auth: 'oauth', signedIn: true, state: 'needs-auth' })).toBe('sign-in')
  expect(health({ auth: 'bearer' })).toBe('untested')
  expect(health({ auth: 'bearer', hasToken: false })).toBe('credentials')
  expect(health({ auth: 'oauth', state: 'connected', signedIn: false })).toBe('sign-in')
  expect(health({ auth: 'oauth', state: 'connected', signedIn: true })).toBe('connected')
  // A rejected token is not fixed by an OAuth sign-in.
  expect(health({ auth: 'bearer', state: 'needs-auth' })).toBe('credentials')
  const fix = (fields: Partial<Parameters<typeof connectionFix>[0]>) => connectionFix({
    enabled: true,
    state: 'needs-auth',
    auth: 'none',
    signedIn: false,
    hasToken: true,
    transport: 'http',
    error: '',
    ...fields,
  })
  expect(fix({ state: 'error', error: 'Private network access is disabled for this connection.' })).toBe('network-settings')
  expect(fix({ state: 'error', error: 'The endpoint redirects. Configure its final URL.' })).toBe('server-settings')
  expect(fix({ auth: 'oauth', error: 'The OAuth issuer changed. Verify the provider.' })).toBe('oauth-settings')
  expect(fix({ auth: 'bearer' })).toBe('replace-token')
  expect(fix({ auth: 'none' })).toBe('choose-sign-in')
  expect(fix({ auth: 'oauth' })).toBe('sign-in')
  expect(fix({ auth: 'oauth', state: 'error', error: 'OAuth discovery failed.' })).toBe('sign-in')
  expect(fix({ auth: 'oauth', state: 'untested', signedIn: undefined })).toBe('sign-in')
  expect(fix({ auth: 'oauth', state: 'error', signedIn: true })).toBeNull()
  expect(fix({ auth: 'bearer', state: 'error' })).toBeNull()
  expect(fix({ auth: 'bearer', state: 'error', error: 'The MCP server refused access.' })).toBe('replace-token')
  expect(fix({ auth: 'bearer', state: 'untested', hasToken: false })).toBe('replace-token')
  expect(fix({ auth: 'none', state: 'error' })).toBeNull()
  expect(fix({ auth: 'none', state: 'error', error: 'The MCP server refused access.' })).toBe('choose-sign-in')
  expect(fix({ transport: 'stdio' })).toBeNull()
  expect(fix({ auth: 'oauth', state: 'connected' })).toBe('sign-in')
  expect(fix({ auth: 'oauth', state: 'connected', signedIn: true })).toBeNull()
  expect(fix({
    auth: 'oauth',
    state: 'error',
    signedIn: false,
    error: 'The MCP server refused access.',
  })).toBe('sign-in')
  expect(fix({
    auth: 'oauth',
    state: 'error',
    signedIn: true,
    error: 'The MCP server refused access.',
  })).toBe('oauth-settings')
  expect(endpointLabel({
    transport: 'http',
    url: 'https://mcp.linear.app/mcp',
    command: '',
    args: [],
  })).toBe('mcp.linear.app/mcp')
  expect(endpointLabel({
    transport: 'stdio',
    url: '',
    command: 'npx',
    args: ['-y', 'pkg'],
  })).toBe('npx -y pkg')
})
