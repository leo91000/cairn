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
import { parse } from 'yaml'
import { buildVersions, chrome, engines } from '../release/cli-updates.mjs'

// Claude Code's stable channel trails its latest channel.
const claudeVersion = '2.1.355'
const claudeRelease = 'https://registry.npmjs.org/@anthropic-ai/claude-code/latest'
const antigravityManifest = 'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json'
const antigravityUrl = version => `https://storage.googleapis.com/antigravity-public/antigravity-cli/${version}-5302690847260672/linux-x64/cli_linux_x64.tar.gz`
const antigravitySha512 = 'a'.repeat(128)
const chromeSha256 = 'd'.repeat(64)
const chromeFile = version => `pool/main/g/google-chrome-stable/google-chrome-stable_${version}-1_amd64.deb`

function chromeIndex({ version = '159.0.8154.112', file = chromeFile(version), sha256 = chromeSha256 } = {}) {
  return `Package: google-chrome-beta
Version: 160.0.8200.10-1
Filename: pool/main/g/google-chrome-beta/google-chrome-beta_160.0.8200.10-1_amd64.deb
SHA256: ${'e'.repeat(64)}

Package: google-chrome-stable
Version: ${version}-1
Architecture: amd64
Filename: ${file}
SHA256: ${sha256}
Description: The web browser from Google
`
}

const registry = {
  'https://registry.npmjs.org/@openai/codex/latest': { version: '0.159.0' },
  [claudeRelease]: { version: claudeVersion },
  'https://registry.npmjs.org/@anthropic-ai/claude-code/stable': { version: '2.1.352' },
  'https://registry.npmjs.org/@opencode/cli/latest': { version: '2.6.5' },
  'https://registry.npmjs.org/patchright/latest': { version: '1.66.1' },
  'https://api.github.com/repos/cli/cli/releases/latest': { tag_name: 'v2.101.0', draft: false, prerelease: false },
  [antigravityManifest]: { version: '1.5.14', url: antigravityUrl('1.5.14'), sha512: antigravitySha512 },
}
const resolved = {
  'codex': '0.159.0',
  'gh': '2.101.0',
  'claude': claudeVersion,
  'opencode': '2.6.5',
  'antigravity': '1.5.14',
  'patchright': '1.66.1',
  'chrome': '159.0.8154.112',
  'antigravity-url': antigravityUrl('1.5.14'),
  'antigravity-sha512': antigravitySha512,
  'chrome-url': `https://dl.google.com/linux/chrome/deb/${chromeFile('159.0.8154.112')}`,
  'chrome-sha256': chromeSha256,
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

const buildFixture = (options = {}) => buildVersions({ request: fixture(), requestText: async () => chromeIndex(), ...options })

describe('application image tool versions', () => {
  it('resolves every agent tool without Dockerfile version defaults', async () => {
    expect(await buildFixture({ request: fixture() })).toEqual(resolved)
    const dockerfile = readFileSync(new URL('../../Dockerfile', import.meta.url), 'utf8')
    for (const name of ['CODEX_VERSION', 'GH_VERSION', 'CLAUDE_VERSION', 'OPENCODE_VERSION', 'ANTIGRAVITY_VERSION', 'PATCHRIGHT_VERSION', 'CHROME_VERSION']) {
      expect(dockerfile).toMatch(new RegExp(`^ARG ${name}$`, 'm'))
      expect(dockerfile).toContain(`APP_${name}=$${name}`)
    }

    // Each engine is installed at the exact resolved version and checked before validation.
    // eslint-disable-next-line no-template-curly-in-string -- Docker expands these build arguments.
    expect(dockerfile).toContain('test "$(claude --version)" = "${CLAUDE_VERSION} (Claude Code)"')
    // eslint-disable-next-line no-template-curly-in-string -- Docker expands these build arguments.
    expect(dockerfile).toContain('test "$(codex --version)" = "codex-cli ${CODEX_VERSION}"')
    expect(dockerfile).toContain(`--allow-build ${engines.opencode.package} "${engines.opencode.package}@\${OPENCODE_VERSION}"`)
    expect(dockerfile).toContain('test "$(opencode --version)" = "opencode v$OPENCODE_VERSION"')
    // Antigravity is the exact archive its manifest named, checked by digest, and never updates itself.
    for (const name of ['ANTIGRAVITY_URL', 'ANTIGRAVITY_SHA512'])
      expect(dockerfile).toMatch(new RegExp(`^ARG ${name}$`, 'm'))
    expect(dockerfile).toContain('printf \'%s  /tmp/antigravity.tar.gz\\n\' "$ANTIGRAVITY_SHA512" | sha512sum --check -')
    expect(dockerfile).toContain('test "$(HOME=/tmp/antigravity-home agy --version)" = "$ANTIGRAVITY_VERSION"')
    expect(dockerfile).toMatch(/^ENV AGY_CLI_DISABLE_AUTO_UPDATE=true$/m)
    // Google Chrome is the exact package its APT index named, checked by digest.
    for (const name of ['CHROME_URL', 'CHROME_SHA256'])
      expect(dockerfile).toMatch(new RegExp(`^ARG ${name}$`, 'm'))
    expect(dockerfile).toContain('printf \'%s  /tmp/chrome.deb\\n\' "$CHROME_SHA256" | sha256sum --check -')
    expect(dockerfile).toContain('test "$(/opt/cairn-browser/chrome/chrome --version | xargs)" = "Google Chrome $CHROME_VERSION"')
  })

  it('shares the oldest Antigravity release its adapter supports', () => {
    const adapter = readFileSync(new URL('../../crates/installation/src/coding_agent/antigravity_runtime/mod.rs', import.meta.url), 'utf8')
    expect(adapter).toContain(`pub const MINIMUM: &str = "${engines.antigravity.minimum}";`)
  })

  it('follows Claude Code\'s latest channel without falling back to stable', async () => {
    const versions = await buildFixture({ request: fixture() })
    expect(versions.claude).toBe(claudeVersion)
    expect(engines.claude).toMatchObject({ package: '@anthropic-ai/claude-code', channel: 'latest', minimum: '2.1.280' })
  })

  it('shares the oldest OpenCode release its adapter supports', () => {
    const adapter = readFileSync(new URL('../../crates/installation/src/coding_agent/opencode_runtime/mod.rs', import.meta.url), 'utf8')
    expect(adapter).toContain(`pub const MINIMUM: &str = "${engines.opencode.minimum}";`)
  })

  it('passes the resolved exact versions into the CI image that is smoke-tested', () => {
    const jobs = parse(readFileSync(new URL('../../.github/workflows/ci.yaml', import.meta.url), 'utf8')).jobs
    const resolve = jobs.resolve.steps.find(step => step.id === 'tools')
    const release = jobs.resolve.steps.find(step => step.id === 'resolve')
    const record = jobs.publish.steps.find(step => step.name === 'Record the validated image')
    const recordScript = readFileSync(new URL('../ci/record-release-evidence.mjs', import.meta.url), 'utf8')
    const builds = [jobs.image.steps.find(step => step.id === 'build'), jobs['image-cache'].steps.find(step => step.with?.['build-args']?.includes('CODEX_VERSION'))]
    expect(resolve.run).toBe('node scripts/release/cli-updates.mjs build-versions')
    expect(jobs.resolve.steps.indexOf(resolve)).toBeLessThan(jobs.resolve.steps.indexOf(release))
    expect(record.run).toBe('node scripts/ci/record-release-evidence.mjs')
    for (const [tool, name] of Object.entries({
      codex: 'CODEX_VERSION',
      gh: 'GH_VERSION',
      claude: 'CLAUDE_VERSION',
      opencode: 'OPENCODE_VERSION',
      antigravity: 'ANTIGRAVITY_VERSION',
      patchright: 'PATCHRIGHT_VERSION',
      chrome: 'CHROME_VERSION',
    })) {
      const output = `\${{ needs.resolve.outputs.${tool} }}`
      expect(jobs.resolve.outputs[tool]).toBe(`\${{ steps.tools.outputs.${tool} }}`)
      expect(release.env[name]).toBe(jobs.resolve.outputs[tool])
      for (const build of builds)
        expect(build.with['build-args']).toContain(`${name}=${output}\n`)
      expect(record.env[name]).toBe(output)
      expect(recordScript).toContain(`${tool}: process.env.${name}`)
    }

    // The image downloads exactly the archive and digest the resolve job read.
    for (const [output, name] of [['antigravity-url', 'ANTIGRAVITY_URL'], ['antigravity-sha512', 'ANTIGRAVITY_SHA512'], ['chrome-url', 'CHROME_URL'], ['chrome-sha256', 'CHROME_SHA256']]) {
      expect(jobs.resolve.outputs[output]).toBe(`\${{ steps.tools.outputs.${output} }}`)
      for (const build of builds)
        expect(build.with['build-args']).toContain(`${name}=\${{ needs.resolve.outputs.${output} }}\n`)
    }
  })

  it('qualifies the native engines that CI resolved, and a rollback to the served release', () => {
    const jobs = parse(readFileSync(new URL('../../.github/workflows/ci.yaml', import.meta.url), 'utf8')).jobs
    const expression = value => `\${{ ${value} }}`
    const served = jobs.resolve.steps.find(step => step.id === 'served')
    expect(served.run).toBe('node scripts/release/served-tools.mjs')
    expect(served.env.CAIRN_BEACON_ORIGIN).toBe(expression('vars.CAIRN_BEACON_ORIGIN'))
    // Evidence records the served releases the rollback checks used, or null when
    // production was unknown, which prevents its reuse.
    const record = jobs.publish.steps.find(step => step.name === 'Record the validated image')
    // Reuse compares recorded rollback targets with the release served now.
    const reuse = jobs.resolve.steps.find(step => step.id === 'resolve')
    expect(jobs.resolve.steps.indexOf(served)).toBeLessThan(jobs.resolve.steps.indexOf(reuse))
    for (const output of ['found', 'codex', 'claude', 'opencode']) {
      expect(jobs.resolve.outputs[`served-${output}`]).toBe(expression(`steps.served.outputs.${output}`))
      expect(record.env[`SERVED_${output.toUpperCase()}`]).toBe(expression(`needs.resolve.outputs.served-${output}`))
      expect(reuse.env[`SERVED_${output.toUpperCase()}`]).toBe(expression(`steps.served.outputs.${output}`))
    }

    const qualification = jobs['cli-qualification']
    expect(qualification).toBeDefined()
    expect(qualification.needs).toEqual(['resolve', 'backend'])
    expect(qualification.if).toContain('inputs.backend-only != true')
    expect(qualification.if).toContain('inputs.ci-diagnostic == \'none\' || inputs.ci-diagnostic == \'\'')
    expect(qualification.if).toContain('needs.backend.result == \'success\'')
    expect(qualification.if).toContain('needs.resolve.result == \'success\'')

    for (const step of ['OpenCode', 'Claude Code']) {
      const run = qualification.steps.find(candidate => candidate.name === `Qualify the resolved ${step} release against its native adapter`).run
      expect(run).toMatch(/served=\$\(node scripts\/release\/served-tools\.mjs rollback-target (opencode|claude) /)
    }

    const opencode = qualification.steps.find(step => step.name === 'Qualify the resolved OpenCode release against its native adapter')
    expect(opencode.run).toContain(`--allow-scripts=${engines.opencode.package} "${engines.opencode.package}@$1"`)
    expect(opencode.run).toContain('--version)" = "opencode v$1"')
    expect(opencode.shell).toBe('bash')
    expect(opencode.run).toContain('OPENCODE_V1_BIN="$previous" native native_cli_migrates_v1_and_rolls_back')
    expect(opencode.run).toContain('grep -Fxq "test $1 ... ok"')
    expect(opencode.env).toEqual({
      OPENCODE_VERSION: expression('needs.resolve.outputs.opencode'),
      SERVED_OPENCODE: expression('needs.resolve.outputs.served-opencode'),
    })
    const claude = qualification.steps.find(step => step.name === 'Qualify the resolved Claude Code release against its native adapter')
    expect(claude.env).toEqual({
      CLAUDE_VERSION: expression('needs.resolve.outputs.claude'),
      SERVED_CLAUDE: expression('needs.resolve.outputs.served-claude'),
    })
    for (const test of ['native_cli_lists_its_model_catalog_without_inference', 'native_cli_executes_and_resumes_a_session_against_a_local_model'])
      expect(claude.run).toContain(test)
    for (const test of ['native_cli_lists_providers_and_models', 'pinned_native_cli_executes_and_resumes_without_global_plugins'])
      expect(opencode.run).toContain(test)
    const codex = qualification.steps.find(step => step.name === 'Qualify the resolved Codex release against its native adapter')
    expect(codex.run).toContain('rollback-target codex "$SERVED_CODEX" "$CODEX_VERSION"')
    expect(codex.run).toContain('native codex native_codex_loads_the_requested_context_window_and_compaction_threshold')
    expect(codex.run).toContain('CODEX_NATIVE_BIN="$1" CODEX_NATIVE_RESUME_BIN="$2" native native_codex native_codex_resumes_with_history_mcp_and_approval_policy')
    expect(codex.run).toContain('qualify "$resolved" "$resolved"')
    expect(codex.run).toContain('qualify "$previous" "$resolved"')
    expect(codex.run).toContain('qualify "$resolved" "$previous"')
    // Only Antigravity's current release is downloadable, so it is the one qualified.
    const antigravity = qualification.steps.find(step => step.name === 'Qualify the resolved Antigravity release against its native adapter')
    expect(antigravity.env).toEqual({
      ANTIGRAVITY_VERSION: expression('needs.resolve.outputs.antigravity'),
      ANTIGRAVITY_URL: expression('needs.resolve.outputs.antigravity-url'),
      ANTIGRAVITY_SHA512: expression('needs.resolve.outputs.antigravity-sha512'),
    })
    expect(antigravity.run).toContain('sha512sum --check -')
    expect(antigravity.run).toContain('node scripts/dev/test-backend.mjs -p cairn-installation --test antigravity -- --ignored')
    expect(antigravity.run).toContain('ANTIGRAVITY_NATIVE_BIN="$directory/bin/agy"')
    // Images require both the backend workload and its separate CLI qualifications.
    for (const name of ['backend', 'cli-qualification']) {
      expect(jobs.publish.needs).toContain(name)
      expect(jobs.publish.if).toContain(`needs.${name}.result == 'success'`)
      expect(jobs['backend-migration-qualification'].needs).toContain(name)
    }

    expect(jobs['backend-migration-qualification'].if).toContain('needs.backend.result == \'success\'')
    expect(jobs['backend-migration-qualification'].if).toContain('inputs.backend-only == true || needs.cli-qualification.result == \'success\'')
  })

  it('holds an engine at an exact version given as its channel', async () => {
    const channel = engines.opencode.channel
    engines.opencode.channel = '2.6.4'
    try {
      expect((await buildFixture({ request: fixture({ 'https://registry.npmjs.org/@opencode/cli/2.6.4': { version: '2.6.4' } }) })).opencode).toBe('2.6.4')
      await expect(buildFixture({
        request: fixture({ 'https://registry.npmjs.org/@opencode/cli/2.6.4': { version: '2.6.5' } }),
      })).rejects.toThrow('resolved 2.6.5 instead of pinned version 2.6.4')
    }
    finally {
      engines.opencode.channel = channel
    }
  })

  it('deploys a release only while production serves what its rollback checks used', () => {
    const jobs = parse(readFileSync(new URL('../../.github/workflows/ci.yaml', import.meta.url), 'utf8')).jobs
    const guard = jobs.deploy.steps.findIndex(step => step.run === 'node scripts/release/served-tools.mjs verify-served')
    const deploy = jobs.deploy.steps.findIndex(step => step.name === 'Deploy the published image and verify the running commit')
    expect(guard).toBeGreaterThan(0)
    expect(guard).toBeLessThan(deploy)
    expect(jobs.deploy.steps[guard].env).toMatchObject({
      SERVED_FOUND: `\${{ needs.resolve.outputs.served-found }}`,
      SERVED_CODEX: `\${{ needs.resolve.outputs.served-codex }}`,
      CODEX_VERSION: `\${{ needs.resolve.outputs.codex }}`,
      SERVED_CLAUDE: `\${{ needs.resolve.outputs.served-claude }}`,
      CLAUDE_VERSION: `\${{ needs.resolve.outputs.claude }}`,
    })
  })

  it('authenticates only GitHub discovery and keeps npm requests public', async () => {
    const requests = []
    const request = fixture()
    await buildFixture({
      githubToken: 'fixture-token',
      request: async (url, options) => {
        requests.push({ url, options })
        return request(url)
      },
    })
    expect(requests).toEqual(expect.arrayContaining([
      { url: 'https://registry.npmjs.org/@openai/codex/latest', options: undefined },
      { url: claudeRelease, options: undefined },
      { url: 'https://registry.npmjs.org/@opencode/cli/latest', options: undefined },
      { url: 'https://registry.npmjs.org/patchright/latest', options: undefined },
      { url: antigravityManifest, options: undefined },
      {
        url: 'https://api.github.com/repos/cli/cli/releases/latest',
        options: { headers: { Accept: 'application/vnd.github+json', authorization: 'Bearer fixture-token' } },
      },
    ]))
    expect(requests).toHaveLength(6)
  })

  it('rejects unstable releases and failed discovery before building', async () => {
    await expect(buildFixture({
      request: async () => {
        throw new Error('Registry unavailable')
      },
    })).rejects.toThrow('Registry unavailable')
    await expect(buildFixture({ request: fixture({ 'https://registry.npmjs.org/@openai/codex/latest': { version: '0.159.0-beta' } }) })).rejects.toThrow('Codex latest channel is not a stable release.')
    for (const flag of ['draft', 'prerelease']) {
      await expect(buildFixture({ request: fixture({ 'https://api.github.com/repos/cli/cli/releases/latest': { ...registry['https://api.github.com/repos/cli/cli/releases/latest'], [flag]: true } }) })).rejects.toThrow(/not stable/)
    }
  })

  it.each([
    ['a prerelease', { version: '2.2.0-beta.1' }, 'Claude Code latest channel is not a stable release.'],
    ['missing', new Error(`Request to ${claudeRelease} failed: HTTP 404`), 'failed: HTTP 404'],
    ['malformed', { name: '@anthropic-ai/claude-code' }, 'Claude Code latest channel is not a stable release.'],
    ['deprecated', { version: claudeVersion, deprecated: 'Use 2.1.324' }, `Claude Code ${claudeVersion} on the latest channel is deprecated.`],
    ['older than its adapter supports', { version: '2.1.279' }, 'Claude Code 2.1.279 on the latest channel is older than 2.1.280, the oldest release its adapter supports.'],
  ])('fails when the Claude Code latest channel is %s', async (_, response, message) => {
    await expect(buildFixture({ request: fixture({ [claudeRelease]: response }) })).rejects.toThrow(message)
  })

  it('follows the Codex and OpenCode channels into new major and minor releases', async () => {
    const versions = await buildFixture({
      request: fixture({
        'https://registry.npmjs.org/@openai/codex/latest': { version: '1.0.0' },
        'https://registry.npmjs.org/@opencode/cli/latest': { version: '2.7.0' },
      }),
    })
    // Only channel releases are built; the package lists are never consulted.
    expect(versions).toMatchObject({ codex: '1.0.0', opencode: '2.7.0' })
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
    await expect(buildFixture({ request: fixture({ [antigravityManifest]: response }) })).rejects.toThrow(message)
  })

  it('follows the Antigravity manifest into new releases', async () => {
    const versions = await buildFixture({ request: fixture({ [antigravityManifest]: { version: '2.0.0', url: antigravityUrl('2.0.0'), sha512: 'c'.repeat(128) } }) })
    expect(versions).toMatchObject({ 'antigravity': '2.0.0', 'antigravity-url': antigravityUrl('2.0.0'), 'antigravity-sha512': 'c'.repeat(128) })
  })

  it.each([
    ['without a stable package', '', 'Google Chrome index does not name a stable release.'],
    ['malformed', chromeIndex({ version: '159.0' }), 'Google Chrome index does not name a stable release.'],
    ['for another release', chromeIndex({ file: chromeFile('158.0.8000.1') }), 'Google Chrome 159.0.8154.112 index does not name its official amd64 package.'],
    ['hosted elsewhere', chromeIndex({ file: 'https://example.test/chrome.deb' }), 'Google Chrome 159.0.8154.112 index does not name its official amd64 package.'],
    ['without a digest', chromeIndex({ sha256: 'f'.repeat(40) }), 'Google Chrome 159.0.8154.112 index does not carry a SHA-256 digest.'],
  ])('fails when the Google Chrome index is %s', async (_, index, message) => {
    await expect(buildFixture({ requestText: async () => index })).rejects.toThrow(message)
  })

  it('reads the Google Chrome package from its APT index', async () => {
    const requests = []
    await buildFixture({
      requestText: async (url) => {
        requests.push(url)
        return chromeIndex()
      },
    })
    expect(requests).toEqual([chrome.index])
  })

  it('fails when OpenCode latest moves below the oldest release its adapter supports', async () => {
    await expect(buildFixture({ request: fixture({ 'https://registry.npmjs.org/@opencode/cli/latest': { version: '2.6.3' } }) }))
      .rejects
      .toThrow('OpenCode 2.6.3 on the latest channel is older than 2.6.4, the oldest release its adapter supports.')
  })
})

describe('build-versions command', () => {
  const preload = `globalThis.fetch = async (url) => url === ${JSON.stringify(chrome.index)} ? new Response(${JSON.stringify(chromeIndex())}) : Response.json(${JSON.stringify(registry)}[url]);`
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
      expect(readFileSync(output, 'utf8')).toBe(`existing=value\ncodex=0.159.0\ngh=2.101.0\nclaude=${claudeVersion}\nopencode=2.6.5\nantigravity=1.5.14\npatchright=1.66.1\nchrome=159.0.8154.112\nantigravity-url=${antigravityUrl('1.5.14')}\nantigravity-sha512=${antigravitySha512}\nchrome-url=${resolved['chrome-url']}\nchrome-sha256=${chromeSha256}\n`)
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
        const result = run(['build-versions'], { GITHUB_OUTPUT: output }, `globalThis.fetch = async (url) => url === ${JSON.stringify(claudeRelease)} ? ${failure} : url === ${JSON.stringify(chrome.index)} ? new Response(${JSON.stringify(chromeIndex())}) : Response.json(${JSON.stringify(registry)}[url]);`)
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
