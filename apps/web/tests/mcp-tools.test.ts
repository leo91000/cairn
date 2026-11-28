import type { Agent } from '../../../packages/contracts/generated/typescript/Agent'
import type { McpTool } from '../../../packages/contracts/mcp'
import { expect, it } from 'vitest'
import { MAIN_AGENT_ID } from '../../../packages/contracts/constants'
import {
  agentsWithAccess,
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
    agent('reader', ['docs'], { docs: ['read', 'delete'] }),
    agent('elsewhere', ['other']),
  ]
  expect(agentsWithAccess(agents, connection).map(entry => [entry.agent.id, entry.tools, entry.fixed])).toEqual([
    [MAIN_AGENT_ID, null, true],
    ['everything', null, false],
    ['reader', ['read'], false],
  ])
  expect(agentsWithAccess(agents, { ...connection, enabled: false })).toEqual([])
  expect(enabledToolCount(connection)).toBe(2)
})

it('names connection health and endpoints the way the list shows them', () => {
  expect(connectionHealth({ enabled: false, state: 'error', auth: 'none' })).toBe('off')
  expect(connectionHealth({ enabled: true, state: 'untested', auth: 'oauth' })).toBe('sign-in')
  expect(connectionHealth({ enabled: true, state: 'untested', auth: 'bearer' })).toBe('untested')
  expect(connectionHealth({ enabled: true, state: 'connected', auth: 'oauth' })).toBe('connected')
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
