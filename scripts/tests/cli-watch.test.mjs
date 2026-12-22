import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { describe, expect, it } from 'vitest'
import { parse } from 'yaml'
import { engines } from '../release/cli-updates.mjs'
import { watch } from '../release/cli-watch.mjs'

const npm = 'https://registry.npmjs.org'
const codex = `${npm}/@openai/codex/latest`
const stable = `${npm}/@anthropic-ai/claude-code/stable`
const latest = `${npm}/@anthropic-ai/claude-code/latest`
const legacy = `${npm}/opencode-ai/latest`
const modern = `${npm}/@opencode/cli/latest`
const cli = 'https://antigravity.google/docs/changelog.md'
const google = {
  version: '1.6.0',
  sha512: 'a'.repeat(128),
  url: 'https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.0-123/linux-x64/cli_linux_x64.tar.gz',
}
const github = 'https://api.github.com/repos/openai/codex/releases/latest'
const release = {
  tag_name: 'rust-v0.180.0',
  draft: false,
  prerelease: false,
  body: '## New Features\n- MCP supports image tools\n## Breaking changes\n- The old method is gone\n## Bug fixes\n- Fixed sandbox leaks',
}
const production = 'https://cairn.build/install/release'
const registry = 'https://ghcr.io/v2/leo91000/cairn'
const cdn = 'https://pkg-containers.githubusercontent.com/config?private=hidden'
const digest = value => `sha256:${createHash('sha256').update(value).digest('hex')}`
const config = JSON.stringify({ config: { Env: ['APP_CODEX_VERSION=0.179.0', 'APP_CLAUDE_VERSION=2.1.345', 'APP_OPENCODE_VERSION=1.19.6', 'APP_ANTIGRAVITY_VERSION=1.6.0'] } })
const manifest = JSON.stringify({ config: { digest: digest(config) } })
const blob = `${registry}/blobs/${digest(config)}`

function fixture(changes = {}) {
  const sources = {
    [production]: { image: `ghcr.io/leo91000/cairn@${digest(manifest)}` },
    'https://ghcr.io/token?scope=repository:leo91000/cairn:pull': { token: 'fixture-only' },
    [`${registry}/manifests/${digest(manifest)}`]: manifest,
    [blob]: () => Response.redirect(cdn, 307),
    [cdn]: config,
    [codex]: { name: '@openai/codex', version: '0.180.0' },
    [stable]: { name: '@anthropic-ai/claude-code', version: '2.1.345' },
    [latest]: { name: '@anthropic-ai/claude-code', version: '2.1.352' },
    [legacy]: { name: 'opencode-ai', version: '1.19.6' },
    [modern]: { name: '@opencode/cli', version: '2.6.4' },
    [engines.antigravity.manifest]: google,
    [cli]: '## Antigravity App\n### [v5.0.0]\n* Added app models\n## Antigravity CLI\n### [v1.5.30](/releases)\n* Fixed ACP permission handling\n### [v1.5.29]\n* Added older models\n## IDE extensions\n* Added IDE models',
    [github]: release,
    'https://api.github.com/repos/anomalyco/opencode/releases/latest': { ...release, tag_name: 'v2.6.4', body: '### Core\n- Add provider APIs\n### Desktop\n- Removed GUI support' },
    'https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md': '# Changelog\n## 2.1.352\n- Added MCP permission filters\n## 2.1.345\n- Fixed headless resume',
    ...changes,
  }
  const calls = []

  async function fetch(url, options) {
    calls.push({ url, options })
    const source = sources[url]
    if (typeof source === 'function')
      return source(options)
    return typeof source === 'string' ? new Response(source) : Response.json(source)
  }

  return { calls, fetch }
}

describe('engine watch', () => {
  it('distinguishes production, build policy, the stable comparison and both package lines', async () => {
    const { fetch, calls } = fixture()
    const { markdown, incomplete } = await watch({ fetch })
    expect(incomplete).toBe(false)
    expect(markdown).toContain('Served **0.179.0**. Build policy [@openai/codex@latest]')
    expect(markdown).toContain('**0.180.0** (vs served — newer)')
    expect(markdown).toContain('Build policy [@anthropic-ai/claude-code@latest]')
    expect(markdown).toContain('[@anthropic-ai/claude-code@stable]')
    expect(markdown).toContain('**2.1.345** (vs build — older)')
    expect(markdown).toContain('**2.1.352** (vs served — newer)')
    expect(markdown).toContain('Added MCP permission filters')
    expect(markdown).toContain('**Coverage gap** — published notes 1.5.30 are older')
    expect(markdown).not.toMatch(/app models|older models|IDE models|GUI support/)
    expect(markdown).toContain('https://github.com/openai/codex/releases/tag/rust-v0.180.0')
    expect(markdown).toContain('https://github.com/anomalyco/opencode/releases/tag/v2.6.4')
    expect(markdown).toContain('**Breaking change candidate** — `The old method is gone`')
    expect(markdown).toContain('**New capability** — `MCP supports image tools`')
    expect(markdown).toContain('narrowing the stream-json fallback')
    expect(markdown.indexOf('**P1**')).toBeLessThan(markdown.indexOf('**P2**'))
    expect(markdown.indexOf('**P2**')).toBeLessThan(markdown.indexOf('**P3**'))
    expect(calls).toHaveLength(15)
    for (const { url, options } of calls) {
      expect(options.redirect).toBe('manual')
      expect(options.signal).toBeInstanceOf(AbortSignal)
      if (!url.startsWith(registry))
        expect(options.headers?.Authorization).toBeUndefined()
    }
  })

  it('keeps latest visible during a temporary Claude rollback', async () => {
    const original = engines.claude
    try {
      engines.claude = { ...original, channel: 'stable' }
      const { markdown } = await watch(fixture())
      expect(markdown).toContain('Build policy [@anthropic-ai/claude-code@stable]')
      expect(markdown).toContain('**2.1.352** (vs build — newer)')
      expect(markdown).toContain('Fixed headless resume')
      expect(markdown).toContain('Added MCP permission filters')
    }
    finally {
      engines.claude = original
    }
  })

  it.each(['opencode-ai', '@opencode/cli'])('tracks the active OpenCode package %s', async (pkg) => {
    const original = engines.opencode
    try {
      engines.opencode = { ...original, package: pkg, minimum: pkg === 'opencode-ai' ? '1.19.0' : '2.0.0' }
      const { markdown } = await watch(fixture())
      expect(markdown).toContain(`Build policy [${pkg}@latest]`)
      expect(markdown).toContain('[opencode-ai@latest]')
      expect(markdown).toContain('[@opencode/cli@latest]')
      expect(markdown).toContain(pkg === 'opencode-ai' ? 'Qualify the v2 package migration' : 'Qualify the major version transition')
    }
    finally {
      engines.opencode = original
    }
  })

  it('reports a withdrawal and distinguishes a channel below the minimum', async () => {
    const { markdown } = await watch(fixture({
      [codex]: { name: '@openai/codex', version: '0.99.0' },
      [latest]: { name: '@anthropic-ai/claude-code', version: '2.1.1' },
    }))
    expect(markdown).toContain('**0.99.0** (vs served — older)')
    expect(markdown).toContain('**P1** [**Codex**](#codex) — Qualify 0.179.0 → 0.99.0')
    expect(markdown).toContain('below adapter minimum')
    expect(markdown).toContain('no build notes for 2.1.1')
  })

  it('keeps upstream text in bounded inert code spans and ignores supplied links', async () => {
    const body = `- Added MCP support \` <img> [bad](https://evil.invalid) ::warning:: @owner \u202E\u001B ${'x'.repeat(10000)}\n# spoof`
    const { markdown } = await watch(fixture({
      [github]: { ...release, body, html_url: 'https://evil.invalid' },
    }))
    expect(markdown).toContain('**New capability** — `Added MCP support')
    expect(markdown).not.toMatch(/evil|<img>|\[bad\]|::|@owner|\u202E|spoof|x{201}/)
    expect(markdown.match(/Added MCP support.*/)[0].match(/`/g)).toHaveLength(1)
  })

  it.each([
    [github, { ...release, prerelease: true }, 'unexpected GitHub release'],
    [github, { ...release, tag_name: 'rust-v1.2.3/hidden' }, 'invalid release version'],
    [github, { ...release, body: '<html>hidden</html>' }, 'unrecognized release notes'],
    [latest, { name: 'hidden', version: '1.2.3' }, 'unexpected npm package'],
    [latest, { name: '@anthropic-ai/claude-code', version: '2.1.3-hidden' }, 'invalid release version'],
    [latest, { name: '@anthropic-ai/claude-code', deprecated: 'hidden' }, 'deprecated npm release'],
    [stable, () => new Response('hidden', { status: 429 }), 'HTTP 429'],
    [engines.antigravity.manifest, { ...google, url: 'https://hidden' }, 'invalid archive metadata'],
    [cli, '## Antigravity App\n### [v1.0.0]\n- hidden', 'missing changelog headings'],
    [cdn, 'hidden', 'Served image — invalid source data'],
    [blob, () => Response.redirect('https://hidden', 307), 'unexpected registry redirect'],
    [modern, () => Response.redirect('https://hidden', 302), 'HTTP 302'],
    [codex, 'hidden', 'invalid source data'],
    [codex, () => new Response('hidden'.repeat(800000)), 'response exceeds 4 MiB'],
    [codex, () => { throw new Error('hidden') }, 'network failure'],
  ])('isolates malformed or unavailable %s (%#)', async (url, source, error) => {
    const { fetch, calls } = fixture({ [url]: source })
    const { markdown, incomplete } = await watch({ fetch })
    expect(incomplete).toBe(true)
    expect(markdown).toContain(error)
    expect(markdown).toContain('Add provider APIs')
    expect(markdown).not.toMatch(/hidden|fixture-only/)
    expect(calls.some(call => call.url.startsWith('https://hidden'))).toBe(false)
  })

  it('bounds time spent reading a stalled body', async () => {
    const { fetch } = fixture({
      [github]: ({ signal }) => new Response(new ReadableStream({
        start(controller) {
          signal.addEventListener('abort', () => controller.error(signal.reason))
        },
      })),
    })
    const result = await watch({ fetch, timeout: 50 })
    expect(result.incomplete).toBe(true)
    expect(result.markdown).toContain('Codex notes — deadline exceeded')
  })
})

it('only reads on schedule or dispatch, preserving a partial summary and failed status for upload', () => {
  const workflow = parse(readFileSync('.github/workflows/cli-watch.yaml', 'utf8'))
  expect(workflow.on).toEqual({ schedule: [{ cron: '37 6 * * *' }], workflow_dispatch: null })
  expect(workflow.permissions).toEqual({ contents: 'read' })
  const { steps } = workflow.jobs.watch
  expect(steps[0].with['persist-credentials']).toBe(false)
  expect(steps[3]).toMatchObject({ if: 'always()', with: { path: 'cli-watch.md' } })
  expect(JSON.stringify(workflow)).not.toMatch(/secrets|write-all|issues:|github.token/i)

  const cwd = mkdtempSync(join(tmpdir(), 'cli-watch-'))
  try {
    writeFileSync(join(cwd, 'offline.mjs'), 'globalThis.fetch = () => { throw new Error("hidden") }')
    const script = steps[2].run.replace('scripts/release/cli-watch.mjs', JSON.stringify(join(process.cwd(), 'scripts/release/cli-watch.mjs')))
    const result = spawnSync('bash', ['-e', '-c', script], {
      cwd,
      env: { PATH: process.env.PATH, NODE_OPTIONS: '--import=./offline.mjs', GITHUB_STEP_SUMMARY: 'summary' },
      encoding: 'utf8',
      timeout: 5000,
    })
    expect(result.status).toBe(1)
    expect(result.stdout + result.stderr).toBe('')
    const summary = readFileSync(join(cwd, 'summary'), 'utf8')
    expect(summary).toContain('Incomplete sources')
    expect(summary).not.toContain('hidden')
    expect(summary).toBe(readFileSync(join(cwd, 'cli-watch.md'), 'utf8'))
  }
  finally {
    rmSync(cwd, { force: true, recursive: true })
  }
})
