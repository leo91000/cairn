import { describe, expect, it } from 'vitest'
import {
  commandProgram,
  formatMcpCommand,
  isPlaceholder,
  limitMcpName,
  looksPrivate,
  parseMcpInput,
  scopeWords,
  splitCommand,
} from '../src/mcp-input'

it('distinguishes command programs while allowing flag edits on the same target', () => {
  function program(line: string) {
    const parsed = parseMcpInput(line)
    if (parsed.kind !== 'command')
      throw new Error('Expected a command')
    return commandProgram(parsed.draft)
  }

  expect(program('pnpm dlx @example/mcp --first')).toBe(program('pnpm dlx @example/mcp --second'))
  expect(program('pnpm dlx @example/other --first')).not.toBe(program('pnpm dlx @example/mcp --first'))
  expect(program('my-mcp-server --first')).toBe(program('my-mcp-server --second'))
  expect(program('node first.js --flag')).not.toBe(program('node second.js --flag'))
  expect(program('mise exec -- first-mcp')).not.toBe(program('mise exec -- second-mcp'))
  expect(program('go run ./first')).not.toBe(program('go run ./second'))
  expect(program('wrapper first --flag')).not.toBe(program('wrapper second --flag'))
  expect(program('wrapper --target=first')).not.toBe(program('wrapper --target=second'))
  expect(program('python -m package alpha')).toBe(program('python -m package beta'))
  expect(program('python -m package alpha')).not.toBe(program('python -m other alpha'))
  expect(program('sh -c \'first\' --flag')).not.toBe(program('sh -c \'second\' --flag'))
})

describe('parseMcpInput', () => {
  it('requests a missing bearer token when the pasted header contains only its scheme', () => {
    expect(parseMcpInput('{"mcpServers":{"remote":{"url":"https://remote.example.test/mcp","headers":{"Authorization":"Bearer "}}}}')).toMatchObject({
      kind: 'config',
      drafts: [{
        key: 'remote',
        token: '',
        tokenMissing: true,
        unsupportedHeaders: [],
      }],
    })
  })

  it('reads a server URL and names it after its host', () => {
    expect(parseMcpInput('  https://mcp.linear.app/mcp ')).toMatchObject({
      kind: 'url',
      draft: { transport: 'http', url: 'https://mcp.linear.app/mcp', name: 'Linear' },
    })
    expect(parseMcpInput('https://api.eliah-institut-preview.fr/mcp')).toMatchObject({ draft: { name: 'Eliah Institut Preview' } })
    expect(parseMcpInput('https://tools.example.co.uk')).toMatchObject({ draft: { url: 'https://tools.example.co.uk', name: 'Example' } })
    expect(parseMcpInput('http://192.168.1.40:3333/mcp')).toMatchObject({ draft: { name: 'MCP on 192.168.1.40' } })
  })

  it('reads a command line with its environment and package name', () => {
    expect(parseMcpInput('npx -y @playwright/mcp@latest')).toMatchObject({
      kind: 'command',
      draft: {
        transport: 'stdio',
        command: 'npx',
        args: ['-y', '@playwright/mcp@latest'],
        name: 'Playwright',
        env: [],
      },
    })
    expect(parseMcpInput('GITHUB_TOKEN=<token> docker run -i --rm ghcr.io/github/github-mcp-server:v1')).toMatchObject({
      draft: {
        command: 'docker',
        args: ['run', '-i', '--rm', 'ghcr.io/github/github-mcp-server:v1'],
        env: [{ key: 'GITHUB_TOKEN', value: '', missing: true }],
        name: 'Github',
      },
    })
    expect(parseMcpInput('npx -y @modelcontextprotocol/server-filesystem "/home/me/My Notes"')).toMatchObject({
      draft: { args: ['-y', '@modelcontextprotocol/server-filesystem', '/home/me/My Notes'], name: 'Filesystem' },
    })
  })

  it('derives the name without Docker environment assignments or option values', () => {
    expect(parseMcpInput('docker run --env npm_token=fixture-value -e other_token=fixture-value ghcr.io/vendor/mcp-server')).toMatchObject({
      draft: { name: 'Vendor' },
    })
    expect(parseMcpInput('node --api-key fixture-value example.js')).toMatchObject({
      draft: { name: 'Example' },
    })
    expect(parseMcpInput('node -- DEMO12345678901234567890')).toMatchObject({
      draft: { name: 'Node' },
    })
    expect(parseMcpInput('/tmp/abc123def456ghi789jkl012')).toMatchObject({
      draft: { name: 'MCP' },
    })
  })

  it('imports every server of a client configuration and asks for placeholders', () => {
    expect(parseMcpInput('{"mcpServers":{"x":{"command":"node","env":{"INTERVAL":1e3,"LARGE":1000000000000000100,"TINY":5e-324}}}}')).toMatchObject({
      kind: 'config',
      drafts: [{
        env: [
          { key: 'INTERVAL', value: '1000', missing: false },
          { key: 'LARGE', value: '1000000000000000100', missing: false },
          { key: 'TINY', value: '5e-324', missing: false },
        ],
      }],
    })
    const pasted = JSON.stringify({
      mcpServers: {
        'playwright': { command: 'npx', args: ['-y', '@playwright/mcp@latest'] },
        'github': { command: 'docker', args: ['run', '-i', 'ghcr.io/github/github-mcp-server'], env: { GITHUB_PERSONAL_ACCESS_TOKEN: '<YOUR_TOKEN>', LOG: 'info' } },
        // eslint-disable-next-line no-template-curly-in-string -- a documentation placeholder
        'sentry': { url: 'https://mcp.sentry.dev/mcp', headers: { Authorization: 'Bearer ${SENTRY_TOKEN}' } },
        'internal-docs': { type: 'http', url: 'https://docs.example.com/mcp', headers: { authorization: 'Bearer real-token' } },
        'broken': { description: 'no endpoint' },
      },
    })
    const parsed = parseMcpInput(pasted)
    expect(parsed.kind).toBe('config')
    if (parsed.kind !== 'config')
      return
    expect(parsed.skipped).toEqual(['broken'])
    expect(parsed.drafts.map(server => [server.key, server.name, server.transport])).toEqual([
      ['playwright', 'Playwright', 'stdio'],
      ['github', 'Github', 'stdio'],
      ['sentry', 'Sentry', 'http'],
      ['internal-docs', 'Internal Docs', 'http'],
    ])
    expect(parsed.drafts[1]!.env).toEqual([
      { key: 'GITHUB_PERSONAL_ACCESS_TOKEN', value: '', missing: true },
      { key: 'LOG', value: 'info', missing: false },
    ])
    expect(parsed.drafts[2]).toMatchObject({ token: '', tokenMissing: true })
    expect(parsed.drafts[3]).toMatchObject({ token: 'real-token', tokenMissing: false })
  })

  it('flags headers Cairn cannot send instead of dropping them', () => {
    const parsed = parseMcpInput(JSON.stringify({
      mcpServers: {
        keyed: { url: 'https://a.example.com/mcp', headers: { 'X-API-Key': 'abc' } },
        basic: { url: 'https://b.example.com/mcp', headers: { Authorization: 'Basic dXNlcg==' } },
        bearer: { url: 'https://c.example.com/mcp', headers: { Authorization: 'Bearer abc' } },
      },
    }))
    expect(parsed.kind === 'config' && parsed.drafts.map(server => [server.key, server.token, server.unsupportedHeaders])).toEqual([
      ['keyed', '', ['X-API-Key']],
      ['basic', '', ['Authorization']],
      ['bearer', 'abc', []],
    ])
  })

  it('marks servers configured for the legacy SSE transport', () => {
    const parsed = parseMcpInput('{"mcpServers":{"old":{"type":"sse","url":"https://old.example.com/sse"},"new":{"type":"http","url":"https://new.example.com/mcp"}}}')
    expect(parsed.kind === 'config' && parsed.drafts.map(server => [server.key, server.legacySse])).toEqual([['old', true], ['new', false]])
  })

  it('accepts VS Code, nested and single-server shapes', () => {
    expect(parseMcpInput('{"servers":{"a":{"url":"https://a.example.com/mcp"}}}')).toMatchObject({ kind: 'config', drafts: [{ key: 'a' }] })
    expect(parseMcpInput('{"mcp":{"servers":{"b":{"command":"uvx","args":["mcp-server-time"]}}}}')).toMatchObject({ drafts: [{ key: 'b', name: 'B' }] })
    expect(parseMcpInput('{"command":"uvx","args":["mcp-server-time"]}')).toMatchObject({ drafts: [{ key: '', name: 'Time' }] })
  })

  it('explains what cannot be read', () => {
    expect(parseMcpInput('')).toEqual({ kind: 'empty' })
    expect(parseMcpInput('{"mcpServers": {')).toMatchObject({ kind: 'invalid' })
    expect(parseMcpInput('{"theme":"dark"}')).toMatchObject({ kind: 'invalid' })
    expect(parseMcpInput('ftp://files.example.com')).toMatchObject({ kind: 'invalid', message: 'Use an http:// or https:// URL.' })
    expect(parseMcpInput('API_TOKEN=fixture-value SECOND=fixture-value')).toMatchObject({ kind: 'invalid' })
  })
})

it('limits names without splitting a Unicode character', () => {
  const name = `${'a'.repeat(99)}😀`
  expect(limitMcpName(`${name}extra`)).toBe(name)
})

it('normalizes scopes with the manager’s whitespace set', () => {
  expect(scopeWords('\u0085repo\u00A0read\uFEFF')).toBe('repo read\uFEFF')
})

it('splits command lines like a shell', () => {
  expect(splitCommand(`node "server one.js" --flag='a b' c\\ d ""`)).toEqual(['node', 'server one.js', '--flag=a b', 'c d', ''])
})

it('requires quotes and final escapes to be complete before importing a command', () => {
  for (const text of ['npx "example', 'npx --config \'some path', 'node example.js \\'])
    expect(parseMcpInput(text)).toMatchObject({ kind: 'invalid' })
})

it('keeps backslashes before ordinary characters inside double quotes', () => {
  expect(splitCommand(String.raw`node "C:\work\server.js" "a\nb" "a\"b"`)).toEqual(['node', 'C:\\work\\server.js', 'a\\nb', 'a"b'])
  expect(splitCommand(['node server.js \\', ' --stdio'].join('\n'))).toEqual(['node', 'server.js', '--stdio'])
})

it('preserves an escaped final space in the pasted command', () => {
  expect(parseMcpInput('  node example.js --profile Team\\ ')).toMatchObject({
    kind: 'command',
    draft: { args: ['example.js', '--profile', 'Team '] },
  })
})

it('uses the final assignment for variables repeated in the pasted shell line', () => {
  expect(parseMcpInput('ENV=first ENV=last node server.js')).toMatchObject({
    draft: { env: [{ key: 'ENV', value: 'last', missing: false }] },
  })
})

it('formats a command without losing argument boundaries', () => {
  const args = ['', 'two words', 'it\'s quoted', 'line one\nline two', 'a\\b']
  expect(parseMcpInput(formatMcpCommand('node', args))).toMatchObject({ kind: 'command', draft: { command: 'node', args } })
})

it('recognises documentation placeholders', () => {
  // eslint-disable-next-line no-template-curly-in-string -- a documentation placeholder
  for (const value of ['', '<YOUR_TOKEN>', '${env:TOKEN}', 'your-api-key', 'paste_here', 'xxxxxxxx'])
    expect(isPlaceholder(value), value).toBe(true)
  for (const value of ['ghp_abc123', 'info', 'https://example.com'])
    expect(isPlaceholder(value), value).toBe(false)
})

it('flags local and private addresses before the server resolves them', () => {
  for (const url of ['http://example.com/mcp', 'https://localhost:8080', 'https://nas.local/mcp', 'https://10.0.0.4', 'https://172.20.1.1', 'https://[::1]:3000'])
    expect(looksPrivate(url), url).toBe(true)
  for (const url of ['https://mcp.linear.app/mcp', 'https://8.8.8.8', 'not a url', 'https://fcm.example.com/mcp', 'https://fd.io/mcp'])
    expect(looksPrivate(url), url).toBe(false)
})
