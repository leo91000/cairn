import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  evaluateAndPruneCache,
  pruneWorkspaceArtifacts,
  workspaceTargetNames,
} from '../ci/prune-rust-dep-cache.mjs'

describe('bounded third-party Rust dependency cache pruner', () => {
  it('discovers workspace crate packages, binaries, tests, and examples from Cargo manifests', () => {
    const prefixes = workspaceTargetNames()
    for (const expected of [
      'cairn-installation',
      'cairn_installation',
      'cairn-installation-core',
      'cairn_installation_core',
      'cairn-direct-peer',
      'cairn_direct_peer',
      'cairn-beacon',
      'cairn_beacon',
      'cairn',
      'integration',
      'cli_qualification',
      'browser_fixture',
      'native_storage_qualifier',
    ])
      expect(prefixes, expected).toContain(expected)
  })

  it('removes all workspace artifacts while preserving third-party compiled dependencies', () => {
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
      writeFileSync(path.join(targetDebug, 'deps', 'libcairn_installation-abc123.rlib'), 'ws')
      writeFileSync(path.join(targetDebug, 'deps', 'integration-def456'), 'testbin')
      writeFileSync(path.join(targetDebug, 'deps', 'cairn-999999'), 'bin')
      mkdirSync(path.join(targetDebug, 'build', 'cairn-installation-111111'), { recursive: true })
      mkdirSync(path.join(targetDebug, '.fingerprint', 'cairn-beacon-222222'), { recursive: true })

      // Third-party artifacts that must be preserved
      writeFileSync(path.join(targetDebug, 'deps', 'libtokio-deadbeef.rlib'), 'x'.repeat(128))
      writeFileSync(path.join(targetDebug, 'deps', 'libwebrtc-cafe0001.rlib'), 'y'.repeat(128))
      mkdirSync(path.join(targetDebug, 'build', 'rusqlite-333333'), { recursive: true })
      writeFileSync(path.join(targetDebug, 'build', 'rusqlite-333333', 'output'), 'ok')
      mkdirSync(path.join(targetDebug, '.fingerprint', 'tokio-444444'), { recursive: true })
      writeFileSync(path.join(targetDebug, '.fingerprint', 'tokio-444444', 'dep-lib-tokio'), 'ok')
      writeFileSync(path.join(registryCache, 'tokio-1.53.1.crate'), 'z'.repeat(64))

      const prefixes = workspaceTargetNames()
      const { removed } = pruneWorkspaceArtifacts(targetDebug, prefixes)
      expect(removed).toBeGreaterThanOrEqual(9)

      expect(existsSync(path.join(targetDebug, 'cairn'))).toBe(false)
      expect(existsSync(path.join(targetDebug, 'incremental'))).toBe(false)
      expect(existsSync(path.join(targetDebug, 'examples'))).toBe(false)
      expect(existsSync(path.join(targetDebug, 'deps', 'libcairn_installation-abc123.rlib'))).toBe(false)
      expect(existsSync(path.join(targetDebug, 'deps', 'integration-def456'))).toBe(false)
      expect(existsSync(path.join(targetDebug, 'deps', 'cairn-999999'))).toBe(false)
      expect(existsSync(path.join(targetDebug, 'build', 'cairn-installation-111111'))).toBe(false)
      expect(existsSync(path.join(targetDebug, '.fingerprint', 'cairn-beacon-222222'))).toBe(false)

      expect(existsSync(path.join(targetDebug, 'deps', 'libtokio-deadbeef.rlib'))).toBe(true)
      expect(existsSync(path.join(targetDebug, 'deps', 'libwebrtc-cafe0001.rlib'))).toBe(true)
      expect(existsSync(path.join(targetDebug, 'build', 'rusqlite-333333', 'output'))).toBe(true)
      expect(existsSync(path.join(targetDebug, '.fingerprint', 'tokio-444444', 'dep-lib-tokio'))).toBe(true)

      const within = evaluateAndPruneCache({
        targetProfileDir: targetDebug,
        cargoRegistryCacheDir: registryCache,
        maxBytes: 1024,
      })
      expect(within.withinLimit).toBe(true)
      expect(within.bytes).toBeGreaterThan(300)

      const exceeded = evaluateAndPruneCache({
        targetProfileDir: targetDebug,
        cargoRegistryCacheDir: registryCache,
        maxBytes: 100,
      })
      expect(exceeded.withinLimit).toBe(false)
    }
    finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})
