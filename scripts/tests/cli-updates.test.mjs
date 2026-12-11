import { spawnSync } from 'node:child_process'
import {
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { describe, expect, it } from 'vitest'
import { buildVersions, engines } from '../release/cli-updates.mjs'

// Claude Code's stable channel trails its latest channel.
const claudeVersion = '2.1.323'
const claudeRelease = 'https://registry.npmjs.org/@anthropic-ai/claude-code/stable'
const antigravityManifest = 'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json'
const antigravityUrl = version => `https://storage.googleapis.com/antigravity-public/antigravity-cli/${version}-5302690847260672/linux-x64/cli_linux_x64.tar.gz`
const antigravitySha512 = 'a'.repeat(128)
const registry = {
  'https://registry.npmjs.org/@openai/codex/latest': { version: '0.159.0' },
  [claudeRelease]: { version: claudeVersion },
  'https://registry.npmjs.org/@anthropic-ai/claude-code/latest': { version: '2.1.330' },
  'https://registry.npmjs.org/opencode-ai/latest': { version: '1.19.4' },
  'https://api.github.com/repos/cli/cli/releases/latest': { tag_name: 'v2.101.0', draft: false, prerelease: false },
  [antigravityManifest]: { version: '1.5.14', url: antigravityUrl('1.5.14'), sha512: antigravitySha512 },
}
const resolved = {
  'codex': '0.159.0',
  'gh': '2.101.0',
  'claude': claudeVersion,
  'opencode': '1.19.4',
  'antigravity': '1.5.14',
  'antigravity-url': antigravityUrl('1.5.14'),
  'antigravity-sha512': antigravitySha512,
}

function fixture(changes = {}) {
  const responses = { ...registry, ...changes }
  return async (url) => {
    if (!(url in responses))
      throw new Error(`Unexpected request: ${url}`)
    if (responses[url] instanceof Error)
      throw responses[url]
    return responses[url]
  }
}

describe('application image tool versions', () => {
  it('resolves every agent tool without Dockerfile version defaults', async () => {
    expect(await buildVersions({ request: fixture() })).toEqual(resolved)
    const dockerfile = readFileSync(new URL('../../Dockerfile', import.meta.url), 'utf8')
    for (const name of ['CODEX_VERSION', 'GH_VERSION', 'CLAUDE_VERSION', 'OPENCODE_VERSION', 'ANTIGRAVITY_VERSION']) {
      expect(dockerfile).toMatch(new RegExp(`^ARG ${name}$`, 'm'))
      expect(dockerfile).toContain(`APP_${name}=$${name}`)
    }

    // Each engine is installed at the exact resolved version and checked before validation.
    // eslint-disable-next-line no-template-curly-in-string -- Docker expands these build arguments.
    expect(dockerfile).toContain('test "$(claude --version)" = "${CLAUDE_VERSION} (Claude Code)"')
    // eslint-disable-next-line no-template-curly-in-string -- Docker expands these build arguments.
    expect(dockerfile).toContain('test "$(codex --version)" = "codex-cli ${CODEX_VERSION}"')
    expect(dockerfile).toContain('test "$(opencode --version)" = "$OPENCODE_VERSION"')
    // Antigravity is the exact archive its manifest named, checked by digest, and never updates itself.
    for (const name of ['ANTIGRAVITY_URL', 'ANTIGRAVITY_SHA512'])
      expect(dockerfile).toMatch(new RegExp(`^ARG ${name}$`, 'm'))
    expect(dockerfile).toContain('printf \'%s  /tmp/antigravity.tar.gz\\n\' "$ANTIGRAVITY_SHA512" | sha512sum --check -')
    expect(dockerfile).toContain('test "$(HOME=/tmp/antigravity-home agy --version)" = "$ANTIGRAVITY_VERSION"')
    expect(dockerfile).toMatch(/^ENV AGY_CLI_DISABLE_AUTO_UPDATE=true$/m)
  })

  it('shares the oldest Antigravity release its adapter supports', () => {
    const adapter = readFileSync(new URL('../../crates/installation/src/coding_agent/antigravity_runtime/mod.rs', import.meta.url), 'utf8')
    expect(adapter).toContain(`pub const MINIMUM: &str = "${engines.antigravity.minimum}";`)
  })

  it('follows Claude Code\'s stable channel, never its newer latest channel', async () => {
    const versions = await buildVersions({ request: fixture() })
    expect(versions.claude).toBe(claudeVersion)
    expect(engines.claude).toMatchObject({ package: '@anthropic-ai/claude-code', channel: 'stable' })
  })

  it('shares the oldest OpenCode release its adapter supports', () => {
    const adapter = readFileSync(new URL('../../crates/installation/src/coding_agent/opencode_runtime/mod.rs', import.meta.url), 'utf8')
    expect(adapter).toContain(`pub const MINIMUM: &str = "${engines.opencode.minimum}";`)
  })

  it('holds an engine at an exact version given as its channel', async () => {
    const channel = engines.opencode.channel
    engines.opencode.channel = '1.19.3'
    try {
      expect((await buildVersions({ request: fixture({ 'https://registry.npmjs.org/opencode-ai/1.19.3': { version: '1.19.3' } }) })).opencode).toBe('1.19.3')
      await expect(buildVersions({
        request: fixture({ 'https://registry.npmjs.org/opencode-ai/1.19.3': { version: '1.19.4' } }),
      })).rejects.toThrow('resolved 1.19.4 instead of pinned version 1.19.3')
    }
    finally {
      engines.opencode.channel = channel
    }
  })

  it('authenticates only GitHub discovery and keeps npm requests public', async () => {
    const requests = []
    const request = fixture()
    await buildVersions({
      githubToken: 'fixture-token',
      request: async (url, options) => {
        requests.push({ url, options })
        return request(url)
      },
    })
    expect(requests).toEqual(expect.arrayContaining([
      { url: 'https://registry.npmjs.org/@openai/codex/latest', options: undefined },
      { url: claudeRelease, options: undefined },
      { url: 'https://registry.npmjs.org/opencode-ai/latest', options: undefined },
      { url: antigravityManifest, options: undefined },
      {
        url: 'https://api.github.com/repos/cli/cli/releases/latest',
        options: { headers: { Accept: 'application/vnd.github+json', authorization: 'Bearer fixture-token' } },
      },
    ]))
    expect(requests).toHaveLength(5)
  })

  it('rejects unstable releases and failed discovery before building', async () => {
    await expect(buildVersions({
      request: async () => {
        throw new Error('Registry unavailable')
      },
    })).rejects.toThrow('Registry unavailable')
    await expect(buildVersions({ request: fixture({ 'https://registry.npmjs.org/@openai/codex/latest': { version: '0.159.0-beta' } }) })).rejects.toThrow('Codex latest channel is not a stable release.')
    for (const flag of ['draft', 'prerelease']) {
      await expect(buildVersions({ request: fixture({ 'https://api.github.com/repos/cli/cli/releases/latest': { ...registry['https://api.github.com/repos/cli/cli/releases/latest'], [flag]: true } }) })).rejects.toThrow(/not stable/)
    }
  })

  it.each([
    ['a prerelease', { version: '2.2.0-beta.1' }, 'Claude Code stable channel is not a stable release.'],
    ['missing', new Error(`Request to ${claudeRelease} failed: HTTP 404`), 'failed: HTTP 404'],
    ['malformed', { name: '@anthropic-ai/claude-code' }, 'Claude Code stable channel is not a stable release.'],
    ['deprecated', { version: claudeVersion, deprecated: 'Use 2.1.324' }, `Claude Code ${claudeVersion} on the stable channel is deprecated.`],
    ['older than its adapter supports', { version: '2.1.279' }, 'Claude Code 2.1.279 on the stable channel is older than 2.1.280, the oldest release its adapter supports.'],
  ])('fails when the Claude Code stable channel is %s', async (_, response, message) => {
    await expect(buildVersions({ request: fixture({ [claudeRelease]: response }) })).rejects.toThrow(message)
  })

  it('follows the Codex and OpenCode channels into new major and minor releases', async () => {
    const versions = await buildVersions({
      request: fixture({
        'https://registry.npmjs.org/@openai/codex/latest': { version: '1.0.0' },
        'https://registry.npmjs.org/opencode-ai/latest': { version: '1.20.0' },
      }),
    })
    // Only channel releases are built; the package lists are never consulted.
    expect(versions).toMatchObject({ codex: '1.0.0', opencode: '1.20.0' })
  })

  it.each([
    ['older than the adapter supports', { version: '1.5.13', url: antigravityUrl('1.5.13') }, 'Antigravity 1.5.13 is older than 1.5.14, the oldest release its adapter supports.'],
    ['a prerelease', { version: '1.6.0-rc.1' }, 'Antigravity manifest does not name a stable release.'],
    ['malformed', { version: 1514 }, 'Antigravity manifest does not name a stable release.'],
    ['missing', new Error(`Request to ${antigravityManifest} failed: HTTP 404`), 'failed: HTTP 404'],
    ['for another release', { url: antigravityUrl('1.5.13') }, 'Antigravity 1.5.14 manifest does not name its official linux-x64 archive.'],
    ['for another platform', { url: antigravityUrl('1.5.14').replace('linux-x64/cli_linux_x64', 'linux-arm/cli_linux_arm64') }, 'Antigravity 1.5.14 manifest does not name its official linux-x64 archive.'],
    ['hosted elsewhere', { url: antigravityUrl('1.5.14').replace('storage.googleapis.com', 'storage.example.test') }, 'Antigravity 1.5.14 manifest does not name its official linux-x64 archive.'],
    ['with an injected output', { url: `${antigravityUrl('1.5.14')}\nopencode=0.0.1` }, 'Antigravity 1.5.14 manifest does not name its official linux-x64 archive.'],
    ['without a build id', { url: antigravityUrl('1.5.14').replace('-5302690847260672', '-') }, 'Antigravity 1.5.14 manifest does not name its official linux-x64 archive.'],
    ['without a digest', { sha512: undefined }, 'Antigravity 1.5.14 manifest does not carry a SHA-512 digest.'],
    ['with a SHA-256 digest', { sha512: 'b'.repeat(64) }, 'Antigravity 1.5.14 manifest does not carry a SHA-512 digest.'],
  ])('fails when the Antigravity manifest is %s', async (_, change, message) => {
    const response = change instanceof Error ? change : { ...registry[antigravityManifest], ...change }
    await expect(buildVersions({ request: fixture({ [antigravityManifest]: response }) })).rejects.toThrow(message)
  })

  it('follows the Antigravity manifest into new releases', async () => {
    const versions = await buildVersions({ request: fixture({ [antigravityManifest]: { version: '2.0.0', url: antigravityUrl('2.0.0'), sha512: 'c'.repeat(128) } }) })
    expect(versions).toMatchObject({ 'antigravity': '2.0.0', 'antigravity-url': antigravityUrl('2.0.0'), 'antigravity-sha512': 'c'.repeat(128) })
  })

  it('fails when OpenCode latest moves below the oldest release its adapter supports', async () => {
    await expect(buildVersions({ request: fixture({ 'https://registry.npmjs.org/opencode-ai/latest': { version: '1.18.35' } }) }))
      .rejects
      .toThrow('OpenCode 1.18.35 on the latest channel is older than 1.19.0, the oldest release its adapter supports.')
  })
})

describe('build-versions command', () => {
  const preload = `globalThis.fetch = async (url) => Response.json(${JSON.stringify(registry)}[url]);`
  const run = (args, env = {}, setup = preload) => spawnSync(process.execPath, [
    '--import',
    `data:text/javascript,${encodeURIComponent(setup)}`,
    'scripts/release/cli-updates.mjs',
    ...args,
  ], { encoding: 'utf8', env: { ...process.env, ...env }, timeout: 10000 })

  it('emits exact JSON versions and appends the existing GitHub Actions outputs', () => {
    const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-build-versions-'))
    try {
      const output = path.join(directory, 'outputs')
      writeFileSync(output, 'existing=value\n')
      const result = run(['build-versions'], { GITHUB_OUTPUT: output })
      expect(result.status).toBe(0)
      expect(result.stderr).toBe('')
      expect(JSON.parse(result.stdout)).toEqual(resolved)
      expect(readFileSync(output, 'utf8')).toBe(`existing=value\ncodex=0.159.0\ngh=2.101.0\nclaude=${claudeVersion}\nopencode=1.19.4\nantigravity=1.5.14\nantigravity-url=${antigravityUrl('1.5.14')}\nantigravity-sha512=${antigravitySha512}\n`)
    }
    finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('fails discovery without emitting usable build outputs', () => {
    const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-build-versions-'))
    try {
      const output = path.join(directory, 'outputs')
      writeFileSync(output, 'existing=value\n')
      for (const [failure, message] of [
        ['new Response("unavailable", { status: 503 })', `Request to ${claudeRelease} failed: HTTP 503`],
        ['Promise.reject(new TypeError("fetch failed"))', `Request to ${claudeRelease} failed: fetch failed`],
        ['new Response("<html>proxy</html>")', `Request to ${claudeRelease} failed: Unexpected token '<', "<html>proxy</html>" is not valid JSON`],
      ]) {
        const result = run(['build-versions'], { GITHUB_OUTPUT: output }, `globalThis.fetch = async (url) => url === ${JSON.stringify(claudeRelease)} ? ${failure} : Response.json(${JSON.stringify(registry)}[url]);`)
        expect(result.status).toBe(1)
        expect(result.stdout).toBe('')
        // The failing source is named so an operator knows which registry to check.
        expect(result.stderr.trim()).toBe(message)
        expect(readFileSync(output, 'utf8')).toBe('existing=value\n')
      }
    }
    finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('rejects removed deployment commands before making any network request', () => {
    for (const args of [[], ['check'], ['deploy']]) {
      const result = run(args, {}, 'globalThis.fetch = () => { throw new Error("Unexpected network request"); };')
      expect(result.status).toBe(1)
      expect(result.stdout).toBe('')
      expect(result.stderr.trim()).toBe('Usage: cli-updates.mjs build-versions')
    }
  })
})
