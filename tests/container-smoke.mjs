import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import process from 'node:process'
import { setTimeout } from 'node:timers/promises'
import { promisify } from 'node:util'
import agentWire from '../packages/contracts/generated/agent-wire.json' with { type: 'json' }
import { startBeacon } from './beacon-smoke.mjs'
import { cleanupSmoke } from './smoke-cleanup.mjs'

const exec = promisify(execFile)
const name = `cairn-smoke-${randomUUID().slice(0, 8)}`
const volumes = ['data', 'home', 'workspaces'].map(
  suffix => `${name}-${suffix}`,
)

async function main() {
  const beacon = await startBeacon()

  function docker(...args) {
    return exec('docker', ['--context', 'default', ...args], {
      timeout: args[0] === 'run' ? 180000 : 60000,
      env: {
        ...process.env,
        CAIRN_BEACON_ORIGIN: beacon.origin,
        CAIRN_INSTALLATION_CLAIM_CODE: beacon.claimCode,
      },
    })
  }

  let cleaned
  try {
    await docker(
      'run',
      '-d',
      '-e',
      'WORKER_ENABLED=false',
      ...(process.env.GITHUB_TOKEN ? ['-e', 'GITHUB_TOKEN'] : []),
      '--name',
      name,
      '--network',
      'host',
      '-e',
      'HOST=127.0.0.1',
      '-e',
      'CAIRN_BEACON_ORIGIN',
      '-e',
      'CAIRN_INSTALLATION_CLAIM_CODE',
      '-v',
      `${volumes[0]}:/data`,
      '-v',
      `${volumes[1]}:/home/node`,
      '-v',
      `${volumes[2]}:/workspaces`,
      process.argv[2] || 'cairn-installation:test',
    )
    const url = 'http://127.0.0.1:4310'

    async function ready() {
      for (let i = 0; i < 60; i++) {
        if (
          await fetch(`${url}/health`)
            .then(r => r.ok)
            .catch(() => false)
        ) {
          return
        }

        await setTimeout(200)
      }

      throw new Error('Container did not become healthy')
    }

    await ready()
    const healthDeadline = Date.now() + 15000
    while ((await docker('inspect', '--format', '{{.State.Health.Status}}', name)).stdout.trim() !== 'healthy') {
      assert.ok(Date.now() < healthDeadline, 'Docker health check did not become healthy promptly')
      await setTimeout(200)
    }

    const health = await fetch(`${url}/health`)
    assert.equal(health.headers.get('cache-control'), 'no-store')
    const version = await health.json()
    // CI passes the versions it resolved; the image must report and run exactly those.
    for (const [tool, variable] of Object.entries({
      codex: 'CODEX_VERSION',
      gh: 'GH_VERSION',
      claude: 'CLAUDE_VERSION',
      opencode: 'OPENCODE_VERSION',
      antigravity: 'ANTIGRAVITY_VERSION',
      patchright: 'PATCHRIGHT_VERSION',
      chrome: 'CHROME_VERSION',
    })) {
      assert.match(version.tools[tool] ?? '', tool === 'chrome' ? /^\d+(?:\.\d+){3}$/ : /^\d+\.\d+\.\d+$/, `${tool} version is recorded`)
      if (process.env[variable])
        assert.equal(version.tools[tool], process.env[variable], `${tool} is the resolved release`)
    }

    const claudeVersion = (await docker('exec', name, 'claude', '--version')).stdout.trim()
    assert.equal(claudeVersion, `${version.tools.claude} (Claude Code)`, 'official Claude Code CLI is installed')
    const opencodeVersion = (await docker('exec', name, 'opencode', '--version')).stdout.trim()
    assert.equal(opencodeVersion, `opencode v${version.tools.opencode}`, 'official OpenCode CLI is installed')
    // Antigravity writes state under HOME even for --version; keep it out of the persistent home.
    const antigravityVersion = (await docker('exec', name, 'sh', '-c', 'home=$(mktemp -d) && HOME="$home" agy --version && rm -rf "$home"')).stdout.trim()
    assert.equal(antigravityVersion, version.tools.antigravity, 'official Antigravity CLI is installed')
    assert.equal((await docker('exec', name, 'printenv', 'AGY_CLI_DISABLE_AUTO_UPDATE')).stdout.trim(), 'true', 'Antigravity never updates itself')
    // Native nodes receive every engine, Antigravity included, in one bundle.
    const nativeTools = (await docker('exec', name, 'python3', '-c', 'import json,zipfile; print(json.dumps(json.loads(zipfile.ZipFile("/opt/cairn-native-tools.zip").read("manifest.json"))))')).stdout
    assert.deepEqual(JSON.parse(nativeTools).files.map(file => file.path).sort(), ['bin/agy', 'bin/claude', 'bin/codex', 'bin/codex-code-mode-host', 'bin/gh', 'bin/node', 'bin/opencode'], 'native tool bundle is published')
    const nativeBrowser = (await docker('exec', name, 'python3', '-c', 'import json,zipfile; print(json.dumps(json.loads(zipfile.ZipFile("/opt/cairn-native-browser.zip").read("manifest.json"))))')).stdout
    const nativeBrowserManifest = JSON.parse(nativeBrowser)
    assert.equal(nativeBrowserManifest.patchright, version.tools.patchright, 'native browser bundle matches Patchright version')
    for (const file of ['mcp-server.mjs', 'chrome/chrome'])
      assert.ok(nativeBrowserManifest.files.some(entry => entry.path === file), `native browser bundle contains ${file}`)
    assert.equal(typeof version.commit, 'string')
    const expectedCommit = process.env.SMOKE_COMMIT || process.env.GITHUB_SHA
    if (expectedCommit)
      assert.equal(version.commit, expectedCommit)
    assert.equal((await fetch(`${url}/api/hook-rules`)).status, 401)
    assert.equal((await fetch(`${url}/api/setup`, { method: 'POST' })).status, 401)
    const headers = beacon.headers
    let installations
    for (let attempt = 0; ; attempt++) {
      assert.ok(attempt < 100, 'Image must claim and connect through the real Beacon')
      installations = await fetch(`${beacon.origin}/api/account/session`, { headers }).then(response => response.json())
      if (installations.installations.length) {
        const probe = await fetch(`${beacon.origin}/api/installations/${installations.installations[0].id}/api/agents`, { headers })
        if (probe.ok)
          break
      }

      await setTimeout(200)
    }

    const api = `${beacon.origin}/api/installations/${installations.installations[0].id}/api`
    const saved = await fetch(`${api}/agents`, {
      method: 'POST',
      headers,
      body: JSON.stringify({
        ...agentWire.creates[0],
        creationId: randomUUID(),
        settings: { ...agentWire.creates[0].settings, name: 'Persistent profile' },
      }),
    })
    assert.equal(saved.status, 200)
    const savedAgent = await saved.json()
    assert.equal(
      (await docker('exec', name, 'id', '-u')).stdout.trim(),
      '1000',
    )
    assert.match(
      (await docker('exec', name, 'pnpm', '--version')).stdout,
      /^12\./,
    )
    const codexVersion = (await docker('exec', name, 'codex', '--version')).stdout.trim()
    assert.equal(codexVersion, `codex-cli ${version.tools.codex}`)
    const ghVersion = (await docker('exec', name, 'gh', '--version')).stdout
    assert.ok(ghVersion.startsWith(`gh version ${version.tools.gh} `))
    if (version.toolkit) {
      const toolkitProbe = await readFile(new URL('./toolkit-probe.mjs', import.meta.url), 'utf8')
      const result = await exec('docker', ['--context', 'default', 'exec', name, '/usr/local/bin/node', '--input-type=module', '-e', toolkitProbe], { timeout: 240000, maxBuffer: 1024 * 1024 })
      process.stdout.write(result.stdout)
    }

    const browserProbe = await readFile(new URL('./browser-smoke.mjs', import.meta.url), 'utf8')
    const packageJson = JSON.parse(await readFile(new URL('../package.json', import.meta.url), 'utf8'))
    const browsers = await exec('docker', ['--context', 'default', 'exec', name, 'node', '--input-type=module', '-e', browserProbe, packageJson.devDependencies['@playwright/test']], { timeout: 240000, maxBuffer: 1024 * 1024 })
    process.stdout.write(browsers.stdout)

    const patchrightProbe = await readFile(new URL('./patchright-smoke.mjs', import.meta.url), 'utf8')
    const patchrightResult = await exec('docker', ['--context', 'default', 'exec', name, 'node', '--input-type=module', '-e', patchrightProbe], { timeout: 240000, maxBuffer: 1024 * 1024 })
    process.stdout.write(patchrightResult.stdout)
    await docker('restart', name)
    await ready()
    let agents
    for (let attempt = 0; ; attempt++) {
      const response = await fetch(`${api}/agents`, { headers })
      if (response.ok) {
        agents = (await response.json()).agents
        break
      }

      assert.ok(attempt < 100, 'Relayed data must return after the exact image restarts')
      await setTimeout(200)
    }

    assert.equal(agents.find(agent => agent.id === savedAgent.id)?.name, 'Persistent profile')
    assert.equal((await fetch(`${url}/api/session`)).status, 401)
    const page = await fetch(url)
    assert.equal(page.status, 401)
    const beaconPage = await fetch(beacon.origin)
    assert.equal(beaconPage.status, 200)
    assert.match(await beaconPage.text(), /Cairn/)
  }
  catch (error) {
    const logs = await docker('logs', '--tail', '50', name).catch(() => null)
    if (logs)
      process.stderr.write(logs.stdout + logs.stderr)
    throw error
  }
  finally {
    cleaned = await cleanupSmoke({
      'remove installation container': () => docker('rm', '-f', name),
      'remove installation volumes': () => docker('volume', 'rm', ...volumes),
      'stop Beacon': () => beacon.stop(),
    })
  }

  assert.ok(cleaned, 'Installation smoke cleanup failed')
  process.stdout.write(
    'Container smoke passed: non-root, CLI tools, Chromium/Firefox/WebKit, relay-only access and persistent data through the Beacon across restart.\n',
  )
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
