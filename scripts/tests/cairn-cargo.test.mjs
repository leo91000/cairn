import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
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

it('isolated workloads use pinned project grants and never select the shared host store or S3', () => {
  const root = mkdtempSync(join(tmpdir(), 'cargo-server-'))
  const namespace = randomUUID()
  const project = randomUUID()
  const server = 'https://cache.internal'
  const scratch = `/tmp/cairn-mbx-${process.getuid()}-${namespace}`
  try {
    const bin = join(root, 'bin')
    mkdirSync(bin)
    const shim = join(bin, 'cargo')
    copyFileSync('scripts/ops/cairn-cargo.mjs', shim)
    writeFileSync(join(root, 'cargo'), '#!/bin/sh\necho plain\n', { mode: 0o700 })
    writeFileSync(join(bin, 'mbx'), `#!/bin/sh
test "$MBX_REMOTE_TOKEN" = fixture && test -z "$AWS_ACCESS_KEY_ID" && test -z "$MBX_REMOTE_S3_ENDPOINT" || exit 1
echo "$MBX_REMOTE_URL $MBX_REMOTE_MODE $MBX_REMOTE_TRUST_WRITES $MBX_REMOTE_NAMESPACE"
echo "$MBX_CACHE_DIR $MBX_GC_MAX_TOTAL_SIZE"
`, { mode: 0o700 })
    const invoke = (client, remote) => execFileSync(process.execPath, [shim, 'build'], {
      env: {
        PATH: `${bin}:${root}:/usr/bin:/bin`,
        HOME: root,
        MBX_REMOTE_S3_ENDPOINT: 'https://unrelated.invalid',
        CAIRN_BUILD_CACHE: JSON.stringify({
          namespace,
          client,
          localGiB: 100,
          remote,
        }),
      },
      stdio: ['ignore', 'pipe', 'pipe'],
      encoding: 'utf8',
    }).trim()
    const direct = {
      project,
      bucket: 'cairn-test',
      region: 'auto',
      endpoint: '',
    }
    writeFileSync(join(root, 'credentials.json'), JSON.stringify({ ...direct, accessKeyId: 'fixture', secretAccessKey: 'fixture' }))
    const grants = join(root, '.config/cairn-mbx', namespace)
    mkdirSync(grants, { recursive: true })
    const scope = `cairn/${namespace}/${project}`
    const provision = namespace => writeFileSync(join(grants, `${project}.json`), JSON.stringify({ server, namespace, token: 'fixture' }))
    expect(invoke('protected', { server, project })).toBe('plain')
    provision('wrong')
    expect(invoke('firecracker', { server, project })).toBe('plain')
    provision(scope)
    for (const client of ['protected', 'firecracker']) {
      expect(invoke(client, direct)).toBe('plain')
      expect(invoke(client, { server: 'https://other.invalid', project })).toBe('plain')
      expect(invoke(client, { server, project })).toBe(`${server} read-only false ${scope}\n${scratch} 1GiB`)
      expect(invoke(client, { server, project, publish: true })).toContain('read-write true')
    }

    expect(invoke('administrator', { server, project })).toBe(`${server} read-only false ${scope}\n${root}/cache/${namespace} 100GiB`)
  }
  finally {
    rmSync(scratch, { recursive: true, force: true })
    rmSync(root, { recursive: true, force: true })
  }
})
