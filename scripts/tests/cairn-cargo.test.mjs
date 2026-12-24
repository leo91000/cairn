import { execFileSync } from 'node:child_process'
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { expect, it } from 'vitest'

it('trusted Cargo shim scopes S3 and degrades to local cache for mismatched credentials', () => {
  const root = mkdtempSync(join(tmpdir(), 'cargo-shim-'))
  try {
    const bin = join(root, 'bin')
    mkdirSync(bin)
    const shim = join(bin, 'cargo')
    copyFileSync('scripts/ops/cairn-cargo.mjs', shim)
    writeFileSync(join(bin, 'mbx'), `#!/bin/sh
echo "$MBX_GC_MAX_TOTAL_SIZE $MBX_TARGET_VIEWS $MBX_SCHEDULER $*"
echo "$MBX_REMOTE_URL $MBX_REMOTE_MODE $MBX_REMOTE_TRUST_WRITES $MBX_REMOTE_S3_REGION $MBX_REMOTE_S3_FORCE_PATH_STYLE"
echo "$MBX_REMOTE_NAMESPACE"
`, { mode: 0o700 })
    const namespace = '11111111-2222-3333-4444-555555555555'
    const project = '33333333-2222-3333-4444-555555555555'
    const remote = {
      endpoint: 'https://example.r2.cloudflarestorage.com',
      bucket: 'cairn-test',
      region: 'auto',
      project,
    }
    const invoke = remote => execFileSync(process.execPath, [shim, 'test', '--locked'], {
      env: {
        PATH: '/usr/bin:/bin',
        HOME: root,
        MBX_REMOTE_URL: 's3://unrelated',
        CAIRN_BUILD_CACHE: JSON.stringify({ namespace, localGiB: 100, remote }),
      },
      stdio: ['ignore', 'pipe', 'pipe'],
      encoding: 'utf8',
    }).trim()
    const local = '100GiB false true test --locked'
    expect(invoke()).toBe(local)
    expect(invoke(remote)).toBe(local)
    writeFileSync(join(root, 'credentials.json'), JSON.stringify({ ...remote, accessKeyId: 'fixture', secretAccessKey: 'fixture' }))
    expect(invoke({ ...remote, endpoint: 'https://other.invalid' })).toBe(local)
    expect(invoke(remote)).toBe(`${local}\ns3://cairn-test read-only false auto true\ncairn/${namespace}/${project}`)
    expect(invoke({ ...remote, publish: true })).toContain('read-write true')
  }
  finally {
    rmSync(root, { recursive: true, force: true })
  }
})
