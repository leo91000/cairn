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
  expect(program('python3 -m runpy first_server')).not.toBe(program('python3 -m runpy second_server'))
  expect(program('python3 -mrunpy first_server')).not.toBe(program('python3 -mrunpy second_server'))
  expect(program('python -c inline-program first')).not.toBe(program('python -c inline-program second'))
  expect(program('python -u -W ignore ./server.py --mode fast')).toBe(program('python -u -W ignore ./server.py --mode slow'))
  expect(program('python3 -u ./server.py')).toBe(program('python3 ./server.py'))
  expect(program('python3 -uv -I ./server.py')).toBe(program('python3 -I ./server.py'))
  expect(program('python3 -uv -I ./server.py')).not.toBe(program('python3 ./server.py'))
  expect(program('python3 -Buq ./server.py')).toBe(program('python3 -B ./server.py'))
  expect(program('python3 -Bum vendor_mcp')).toBe(program('python3 -Bm vendor_mcp'))
  expect(program('python3 -m vendor_mcp')).toBe(program('python3 -mvendor_mcp'))
  expect(program('python3 -Bum vendor_mcp')).toBe(program('python3 -B -mvendor_mcp'))
  expect(program('python3 -W ignore ./server.py')).toBe(program('python3 -Wignore ./server.py'))
  expect(program('python3 -Bum vendor_mcp')).not.toBe(program('python3 -m vendor_mcp'))
  expect(program('python3 -W ignore ./server.py')).not.toBe(program('python3 -W error ./server.py'))
  expect(program('python -Imexample.server alpha')).toBe(program('python -Imexample.server beta'))
  expect(program('node --no-warnings ./server.js --mode fast')).toBe(program('node --no-warnings ./server.js --mode slow'))
  expect(program('node --no-warnings ./server.js')).toBe(program('node ./server.js'))
  expect(program('node --watch --watch-preserve-output server.mjs --port 3000')).toBe(program('node --watch --watch-preserve-output server.mjs --port 3001'))
  expect(program('node --watch --watch-preserve-output server.mjs')).toBe(program('node --watch server.mjs'))
  expect(program('node --trace-warnings --require first ./server.js')).toBe(program('node --require first ./server.js'))
  expect(program('node --require=--no-warnings ./server.js')).not.toBe(program('node ./server.js'))
  expect(program('node --require first ./server.js')).not.toBe(program('node --require second ./server.js'))
  expect(program('node -r ./setup.cjs ./server.js')).toBe(program('node --require ./setup.cjs ./server.js'))
  expect(program('node -r ./setup.cjs ./server.js')).toBe(program('node --require=./setup.cjs ./server.js'))
  expect(program('node -r ./setup.cjs ./server.js')).not.toBe(program('node -r=./setup.cjs ./server.js'))
  expect(program('node -- server.js')).toBe(program('node server.js'))
  expect(program('node -r -- server.js')).not.toBe(program('node server.js'))
  expect(program('node -- inspect')).not.toBe(program('node inspect'))
  expect(program('node inspect alpha.js')).not.toBe(program('node inspect beta.js'))
  expect(program('tsx -- watch')).not.toBe(program('tsx watch'))
  expect(program('node --print --eval=first')).not.toBe(program('node --print --eval=second'))
  expect(program('npm exec mcp-server --package=alpha')).not.toBe(program('npm exec mcp-server --package=beta'))
  expect(program('npm exec @sample/mcp /first')).toBe(program('npm exec @sample/mcp /second'))
  expect(program('npm exec @sample/mcp /first --package=alpha')).toBe(program('npm exec @sample/mcp /second --package=alpha'))
  expect(program('npm exec @sample/mcp /first --package=alpha')).not.toBe(program('npm exec @sample/mcp /first --package=beta'))
  expect(program('npm exec @sample/mcp node first.js')).not.toBe(program('npm exec @sample/mcp node second.js'))
  expect(program('npm exec @sample/mcp /first --')).toBe(program('npm exec -- @sample/mcp /second'))
  expect(program('npx -y @example/mcp --config=alpha')).toBe(program('npx -y @example/mcp --config=beta'))
  expect(program('npx -y @example/mcp')).toBe(program('npx --yes @example/mcp'))
  expect(program('npx --package -y mcp-server')).not.toBe(program('npx --package --yes mcp-server'))
  expect(program('npx -y @example/mcp')).not.toBe(program('npx @example/mcp'))
  expect(program('npx --yes --package @vendor/mcp server')).toBe(program('npx -y -p @vendor/mcp server'))
  expect(program('npx --yes --package=@vendor/mcp server')).toBe(program('npx -y -p @vendor/mcp server'))
  expect(program('npx --yes --package @vendor/other server')).not.toBe(program('npx -y -p @vendor/mcp server'))
  expect(program('npx -y @modelcontextprotocol/server-filesystem "/home/me/My Notes"')).toBe(program('npx -y @modelcontextprotocol/server-filesystem "/home/me/Other Notes"'))
  expect(program('npx -y --package=alpha mcp-server')).not.toBe(program('npx -y --package=beta mcp-server'))
  expect(program('pnpm exec service-mcp --config=alpha')).toBe(program('pnpm exec service-mcp --config=beta'))
  expect(program('pnpm exec mcp-server-filesystem "/home/me/Notes A"')).toBe(program('pnpm exec mcp-server-filesystem "/home/me/Notes B"'))
  expect(program('pnpm -r --filter=alpha exec service-mcp --config=alpha')).toBe(program('pnpm -r --filter=alpha exec service-mcp --config=beta'))
  expect(program('pnpm --filter=alpha exec service-mcp')).not.toBe(program('pnpm --filter=beta exec service-mcp'))
  expect(program('npm exec --package=alpha -- mcp-server --first')).toBe(program('npm exec --package=alpha -- mcp-server --second'))
  expect(program('npm --prefix /project exec -- service-mcp --mode fast')).toBe(program('npm --prefix /project exec -- service-mcp --mode slow'))
  expect(program('npm --prefix /project exec -- service-mcp')).not.toBe(program('npm --prefix /other exec -- service-mcp'))
  expect(program('npm exec mcp-server --workspace=alpha -- --first')).not.toBe(program('npm exec mcp-server --workspace=beta -- --first'))
  expect(program('npm exec npx -- -y first-mcp')).not.toBe(program('npm exec npx -- -y second-mcp'))
  expect(program('npx node@22 first.js')).not.toBe(program('npx node@22 second.js'))
  expect(program('npx -y corepack pnpm dlx @sample/first-mcp')).not.toBe(program('npx -y corepack pnpm dlx @sample/second-mcp'))
  expect(program('npx -y wrapper pnpm dlx @sample/first-mcp')).not.toBe(program('npx -y wrapper pnpm dlx @sample/second-mcp'))
  expect(program('PYTHONPATH=/opt/provider-a python -m vendor_mcp')).not.toBe(program('PYTHONPATH=/opt/provider-b python -m vendor_mcp'))
  expect(program('LOG_LEVEL=debug python -m vendor_mcp')).toBe(program('LOG_LEVEL=warn python -m vendor_mcp'))
  expect(program('PYTHONPATH=/opt/fallback PYTHONSAFEPATH= python -m server')).not.toBe(program('PYTHONPATH=/opt/fallback PYTHONSAFEPATH=1 python -m server'))
  expect(program('PYTHONUNBUFFERED=0 python -m server')).toBe(program('PYTHONUNBUFFERED=1 python -m server'))
  expect(program('NODE_NO_WARNINGS=0 node server.js')).toBe(program('NODE_NO_WARNINGS=1 node server.js'))
  expect(program('RUBYPATH=/opt/provider-a ruby -S service-mcp')).not.toBe(program('RUBYPATH=/opt/provider-b ruby -S service-mcp'))
  expect(program('DOCKER_CONTEXT=alpha docker run -i image/mcp')).not.toBe(program('DOCKER_CONTEXT=beta docker run -i image/mcp'))
  expect(program('DOCKER_HOST=unix:///alpha docker run -i image/mcp')).not.toBe(program('DOCKER_HOST=unix:///beta docker run -i image/mcp'))
  expect(program('XDG_CONFIG_HOME=/opt/provider-a bunx vendor-mcp')).not.toBe(program('XDG_CONFIG_HOME=/opt/provider-b bunx vendor-mcp'))
  expect(program('npx --yes --package ts-node ts-node-esm first.ts')).not.toBe(program('npx --yes --package ts-node ts-node-esm second.ts'))
  expect(program('npx unknown-runner first.ts --flag')).not.toBe(program('npx unknown-runner second.ts --flag'))
  expect(program('pnpm exec npm run start --prefix alpha')).not.toBe(program('pnpm exec npm run start --prefix beta'))
  expect(program('pnpm dlx --package=alpha mcp-server --mode fast')).toBe(program('pnpm dlx --package=alpha mcp-server --mode slow'))
  expect(program('pnpm dlx mcp-server --package=alpha')).not.toBe(program('pnpm dlx mcp-server --package=beta'))
  expect(program('tsx watch ./first.ts --mode alpha')).not.toBe(program('tsx watch ./second.ts --mode alpha'))
  expect(program('tsx watch --clear-screen=false ./server.ts')).toBe(program('tsx watch ./server.ts'))
  expect(program('tsx --no-cache ./server.ts --mode fast')).toBe(program('tsx --no-cache ./server.ts --mode slow'))
  expect(program('tsx --tsconfig first.json ./server.ts')).not.toBe(program('tsx --tsconfig second.json ./server.ts'))
  expect(program('TSX_TSCONFIG_PATH=/opt/a/tsconfig.json tsx watch ./server.ts')).not.toBe(program('TSX_TSCONFIG_PATH=/opt/b/tsconfig.json tsx watch ./server.ts'))
  expect(program('tsx watch --include config.json ./first.ts --mode alpha')).toBe(program('tsx watch --include config.json ./first.ts --mode beta'))
  expect(program('sh -c \'first\' --flag')).not.toBe(program('sh -c \'second\' --flag'))
})

describe('parseMcpInput', () => {
  it('keeps command placeholder text separate from the replacement value', () => {
    expect(parseMcpInput('SERVICE_KEY=<PROD_TOKEN> node server.js')).toMatchObject({
      kind: 'command',
      draft: {
        env: [{ key: 'SERVICE_KEY', value: '', missing: true }],
        environmentPlaceholders: { SERVICE_KEY: '<PROD_TOKEN>' },
      },
    })
  })

  it('distinguishes unsupported authorization schemes from bare token placeholders', () => {
    function remote(authorization: string) {
      return { url: 'https://remote.example.test/mcp', headers: { Authorization: authorization } }
    }

    const parsed = parseMcpInput(JSON.stringify({
      mcpServers: {
        // eslint-disable-next-line no-template-curly-in-string -- A literal placeholder in pasted JSON.
        basic: remote('Basic ${AUTH_B64}'),
        digest: remote('Digest <AUTH>'),
        // eslint-disable-next-line no-template-curly-in-string -- A literal placeholder in pasted JSON.
        standalone: remote('${input:mcpToken}'),
        // eslint-disable-next-line no-template-curly-in-string -- A literal placeholder in pasted JSON.
        bearer: remote('Bearer ${TOKEN}'),
      },
    }))
    expect(parsed).toMatchObject({
      kind: 'config',
      drafts: [
        { key: 'basic', unsupportedHeaders: ['Authorization'], tokenMissing: false },
        { key: 'digest', unsupportedHeaders: ['Authorization'], tokenMissing: false },
        { key: 'standalone', unsupportedHeaders: [], tokenMissing: true },
        { key: 'bearer', unsupportedHeaders: [], tokenMissing: true },
      ],
    })
  })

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
    expect(parseMcpInput('node -- V3dvZGZkbmdwMDM4/x3cN4==')).toMatchObject({
      draft: { name: 'Node' },
    })
    expect(parseMcpInput('node -- AQIDBP///wgJCgsMDQ4PEA')).toMatchObject({
      draft: { name: 'Node' },
    })
    expect(parseMcpInput('node -- jdbc:postgresql://db.example.test/warehouse?user=readonly&password=fixture')).toMatchObject({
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
