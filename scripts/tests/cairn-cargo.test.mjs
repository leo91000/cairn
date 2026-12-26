import { execFileSync, spawnSync } from 'node:child_process'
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
echo "$MBX_GC_MAX_TOTAL_SIZE $MBX_TARGET_VIEWS $MBX_SCHEDULER $MBX_HOST_PREFETCH $*"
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
    const local = '100GiB false true off test --locked'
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

it('shares the node budget, records conversation counters and keeps diagnostics explicit', () => {
  const root = mkdtempSync(join(tmpdir(), 'cargo-pool-'))
  try {
    const bin = join(root, 'bin')
    mkdirSync(bin)
    const shim = join(bin, 'cargo')
    const guard = join(bin, 'cairn-rustc')
    copyFileSync('scripts/ops/cairn-cargo.mjs', shim)
    copyFileSync('scripts/ops/cairn-rustc', guard)
    const namespace = randomUUID()
    const conversation = randomUUID()
    const pool = { cpus: 24, memoryMiB: 45875 }
    const env = {
      PATH: `${bin}:${root}:/usr/bin:/bin`,
      HOME: root,
      CARGO_BUILD_JOBS: '3',
      CARGO_BUILD_RUSTC_WRAPPER: guard,
      CAIRN_DEFAULT_BUILD_JOBS: '3',
      CAIRN_BUILD_MAX_JOBS: '24',
      CAIRN_BUILD_CACHE: JSON.stringify({
        namespace,
        localGiB: 100,
        conversation,
        pool,
      }),
      CAIRN_BUILD_GUARD: namespace,
      CAIRN_BUILD_CONVERSATION: conversation,
      CAIRN_BUILD_CPUS: '24',
      CAIRN_BUILD_MEMORY_MIB: '45875',
      MBX_SCHEDULER_PRESSURE: 'false',
    }
    writeFileSync(join(root, 'cargo'), '#!/bin/sh\necho plain\n', { mode: 0o700 })
    writeFileSync(join(bin, 'mbx'), `#!/bin/sh
echo "$MBX_CACHE_DIR $MBX_SCHEDULER_CPUS $MBX_SCHEDULER_MEMORY $MBX_SCHEDULER_PRESSURE"
if [ "$1" = reserve ]; then
  echo "$*"
  exit 0
fi
echo "jobs=$CARGO_BUILD_JOBS wrapper=$CARGO_BUILD_RUSTC_WRAPPER wrap=$MBX_WRAP_EXISTING_WRAPPER"
if [ "$1" = nested ]; then
  echo "$MBX_STATS_REPORT"
fi
echo '{"version":7,"hits":3,"misses":1,"unconsulted":2,"compiler":{"bypass":{"invocations":1}},"downloaded_bytes":1048576,"estimated_compiler_duration_avoided_ns":2500000000,"remote_failures":0}' > "$MBX_STATS_REPORT"
`, { mode: 0o700 })
    const options = { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }
    const cargo = (command, extra = {}) => execFileSync(process.execPath, [shim, ...[command].flat()], { ...options, env: { ...env, ...extra } }).trim()
    const stats = () => cargo('cairn-stats')
    const header = `${root}/cache/${namespace} 24 45875MiB true`
    expect(cargo('build')).toBe(`${header}\njobs=24 wrapper=${guard} wrap=true`)
    for (const [limit, jobs] of [['', 3], ['invalid', 3], ['6', 6], ['32', 24]]) {
      expect(cargo('build', { CAIRN_BUILD_MAX_JOBS: limit, MBX_STATS_REPORT: join(root, 'test.json') })).toContain(`${header}\njobs=${jobs} `)
    }

    expect(cargo('check', { CARGO_BUILD_JOBS: '1' })).toContain('jobs=1')
    expect(cargo('build', { CAIRN_CARGO_UNCACHED: '1' })).toBe('plain')
    expect(cargo('build', { RUSTFLAGS: '--print=link-args' })).toBe('plain')
    expect(cargo('build', { CARGO_ENCODED_RUSTFLAGS: '--print\u001Fnative-static-libs' })).toBe('plain')
    expect(cargo(['rustc', '--', '--print', 'link-args'])).toBe('plain')
    expect(cargo(['--verbose', 'rustc', '--', '--print=link-args'])).toBe('plain')
    expect(cargo('build', { CARGO_BUILD_RUSTFLAGS: '--print=link-args' })).toBe('plain')
    expect(cargo('build', { CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: '--print native-static-libs' })).toBe('plain')
    expect(stats()).toContain('6/8 cache hits (75.0%), 4 not looked up')
    expect(stats()).toContain('2.0 MiB downloaded, 0 remote failures')
    expect(stats()).toContain('5.0s estimated compiler work avoided')
    expect(cargo('cairn-stats', { CAIRN_BUILD_CACHE: JSON.stringify({ namespace, conversation: randomUUID() }) })).toContain('0/0 cache hits (n/a)')

    // A shell may bypass both the shim and its policy. Use the same
    // scheduler namespace even when the ordinary cache grant is gone.
    delete env.CAIRN_BUILD_CACHE
    const bypass = args => execFileSync('bash', [guard, ...args], { ...options, env }).trim()
    expect(bypass(['/bin/echo', '--crate-name', 'x', '--print=cfg'])).toBe('--crate-name x --print=cfg')
    expect(bypass(['/bin/echo', '--crate-name', 'x', '--print', 'file-names'])).toBe('--crate-name x --print file-names')
    expect(bypass(['/bin/echo', '--crate-name', 'x', '--print=link-args', '--print=file-names'])).toBe('--crate-name x --print=link-args --print=file-names')
    for (const info of ['link-args', 'native-static-libs']) {
      for (const flags of [['--print', info], [`--print=${info}`], [`--print=${info}=result`]]) {
        expect(bypass(['rustc', '--crate-name', 'x', ...flags])).toContain(`reserve --cpus 1 --memory 4096MiB -- rustc --crate-name x ${flags.join(' ')}`)
      }
    }

    expect(bypass(['rustc', '--crate-name', 'x'])).toContain('reserve --cpus 1 --memory 4096MiB -- rustc --crate-name x')
    expect(bypass(['rustc', '@/tmp/cargo-argfile.test'])).toContain('reserve --cpus 1 --memory 4096MiB -- rustc @/tmp/cargo-argfile.test')
    env.CAIRN_BUILD_CACHE = JSON.stringify({ namespace, conversation })
    const result = spawnSync(process.execPath, [shim, 'cairn-stats'], { env, encoding: 'utf8' })
    expect(result.status).toBe(0)
    expect(result.stderr).toContain('cache bypass detected')
    expect(result.stderr).toContain('mbx reported 2 compiler invocations bypassing the cache')
    expect(result.stdout).toContain('6/8 cache hits')

    env.CAIRN_BUILD_CACHE = JSON.stringify({
      namespace,
      conversation,
      pool,
      localGiB: 100,
    })
    expect(cargo('run')).toContain(`jobs=3 wrapper=${guard} wrap=true`)
    for (const value of ['0', 'FALSE'])
      expect(cargo('build', { MBX_DISABLE: value })).toContain('jobs=24')

    const parent = cargo('nested').split('\n').at(-1)
    const child = cargo('nested', { MBX_STATS_REPORT: parent, CAIRN_GENERATED_REPORT: parent }).split('\n').at(-1)
    expect(child).not.toBe(parent)
    const custom = join(root, 'custom.json')
    expect(cargo('nested', { MBX_STATS_REPORT: custom, CAIRN_GENERATED_REPORT: parent })).toContain(custom)
    const compiler = join(bin, 'mbx-rustc')
    writeFileSync(compiler, '#!/bin/sh\necho scheduled\n', { mode: 0o700 })
    expect(bypass([compiler, 'rustc', '--crate-name', 'x'])).toBe('scheduled')
    for (const flags of [['--config', 'custom.toml'], ['--config=custom.toml']])
      expect(cargo(['build', ...flags])).toContain('jobs=3')
    expect(cargo(['test', '--', '--config', 'app.toml'])).toContain('jobs=24')
    for (const marker of ['1', '']) {
      env.MBX_SCHED_DISABLE = marker
      expect(cargo('check')).toContain('jobs=3')
      expect(bypass(['/bin/echo', '--crate-name', 'x'])).toBe('--crate-name x')
    }

    delete env.MBX_SCHED_DISABLE
    env.MBX_SCHED_BUILD_ID = 'current'
    env.MBX_SCHED_PERMIT_HELD = 'current'
    expect(bypass(['/bin/echo', '--crate-name', 'inner'])).toBe('--crate-name inner')
    env.MBX_SCHED_PERMIT_HELD = 'different'
    expect(bypass(['rustc', '--crate-name', 'other'])).toContain('reserve --cpus 1')
    delete env.MBX_SCHED_PERMIT_HELD
    delete env.MBX_SCHED_BUILD_ID

    const subproject = join(root, 'member')
    mkdirSync(join(subproject, '.cargo'), { recursive: true })
    mkdirSync(join(subproject, 'src'))
    writeFileSync(join(subproject, '.cargo/config.toml'), '[build]\nrustc-wrapper = \'custom\'')
    const invoke = extra => execFileSync(process.execPath, [shim, 'build'], {
      ...options,
      env: { ...env, ...extra },
      cwd: join(subproject, 'src'),
    })
    expect(invoke({})).toContain('jobs=3 wrapper= wrap=')
    expect(invoke({ CARGO_BUILD_RUSTC_WRAPPER: 'user' })).toContain('jobs=3 wrapper=user')
    expect(cargo('build', { CARGO_HOME: join(subproject, '.cargo') })).toContain('jobs=3 wrapper= wrap=')
    for (const command of [['install', '--path', subproject], ['-v', 'install', `--path=${subproject}`], ['-C', subproject, 'build'], [`--directory=${subproject}`, 'build']])
      expect(cargo(command)).toContain('jobs=3 wrapper= wrap=')
    const cwd = join(subproject, 'src')
    const configured = spawnSync(process.execPath, [shim, 'run', '--config', 'net.offline=true'], { cwd, env, encoding: 'utf8' })
    expect(configured.status).toBe(0)
    expect(configured.stderr).toContain('may bypass the cache')
    expect(configured.stderr).toContain('compiler guard inactive')
    const missing = { ...env, CAIRN_BUILD_CACHE: '', CAIRN_BUILD_CONVERSATION: randomUUID() }
    const plain = spawnSync(process.execPath, [shim, 'build'], { cwd, env: missing, encoding: 'utf8' })
    expect(plain.stdout.trim()).toBe('plain')
    expect(plain.stderr).toContain('missing or invalid CAIRN_BUILD_CACHE')
    const absent = spawnSync(process.execPath, [shim, 'cairn-stats'], { cwd, env: missing, encoding: 'utf8' })
    expect(absent.stderr).toContain('cache bypass detected')
    const malformed = { ...missing, CAIRN_BUILD_CACHE: '{', CAIRN_CARGO_UNCACHED: '1' }
    expect(invoke(malformed).trim()).toBe('plain')
    const diagnostic = spawnSync(process.execPath, [shim, 'cairn-stats'], { cwd, env: malformed, encoding: 'utf8' })
    expect(diagnostic.status).toBe(0)
    expect(diagnostic.stderr).toContain('uncached diagnostic used')

    const policy = {
      namespace,
      conversation: randomUUID(),
      pool,
      localGiB: 100,
    }
    env.CAIRN_BUILD_CACHE = JSON.stringify(policy)
    delete env.CARGO_BUILD_RUSTC_WRAPPER
    delete env.CAIRN_BUILD_GUARD
    for (const value of ['1', 'true', ''])
      expect(invoke({ MBX_DISABLE: value }).trim()).toBe('plain')
    expect(invoke({ CAIRN_CARGO_UNCACHED: '1' }).trim()).toBe('plain')
    const summary = spawnSync(process.execPath, [shim, 'cairn-stats'], { env, encoding: 'utf8' })
    expect(summary.stderr).toContain('cache bypass detected')
    expect(summary.stderr).toContain('uncached diagnostic used')
  }
  finally {
    rmSync(root, { recursive: true, force: true })
  }
})
