import { spawnSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import {
  evaluateAndPruneCache,
  pruneWorkspaceArtifacts,
  workspaceTargets,
} from '../ci/prune-rust-dep-cache.mjs'

const cliPath = fileURLToPath(new URL('../ci/prune-rust-dep-cache.mjs', import.meta.url))

describe('bounded third-party Rust dependency cache pruner', () => {
  it('discovers workspace packages and explicit targets while respecting autotests = false', () => {
    const { packagePrefixes, targetPrefixes } = workspaceTargets()
    for (const expected of [
      'cairn-installation',
      'cairn_installation',
      'cairn-installation-core',
      'cairn_installation_core',
      'cairn-direct-peer',
      'cairn_direct_peer',
      'cairn-beacon',
      'cairn_beacon',
    ])
      expect(packagePrefixes, expected).toContain(expected)

    for (const expected of [
      'cairn',
      'integration',
      'cli_qualification',
      'worker',
      'project_measurement',
      'browser_fixture',
      'native_storage_qualifier',
    ])
      expect(targetPrefixes, expected).toContain(expected)

    // crates/installation and crates/beacon set autotests = false, so test submodules
    // like tests/http.rs must never be mistaken for Cargo targets or package names.
    expect(packagePrefixes).not.toContain('http')
    expect(targetPrefixes).not.toContain('http')
    expect(packagePrefixes).not.toContain('worker')
    expect(packagePrefixes).not.toContain('integration')
  })

  it('removes workspace artifacts using exact 16-hex hash boundaries without deleting third-party crates', () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cairn-rust-dep-cache-'))
    try {
      const targetDebug = path.join(dir, 'target', 'debug')
      const registryCache = path.join(dir, 'cargo', 'registry', 'cache')
      for (const sub of ['deps', 'build', '.fingerprint', 'incremental', 'examples'])
        mkdirSync(path.join(targetDebug, sub), { recursive: true })
      mkdirSync(registryCache, { recursive: true })

      // Workspace artifacts that must be pruned
      writeFileSync(path.join(targetDebug, 'cairn'), 'bin')
      writeFileSync(path.join(targetDebug, 'cairn.d'), 'dep')
      writeFileSync(path.join(targetDebug, 'examples', 'browser_fixture'), 'ex')
      writeFileSync(path.join(targetDebug, 'incremental', 'state.bin'), 'inc')
      writeFileSync(path.join(targetDebug, 'deps', 'libcairn_installation-0123456789abcdef.rlib'), 'ws')
      writeFileSync(path.join(targetDebug, 'deps', 'integration-0123456789abcdef'), 'testbin')
      writeFileSync(path.join(targetDebug, 'deps', 'cairn-0123456789abcdef'), 'bin')
      writeFileSync(path.join(targetDebug, 'deps', 'worker-0123456789abcdef'), 'testbin')
      mkdirSync(path.join(targetDebug, 'build', 'cairn-installation-0123456789abcdef'), { recursive: true })
      mkdirSync(path.join(targetDebug, '.fingerprint', 'cairn-beacon-0123456789abcdef'), { recursive: true })

      // Third-party artifacts (including http ecosystem and hyphenated names sharing a target prefix)
      writeFileSync(path.join(targetDebug, 'deps', 'libhttp-7245e47e9557fa6c.rlib'), 'h'.repeat(128))
      writeFileSync(path.join(targetDebug, 'deps', 'libhttp_body-196ed6e5d2ed22bf.rlib'), 'b'.repeat(128))
      writeFileSync(path.join(targetDebug, 'deps', 'libworker_other-abcdef0123456789.rlib'), 'w'.repeat(64))
      writeFileSync(path.join(targetDebug, 'deps', 'libtokio-deadbeef01234567.rlib'), 'x'.repeat(128))
      writeFileSync(path.join(targetDebug, 'deps', 'libwebrtc-cafe000123456789.rlib'), 'y'.repeat(128))
      mkdirSync(path.join(targetDebug, 'build', 'rusqlite-3333333333333333'), { recursive: true })
      writeFileSync(path.join(targetDebug, 'build', 'rusqlite-3333333333333333', 'output'), 'ok')
      mkdirSync(path.join(targetDebug, '.fingerprint', 'http-body-196ed6e5d2ed22bf'), { recursive: true })
      writeFileSync(path.join(targetDebug, '.fingerprint', 'http-body-196ed6e5d2ed22bf', 'dep-lib-http_body'), 'ok')
      mkdirSync(path.join(targetDebug, '.fingerprint', 'worker-other-abcdef0123456789'), { recursive: true })
      writeFileSync(path.join(targetDebug, '.fingerprint', 'worker-other-abcdef0123456789', 'dep-lib'), 'ok')
      writeFileSync(path.join(registryCache, 'tokio-1.53.1.crate'), 'z'.repeat(64))

      const targets = workspaceTargets()
      const { removed } = pruneWorkspaceArtifacts(targetDebug, targets)
      expect(removed).toBeGreaterThanOrEqual(10)

      for (const gone of [
        'cairn',
        'cairn.d',
        'incremental',
        'examples',
        'deps/libcairn_installation-0123456789abcdef.rlib',
        'deps/integration-0123456789abcdef',
        'deps/cairn-0123456789abcdef',
        'deps/worker-0123456789abcdef',
        'build/cairn-installation-0123456789abcdef',
        '.fingerprint/cairn-beacon-0123456789abcdef',
      ])
        expect(existsSync(path.join(targetDebug, gone)), gone).toBe(false)

      for (const kept of [
        'deps/libhttp-7245e47e9557fa6c.rlib',
        'deps/libhttp_body-196ed6e5d2ed22bf.rlib',
        'deps/libworker_other-abcdef0123456789.rlib',
        'deps/libtokio-deadbeef01234567.rlib',
        'deps/libwebrtc-cafe000123456789.rlib',
        'build/rusqlite-3333333333333333/output',
        '.fingerprint/http-body-196ed6e5d2ed22bf/dep-lib-http_body',
        '.fingerprint/worker-other-abcdef0123456789/dep-lib',
      ])
        expect(existsSync(path.join(targetDebug, kept)), kept).toBe(true)

      const within = evaluateAndPruneCache({
        targetProfileDir: targetDebug,
        cargoRegistryCacheDir: registryCache,
        maxBytes: 2048,
      })
      expect(within.withinLimit).toBe(true)
      expect(within.bytes).toBeGreaterThan(500)

      const exceeded = evaluateAndPruneCache({
        targetProfileDir: targetDebug,
        cargoRegistryCacheDir: registryCache,
        maxBytes: 100,
      })
      expect(exceeded.withinLimit).toBe(false)

      const empty = evaluateAndPruneCache({
        targetProfileDir: path.join(dir, 'missing-target'),
        cargoRegistryCacheDir: path.join(dir, 'missing-registry'),
        maxBytes: 2048,
      })
      expect(empty.bytes).toBe(0)
      expect(empty.withinLimit).toBe(false)
    }
    finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  it('writes should_save, bytes, and removed to GITHUB_OUTPUT and discovers custom [lib] and src/bin targets', () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cairn-rust-dep-cli-'))
    try {
      mkdirSync(path.join(dir, 'crates', 'demo', 'src', 'bin'), { recursive: true })
      writeFileSync(path.join(dir, 'Cargo.toml'), '[workspace]\nmembers = ["crates/demo"]\n')
      writeFileSync(path.join(dir, 'crates', 'demo', 'Cargo.toml'), '[package]\nname = "demo"\n\n[lib]\nname = "demo_custom_lib"\n')
      writeFileSync(path.join(dir, 'crates', 'demo', 'src', 'bin', 'helper.rs'), 'fn main() {}\n')

      const discovered = workspaceTargets(dir)
      expect(discovered.packagePrefixes).toEqual(['demo'])
      expect(discovered.targetPrefixes).toEqual(['demo', 'demo_custom_lib', 'helper'])

      mkdirSync(path.join(dir, 'target', 'debug', 'deps'), { recursive: true })
      writeFileSync(path.join(dir, 'target', 'debug', 'deps', 'libdemo_custom_lib-0123456789abcdef.rlib'), 'ws')
      writeFileSync(path.join(dir, 'target', 'debug', 'deps', 'libserde-0123456789abcdef.rlib'), 'thirdparty')
      const githubOutput = path.join(dir, 'github-output.txt')
      const run = spawnSync(process.execPath, [cliPath], {
        cwd: dir,
        encoding: 'utf8',
        env: {
          ...process.env,
          CARGO_HOME: path.join(dir, 'cargo-home'),
          GITHUB_OUTPUT: githubOutput,
        },
      })
      expect(run.status).toBe(0)
      const output = readFileSync(githubOutput, 'utf8')
      expect(output).toContain('should_save=true\n')
      expect(output).toContain('removed=1\n')
      expect(existsSync(path.join(dir, 'target', 'debug', 'deps', 'libdemo_custom_lib-0123456789abcdef.rlib'))).toBe(false)
      expect(existsSync(path.join(dir, 'target', 'debug', 'deps', 'libserde-0123456789abcdef.rlib'))).toBe(true)
    }
    finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})
